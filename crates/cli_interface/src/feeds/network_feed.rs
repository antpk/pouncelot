//! GameStream network feed lifecycle (story 3).
//!
//! [`NetworkFeed`] owns one live `Session` for a gamestream-configured
//! device. [`NetworkFeed::start`] runs the whole handshake — identity,
//! pinned-certificate check (offline, first), `serverinfo`, `applist`,
//! resume-or-launch, `Session::start` — and spawns a pump thread that
//! forwards every `SessionEvent` to the status channel (R3-i; story 5.1's
//! overlay consumes it). Dropping the feed stops the session via
//! `Session::stop` (LiStopConnection — never `/cancel`, R3-d), so the host
//! app keeps running and switching back resumes fast.
//!
//! [`IdleProvider`] is the no-frame capture used on the error path
//! (R3-a/R3-b/R3-c): `next_frame` returns `Ok(None)` forever, which
//! `capture_and_split_planes` treats as retryable `NoFrameYet`, so the
//! capture thread keeps running, pacing sleeps normally, and the error
//! budget never trips until a real feed replaces it.
//!
//! Everything here blocks (identity RSA keygen on first use, HTTP, enet
//! FFI) and must only run on the capture thread or the pump thread — never
//! on the winit event-loop thread.

use std::fmt;
use std::path::Path;
use std::time::Duration;

use crossbeam::channel::Sender;
use log::{debug, info, warn};

use core_pipeline::{CaptureError, VideoCaptureProvider};
use gamestream_client::{App, ClientIdentity, HostClient, Session, SessionConfig, SessionEvent};
use pouncelot_config::{ConfigDevice, GameStreamCodec, GameStreamConfig, YuvColorMatrix, YuvColorRange};
use pouncelot_types::PoolBuffer;

/// Why a network feed could not be started. Each variant maps to an
/// actionable log line for the operator (R3-a/R3-b/R3-c).
#[derive(Debug)]
pub enum NetworkFeedError {
    /// Identity files could not be loaded, created, or read.
    Identity(String),
    /// No pinned certificate for the host — run `pouncelot pair <host>`.
    NotPaired { host: String },
    /// HTTP failure talking to the host (offline, timeout, TLS, ...).
    Http(String),
    /// The configured app title is not in the host's app list (R3-c).
    AppNotFound { app: String, available: Vec<String> },
    /// The host refused launch/resume.
    Launch(String),
    /// `Session::start` or its event pump failed.
    SessionStart(String),
}

impl NetworkFeedError {
    /// The overlay status for this failure: pairing and connectivity
    /// problems keep their own states; anything the host answered but
    /// refused is "Stream failed" with a short reason (full text is logged).
    pub fn status(&self) -> windowing::network_status::NetworkFeedStatus {
        use windowing::network_status::NetworkFeedStatus;
        match self {
            Self::NotPaired { host } => NetworkFeedStatus::NotPaired { host: host.clone() },
            Self::Http(_) => NetworkFeedStatus::HostUnreachable,
            Self::Identity(_) => NetworkFeedStatus::StreamFailed {
                reason: "client identity error".to_string(),
            },
            Self::AppNotFound { app, .. } => NetworkFeedStatus::StreamFailed {
                reason: format!("'{app}' is not on the host"),
            },
            Self::Launch(msg) => NetworkFeedStatus::StreamFailed {
                reason: if msg.contains("already running") {
                    "another app is running on the host".to_string()
                } else {
                    "the host refused to start the app".to_string()
                },
            },
            Self::SessionStart(_) => NetworkFeedStatus::StreamFailed {
                reason: "the stream connection failed".to_string(),
            },
        }
    }
}

impl fmt::Display for NetworkFeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Identity(e) => write!(f, "client identity error: {e}"),
            Self::NotPaired { host } => {
                write!(f, "host '{host}' is not paired — run `pouncelot pair {host}` first")
            }
            Self::Http(e) => write!(f, "host communication failed: {e}"),
            Self::AppNotFound { app, available } => {
                write!(f, "app '{app}' not found on the host")?;
                if available.is_empty() {
                    write!(f, " (host reports no apps)")
                } else {
                    write!(f, " (available: {})", available.join(", "))
                }
            }
            Self::Launch(e) => write!(f, "launch/resume failed: {e}"),
            Self::SessionStart(e) => write!(f, "session start failed: {e}"),
        }
    }
}

/// Identifier passed as `rikeyid` on launch/resume. The rikey itself is
/// freshly generated per start; Sunshine keys the running app's rikey by
/// this id, and only one session runs at a time.
const RIKEY_ID: i32 = 0;

/// Select the configured app from the host's app list — case-insensitive
/// title match (R3-c).
pub fn select_app<'a>(apps: &'a [App], name: &str) -> Option<&'a App> {
    apps.iter()
        .find(|app| app.title.eq_ignore_ascii_case(name))
}

/// What to do on the host when a network feed starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartAction {
    /// Nothing is running: launch the wanted app.
    Launch,
    /// The host is running this app id: resume it.
    Resume(u32),
    /// Another app is running and the user explicitly picked a different
    /// one from the app menu: quit the running app, then launch.
    CancelThenLaunch,
}

/// Decide how to start a stream. Sunshine refuses `/launch` with HTTP 400
/// ("An app is already running") while any app runs, so a different running
/// app must be either resumed or quit. Quitting could kill a game the user
/// left running, so that only happens for an explicit app-menu pick
/// (`explicit_pick`); otherwise the running app is resumed and the user can
/// switch with the app menu. `currentgame` 0 means nothing is running.
pub fn decide_start(currentgame: Option<u32>, app_id: u32, explicit_pick: bool) -> StartAction {
    match currentgame.filter(|&id| id != 0) {
        None => StartAction::Launch,
        Some(id) if id == app_id => StartAction::Resume(id),
        Some(_) if explicit_pick => StartAction::CancelThenLaunch,
        Some(id) => StartAction::Resume(id),
    }
}

/// Map the config's gamestream block plus the resolved app id to a
/// [`SessionConfig`].
pub fn session_config(gs: &GameStreamConfig, app_id: u32, sound: bool) -> SessionConfig {
    SessionConfig {
        width: gs.resolution.width,
        height: gs.resolution.height,
        fps: gs.fps,
        bitrate_kbps: gs.bitrate_kbps,
        app_id,
        video_formats: video_formats_for(gs.codec),
        audio: sound,
    }
}

/// Map the configured codec to the `VIDEO_FORMAT_*` mask offered to the host.
/// AV1 is not supported yet; it falls back to auto with a warning.
fn video_formats_for(codec: GameStreamCodec) -> i32 {
    use gamestream_client::session::{VIDEO_FORMATS_AUTO, VIDEO_FORMAT_H264, VIDEO_FORMAT_H265};
    match codec {
        GameStreamCodec::Auto => VIDEO_FORMATS_AUTO,
        GameStreamCodec::H264 => VIDEO_FORMAT_H264,
        GameStreamCodec::Hevc => VIDEO_FORMAT_H265,
        GameStreamCodec::Av1 => {
            warn!("codec: av1 is not supported yet; offering H.264/HEVC instead");
            VIDEO_FORMATS_AUTO
        }
    }
}

/// Stream audio for the live network feed (story 4.1), owned by the capture
/// thread next to the [`NetworkFeed`] it belongs to.
#[cfg(feature = "audio")]
pub struct NetworkAudio {
    /// Feed (device) name the ring is registered under in the AudioPipeline.
    name: String,
    /// Which session this belongs to: the Opus channel, or the ready feed
    /// (plan T9 row W4). A session that changes is noticed through it.
    sound: StreamSound,
    /// `None` when the worker failed to start for this session (logged once;
    /// not retried until the session changes), when the session has no
    /// config yet, or for a ready feed, which needs no worker.
    worker: Option<gamestream_client::audio::OpusDecoderWorker>,
}

/// The sound a session brings along, as its driver hands it out.
#[cfg(feature = "audio")]
pub struct StreamAudio<'a> {
    /// The source's name, under which the pipeline knows the sound.
    pub name: &'a str,
    /// The sound itself: Opus packets from the session, or a feed the
    /// source converted already.
    pub sound: StreamSound,
}

/// One kind of sound a session can bring (plan T9 row W4). A source that
/// reconnects makes a new one, so the kind, the channel or the feed tells
/// the sessions apart.
#[cfg(feature = "audio")]
pub enum StreamSound {
    /// Opus packets from the session (story 4.1); the channel also tells
    /// one session from the next. `config` is `None` until the connection
    /// is made — moonlight reports the Opus config only once it is
    /// established — and nothing is registered until then.
    Opus {
        packets: crossbeam::channel::Receiver<Vec<u8>>,
        config: Option<moonlight_sys::OPUS_MULTISTREAM_CONFIGURATION>,
    },
    /// Sound a source converted already: one [`SoundFeed`] per session,
    /// written by the source's own thread (plan T9 row W7). A source that
    /// reconnects makes a new feed, so the feed's identity tells the
    /// sessions apart. Before the source calls `start` the feed is simply
    /// silent.
    ///
    /// Built only by the test driver's feed for now; the SPICE, VNC, Incus
    /// and RDP drivers use it in T10 and T11.
    #[allow(dead_code)]
    Ready(std::sync::Arc<core_pipeline::sound_feed::SoundFeed>),
}

/// Tells two sessions' sound apart (plan T9 row W4): the same Opus
/// channel, or the same ready feed. A kind change or another session is
/// not the same sound.
#[cfg(feature = "audio")]
fn same_sound(a: &StreamSound, b: &StreamSound) -> bool {
    match (a, b) {
        (StreamSound::Opus { packets: a, .. }, StreamSound::Opus { packets: b, .. }) => {
            a.same_channel(b)
        }
        (StreamSound::Ready(a), StreamSound::Ready(b)) => std::sync::Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// Replace what is registered under `name` with `ring` and make it the
/// active audio source (plan T9 row W7). Remove first: `set_active_device`
/// is a no-op when the name is already active, and a real switch empties
/// the ring, so the player never plays the previous source's sound. Used
/// for both kinds of sound.
#[cfg(feature = "audio")]
fn activate_stream_source(
    pipeline: &mut core_pipeline::audio::AudioPipeline,
    name: &str,
    ring: std::sync::Arc<core_pipeline::audio::RingBuffer>,
) {
    pipeline.remove_external_source(name);
    pipeline.add_external_source(name, ring);
    if let Err(e) = pipeline.set_active_device(name) {
        warn!("Feed '{}': could not switch audio to the stream: {}", name, e);
    }
}

/// Switch the pipeline's audio for a network feed that is not streaming
/// audio yet: register a silent placeholder under the feed name and make it
/// active, so the previous feed's (capture-card) audio stops at once.
/// [`sync_network_audio`] swaps the real stream in when it connects.
#[cfg(feature = "audio")]
pub fn activate_network_audio_placeholder(
    pipeline: &mut core_pipeline::audio::AudioPipeline,
    name: &str,
) {
    pipeline.remove_external_source(name);
    // 10 ms at 48 kHz stereo, matching the pipeline's own empty ring.
    pipeline.add_external_source(name, std::sync::Arc::new(core_pipeline::audio::RingBuffer::new(960)));
    if let Err(e) = pipeline.set_active_device(name) {
        warn!("Feed '{}': could not silence audio while connecting: {}", name, e);
    }
}

/// Keep stream audio in step with the live session. Called every capture
/// loop iteration (capture thread, never the winit loop):
/// - session gone, replaced, or of another kind -> stop it: unregister the
///   ring, so the player is silent at once; a ready feed is also told
///   `stop()`, so a source thread that is still running writes nothing
///   more; the Opus worker, if there is one, is dropped, which stops its
///   thread;
/// - unchanged session -> nothing: no lock taken, no log line written;
/// - Opus session up and moonlight has reported its Opus config (known
///   only once the connection is established) -> start the decoder worker,
///   register its ring as an external AudioPipeline source under the feed
///   name, and make it the active audio source. An Opus session without a
///   config registers nothing, as before;
/// - ready feed -> registered at once and made active, through the same
///   steps as the Opus worker. Before the source calls `start` the feed is
///   simply silent.
#[cfg(feature = "audio")]
pub fn sync_network_audio(
    feed: Option<StreamAudio<'_>>,
    state: &mut Option<NetworkAudio>,
    pipeline: &std::sync::Mutex<core_pipeline::audio::AudioPipeline>,
) {
    let stale = match (state.as_ref(), feed.as_ref()) {
        (Some(st), Some(feed)) => !same_sound(&st.sound, &feed.sound),
        (Some(_), None) => true,
        (None, _) => false,
    };
    if stale {
        if let Some(st) = state.take() {
            if let StreamSound::Ready(feed) = &st.sound {
                // A source thread that is still running writes nothing more.
                // Before the ring is unregistered: a source the pipeline no
                // longer knows has always been stopped.
                feed.stop();
            }
            // Registered: an Opus session with a started worker, or a ready
            // feed. An Opus session without one registered nothing.
            let registered = st.worker.is_some() || matches!(st.sound, StreamSound::Ready(_));
            if registered {
                if let Ok(mut p) = pipeline.lock() {
                    p.remove_external_source(&st.name);
                }
                info!("Feed '{}': stream audio stopped", st.name);
            }
            // Dropping the worker stops its thread.
        }
    }

    if state.is_some() {
        return;
    }
    let Some(StreamAudio { name, sound }) = feed else {
        return; // no sound any more
    };
    match sound {
        // Ready: registered at once and made active. Before the source
        // calls `start` the feed is simply silent.
        StreamSound::Ready(feed) => {
            if let Ok(mut p) = pipeline.lock() {
                activate_stream_source(&mut p, name, feed.ring_buffer());
            }
            info!("Feed '{}': stream audio started", name);
            *state = Some(NetworkAudio {
                name: name.to_string(),
                sound: StreamSound::Ready(feed),
                worker: None,
            });
        }
        // Opus: exactly as before — wait for the config, then start the
        // worker and register its ring.
        StreamSound::Opus { packets: rx, config: Some(opus_config) } => {
            match gamestream_client::audio::OpusDecoderWorker::start(rx.clone(), opus_config) {
                Ok(worker) => {
                    if let Ok(mut p) = pipeline.lock() {
                        activate_stream_source(&mut p, name, worker.ring_buffer());
                    }
                    info!("Feed '{}': stream audio started", name);
                    *state = Some(NetworkAudio {
                        name: name.to_string(),
                        sound: StreamSound::Opus { packets: rx, config: Some(opus_config) },
                        worker: Some(worker),
                    });
                }
                Err(e) => {
                    warn!("Feed '{}': stream audio unavailable: {}", name, e);
                    *state = Some(NetworkAudio {
                        name: name.to_string(),
                        sound: StreamSound::Opus { packets: rx, config: Some(opus_config) },
                        worker: None,
                    });
                }
            }
        }
        // Not connected yet: registers nothing, as before; the same session
        // keeps being handed out until the config arrives.
        StreamSound::Opus { packets: _, config: None } => {}
    }
}

/// R3-h: gamestream feeds always convert with BT.709 limited range, because
/// GameStreamProvider emits NV12 tagged that way — regardless of the device's
/// configured (V4L2-oriented) defaults. Other devices keep their config.
pub fn feed_color_override(device: &ConfigDevice) -> (YuvColorMatrix, YuvColorRange) {
    // Shared with the window, which re-derives these tables on a live save.
    windowing::live_apply::feed_color_override(device)
}

/// One live GameStream session for a single device, owned by the capture
/// thread. Switching away (or capture-thread exit) drops it, and `Drop`
/// stops the session via LiStopConnection — never `/cancel` (R3-d/R3-g).
pub struct NetworkFeed {
    /// The live session; video flows via [`Session::video_receiver`].
    pub session: Session,
    /// Device name (for logs).
    pub name: String,
    /// The host's app list as fetched during start (story 5.2). Published
    /// to the window via `WindowCommand::SetAppList` for the app menu.
    pub apps: Vec<App>,
    /// The app this session streams (story 5.2) — the user's menu pick when
    /// one was applied, otherwise the configured default. Sticky per feed
    /// until the user picks another (in memory only; never written to config).
    pub app: App,
    /// Whether this session takes the host's sound: the source's sound
    /// switch at the time it started.
    #[cfg_attr(not(feature = "audio"), allow(dead_code))]
    pub sound: bool,
    /// Client identity for follow-up requests (story 5.2 — `/cancel`).
    identity: ClientIdentity,
    /// Host address and port for follow-up requests (story 5.2 — `/cancel`).
    host: String,
    port: u16,
}

impl NetworkFeed {
    /// Run the full network-feed handshake on the CALLER (capture) thread:
    /// identity → pinned cert (offline, first) → serverinfo → applist →
    /// resume-or-launch → `Session::start` → event pump thread.
    ///
    /// `app_override` (story 5.2) selects the app by title instead of the
    /// configured default; when the override is not on the host, the
    /// configured default is used instead (with a warning).
    ///
    /// With `sound` off the session takes no sound from the host.
    ///
    /// Blocks (RSA keygen on first use, HTTP, enet FFI) — never call from
    /// the winit event-loop thread. On failure returns an actionable
    /// [`NetworkFeedError`]; the caller logs it and falls back to an idle
    /// capture (R3-a/R3-b/R3-c).
    pub fn start(
        gs: &GameStreamConfig,
        device_name: &str,
        identity_dir: &Path,
        status_tx: Sender<SessionEvent>,
        app_override: Option<&str>,
        sound: bool,
    ) -> Result<Self, NetworkFeedError> {
        let identity = ClientIdentity::load_or_create(identity_dir)
            .map_err(|e| NetworkFeedError::Identity(e.to_string()))?;

        // R3-b: check the pinned certificate BEFORE any network call — this
        // is offline-testable and the error names the fix.
        match identity.load_pinned_cert(&gs.host) {
            Ok(Some(_cert)) => {}
            Ok(None) => return Err(NetworkFeedError::NotPaired { host: gs.host.clone() }),
            Err(e) => {
                return Err(NetworkFeedError::Identity(format!(
                    "failed to read pinned certificate for '{}': {e}",
                    gs.host
                )));
            }
        }

        let mut client = HostClient::new(&identity, &gs.host, gs.port)
            .map_err(|e| NetworkFeedError::Http(e.to_string()))?;

        let server_info = client
            .server_info()
            .map_err(|e| NetworkFeedError::Http(format!("serverinfo: {e}")))?;

        let apps = client
            .app_list()
            .map_err(|e| NetworkFeedError::Http(format!("applist: {e}")))?;

        // R3-c: resolve the app title (case-insensitive); the error lists
        // what the host actually offers. Story 5.2: a menu pick
        // (app_override) wins over the configured default; an override the
        // host does not offer falls back to the default with a warning.
        let requested: &str = match app_override {
            Some(ovr) if select_app(&apps, ovr).is_some() => ovr,
            Some(ovr) => {
                warn!(
                    "Feed '{}': selected app '{ovr}' is not on the host; falling back to '{}'",
                    device_name, gs.app
                );
                &gs.app
            }
            None => &gs.app,
        };
        // Owned copy: the initializer below moves `apps` into the struct.
        let app = select_app(&apps, requested).ok_or_else(|| NetworkFeedError::AppNotFound {
            app: requested.to_string(),
            available: apps.iter().map(|a| a.title.clone()).collect(),
        })?
        .clone();

        let rikey = ClientIdentity::generate_rikey();
        let action = decide_start(server_info.currentgame, app.id, app_override.is_some());
        // When resuming a different app than requested, stream (and report)
        // the app that is actually running.
        let app = match action {
            StartAction::Resume(id) if id != app.id => {
                let running = apps.iter().find(|a| a.id == id).cloned();
                let running_title =
                    running.as_ref().map_or_else(|| format!("app id {id}"), |a| a.title.clone());
                info!(
                    "Feed '{}': host is already running '{}' (configured '{}') — resuming it; use the app menu to switch",
                    device_name, running_title, app.title
                );
                running.unwrap_or(app)
            }
            _ => app,
        };
        if action == StartAction::CancelThenLaunch {
            info!(
                "Feed '{}': quitting the host's running app to start '{}'",
                device_name, app.title
            );
            client
                .cancel(app.id)
                .map_err(|e| NetworkFeedError::Launch(format!("cancel: {e}")))?;
        }
        let session_url = if let StartAction::Resume(_) = action {
            info!(
                "Feed '{}': host is already running '{}' — resuming",
                device_name, app.title
            );
            client
                .resume(
                    app.id,
                    gs.resolution.width,
                    gs.resolution.height,
                    gs.fps,
                    &rikey,
                    RIKEY_ID,
                )
                .map_err(|e| NetworkFeedError::Launch(format!("resume: {e}")))?
        } else {
            client
                .launch(
                    app.id,
                    gs.resolution.width,
                    gs.resolution.height,
                    gs.fps,
                    &rikey,
                    RIKEY_ID,
                )
                .map_err(|e| NetworkFeedError::Launch(format!("launch: {e}")))?
        };

        let session_config = session_config(gs, app.id, sound);
        let mut session =
            Session::start(&server_info, &gs.host, &session_url, &session_config, &rikey)
                .map_err(|e| NetworkFeedError::SessionStart(e.to_string()))?;

        // R3-i: pump thread — log every event and forward it to the status
        // channel (story 5.1's overlay consumes it). `try_send` never
        // blocks, so the pump can never stall the session thread; the pump
        // exits when the session's senders close (session stopped/dropped).
        let event_rx = session.event_receiver();
        let pump_name = format!("gs-events-{device_name}");
        let pump_result = std::thread::Builder::new()
            .name(pump_name)
            .spawn(move || {
                let mut dropped: u64 = 0;
                for event in event_rx {
                    info!("GameStream session event: {event:?}");
                    if status_tx.try_send(event).is_err() {
                        dropped += 1;
                    }
                }
                if dropped > 0 {
                    debug!(
                        "dropped {dropped} session event(s): status channel full or closed"
                    );
                }
            });

        match pump_result {
            Ok(_) => {}
            Err(e) => {
                // The session is already up; without a pump its events would
                // pile up. Stop it so the single-session guard never trips on
                // the next attempt, then report the failure.
                warn!(
                    "Feed '{}': event pump spawn failed: {e} — stopping session",
                    device_name
                );
                if let Err(stop_err) = session.stop() {
                    warn!(
                        "Feed '{}': session stop after pump failure also failed: {stop_err}",
                        device_name
                    );
                }
                return Err(NetworkFeedError::SessionStart(format!(
                    "event pump spawn failed: {e}"
                )));
            }
        }

        info!(
            "Feed '{}': GameStream session active ({}x{} @ {} fps) — app '{}'",
            device_name, gs.resolution.width, gs.resolution.height, gs.fps, app.title
        );
        Ok(Self {
            session,
            name: device_name.to_string(),
            apps,
            app,
            sound: session_config.audio,
            identity,
            host: gs.host.clone(),
            port: gs.port,
        })
    }

    /// Cancel the running app on the host (story 5.2, app switch). The
    /// caller stops the session right after (LiStopConnection stops the
    /// session, never replaces `/cancel` during a switch). Best effort:
    /// callers log a failure and proceed with the launch anyway.
    ///
    /// Blocks (HTTP) — capture thread only, never the winit event loop.
    pub fn cancel_current(&self) -> Result<(), NetworkFeedError> {
        let mut client = HostClient::new(&self.identity, &self.host, self.port)
            .map_err(|e| NetworkFeedError::Http(e.to_string()))?;
        client
            .cancel(self.app.id)
            .map_err(|e| NetworkFeedError::Http(format!("cancel: {e}")))
    }
}

impl Drop for NetworkFeed {
    fn drop(&mut self) {
        // R3-d/R3-g: LiStopConnection (or interrupt while starting) — never
        // `/cancel`. `Session::stop` is idempotent, so the additional stop
        // from `Session`'s own Drop is harmless.
        info!("Feed '{}': stopping GameStream session", self.name);
        if let Err(e) = self.session.stop() {
            warn!("Feed '{}': session stop failed: {e}", self.name);
        }
    }
}

/// Capture provider for the network-feed error path (R3-a/R3-b/R3-c):
/// never produces a frame. `Ok(None)` maps to `NoFrameYet` in
/// `capture_and_split_planes`, which the capture loop treats as retryable —
/// the thread keeps running, pacing sleeps normally, and the error budget
/// never trips. Returning `Ok(IdleCapture)` (instead of `Err`) on a broken
/// network feed is deliberate: an `Err` from `create_capture_for_feed` on
/// switch keeps the OLD feed active — but the old session was already
/// stopped, leaving a frozen frame with no owner.
pub struct IdleProvider;

impl VideoCaptureProvider for IdleProvider {
    fn next_frame(&mut self) -> Result<Option<PoolBuffer>, CaptureError> {
        Ok(None)
    }

    fn is_end_of_stream(&self) -> bool {
        false
    }
}

/// Longest single backoff delay (seconds) for automatic reconnection
/// (story 5.1).
const RECONNECT_MAX_DELAY_SECS: u64 = 30;

/// Exponential backoff for automatic network-feed reconnects (story 5.1).
///
/// Delays run 1s, 2s, 4s, 8s, 16s, then cap at 30s (30, 30, ...); the
/// counter resets after a successful connection so the next failure series
/// starts again at 1s. Used only by the capture thread's reconnect helper —
/// never on the winit event loop.
#[derive(Debug, Default)]
pub struct ReconnectBackoff {
    attempt: u32,
}

impl ReconnectBackoff {
    /// Record a failed attempt and return how long to wait before the next
    /// one: 1s, 2s, 4s, 8s, 16s, 30s, 30s, ...
    pub fn next_delay(&mut self) -> Duration {
        self.attempt = self.attempt.saturating_add(1);
        // 1 << min(attempt - 1, 5) saturates at 32; clamp to the 30s cap.
        let shift = self.attempt.saturating_sub(1).min(5);
        let secs = 1u64 << shift;
        Duration::from_secs(secs.min(RECONNECT_MAX_DELAY_SECS))
    }

    /// Failed attempts recorded so far (1-based after the first
    /// [`next_delay`], 0 before any failure).
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// Reset after a successful connection (story 5.1: backoff resets
    /// after a successful connection).
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "audio")]
    use std::sync::Arc;
    use pouncelot_config::TargetResolution;

    fn app(id: u32, title: &str) -> App {
        App {
            id,
            title: title.to_string(),
            hdr_supported: false,
        }
    }

    #[test]
    fn test_select_app_case_insensitive() {
        let apps = vec![app(1, "Desktop"), app(2, "Big Picture")];
        assert_eq!(select_app(&apps, "Desktop").map(|a| a.id), Some(1));
        assert_eq!(select_app(&apps, "desktop").map(|a| a.id), Some(1));
        assert_eq!(select_app(&apps, "BIG PICTURE").map(|a| a.id), Some(2));
        assert_eq!(select_app(&apps, "Steam"), None);
        assert!(select_app(&[], "Desktop").is_none());
    }

    #[test]
    fn test_decide_start_matrix() {
        use StartAction::*;
        // Nothing running (None or 0) -> launch.
        assert_eq!(decide_start(None, 5, false), Launch);
        assert_eq!(decide_start(Some(0), 5, false), Launch);
        assert_eq!(decide_start(Some(0), 5, true), Launch);
        // The wanted app is running -> resume it.
        assert_eq!(decide_start(Some(5), 5, false), Resume(5));
        assert_eq!(decide_start(Some(5), 5, true), Resume(5));
        // Another app is running: resume it on a normal start (never kill
        // a running game) ...
        assert_eq!(decide_start(Some(7), 5, false), Resume(7));
        // ... but quit it when the user explicitly picked another app.
        assert_eq!(decide_start(Some(7), 5, true), CancelThenLaunch);
    }

    #[test]
    fn test_session_config_mapping() {
        let gs = GameStreamConfig {
            resolution: TargetResolution {
                width: 2560,
                height: 1440,
            },
            fps: 120,
            bitrate_kbps: 15000,
            ..Default::default()
        };
        assert!(!session_config(&gs, 42, false).audio);
        let cfg = session_config(&gs, 42, true);
        assert!(cfg.audio);
        assert_eq!(cfg.width, 2560);
        assert_eq!(cfg.height, 1440);
        assert_eq!(cfg.fps, 120);
        assert_eq!(cfg.bitrate_kbps, 15000);
        assert_eq!(cfg.app_id, 42);
    }

    #[test]
    fn test_unpaired_host_is_actionable_error() {
        // R3-b: with a fresh identity dir (no pinned cert for any host) the
        // handshake fails BEFORE any network call, with a message naming the
        // fix. 192.0.2.1 is TEST-NET-1 — unroutable, so even an accidental
        // network attempt could not reach a real host.
        let dir = tempfile::tempdir().expect("tempdir");
        let (status_tx, status_rx) = crossbeam::channel::bounded(1);
        let gs = GameStreamConfig {
            host: "192.0.2.1".to_string(),
            ..Default::default()
        };

        // Match instead of expect_err: NetworkFeed holds a Session that has
        // no Debug impl (and shouldn't need one).
        let err = match NetworkFeed::start(&gs, "Test Feed", dir.path(), status_tx, None, true) {
            Ok(_) => panic!("unpaired host must fail"),
            Err(e) => e,
        };
        let msg = err.to_string();
        assert!(
            msg.contains("pouncelot pair"),
            "error must name the fix, got: {msg}"
        );
        assert!(msg.contains("192.0.2.1"), "error must name the host, got: {msg}");
        drop(status_rx);
    }

    #[test]
    fn test_idle_provider_is_retryable() {
        let mut provider = IdleProvider;
        // Ok(None) forever, never end-of-stream: the capture loop treats
        // this as retryable NoFrameYet and keeps running.
        for _ in 0..3 {
            assert!(provider.next_frame().unwrap().is_none());
        }
        assert!(!provider.is_end_of_stream());
    }

    #[test]
    fn test_feed_color_override() {
        // R3-h: gamestream devices always convert BT.709 limited, regardless
        // of their configured (V4L2-oriented) defaults.
        let mut gs_dev = ConfigDevice::with_defaults("net", "");
        gs_dev.yuv_color_matrix = YuvColorMatrix::Bt601;
        gs_dev.yuv_color_range = YuvColorRange::Full;
        gs_dev.gamestream = Some(GameStreamConfig::default());
        assert_eq!(
            feed_color_override(&gs_dev),
            (YuvColorMatrix::Bt709, YuvColorRange::Limited)
        );

        // V4L2 devices keep their configured values.
        let mut v4l2_dev = ConfigDevice::with_defaults("cam", "/dev/v4l/by-id/cam");
        v4l2_dev.yuv_color_matrix = YuvColorMatrix::Bt601;
        v4l2_dev.yuv_color_range = YuvColorRange::Full;
        assert_eq!(
            feed_color_override(&v4l2_dev),
            (YuvColorMatrix::Bt601, YuvColorRange::Full)
        );
    }

    #[test]
    fn reconnect_backoff_schedule_and_reset() {
        let mut backoff = ReconnectBackoff::default();
        assert_eq!(backoff.attempt(), 0);
        assert_eq!(backoff.next_delay(), Duration::from_secs(1));
        assert_eq!(backoff.attempt(), 1);
        assert_eq!(backoff.next_delay(), Duration::from_secs(2));
        assert_eq!(backoff.next_delay(), Duration::from_secs(4));
        assert_eq!(backoff.next_delay(), Duration::from_secs(8));
        assert_eq!(backoff.next_delay(), Duration::from_secs(16));
        assert_eq!(backoff.next_delay(), Duration::from_secs(30)); // cap hit
        assert_eq!(backoff.next_delay(), Duration::from_secs(30)); // stays capped
        assert_eq!(backoff.next_delay(), Duration::from_secs(30));
        assert_eq!(backoff.attempt(), 8); // eight next_delay() calls so far
        backoff.reset();
        assert_eq!(backoff.attempt(), 0);
        assert_eq!(backoff.next_delay(), Duration::from_secs(1)); // fresh series
    }

    // ---- Plan T9 (rows W4, W7): the sound a session brings ----

    /// The pipeline with the test playback (feature `test-support`): a
    /// player that is never started, so the tests read what it would play
    /// without a sound device.
    #[cfg(feature = "audio")]
    fn test_pipeline() -> std::sync::Mutex<core_pipeline::audio::AudioPipeline> {
        let mut pipeline =
            core_pipeline::audio::AudioPipeline::new(core_pipeline::audio::AudioConfig::default());
        pipeline.add_test_playback();
        std::sync::Mutex::new(pipeline)
    }

    /// What the player would play now; silence when it has none.
    #[cfg(feature = "audio")]
    fn heard(pipeline: &std::sync::Mutex<core_pipeline::audio::AudioPipeline>, len: usize) -> Vec<i16> {
        let mut out = vec![0i16; len];
        pipeline
            .lock()
            .expect("the pipeline is not poisoned")
            .read_test_playback(&mut out);
        out
    }

    /// Rows W4, W7: a session that changes kind — an Opus session without
    /// a config (registers nothing), then a ready feed, then Opus again —
    /// is followed: the ready feed is registered at once, and the Opus
    /// session takes its place when it comes back.
    #[cfg(feature = "audio")]
    #[test]
    fn a_session_that_changes_kind_is_followed() {
        use core_pipeline::sound_convert::{PLAYER_RATE, SampleKind, SoundFormat};
        use core_pipeline::sound_feed::SoundFeed;

        let pipeline = test_pipeline();
        let mut state = None;
        let (_tx, rx) = crossbeam::channel::unbounded::<Vec<u8>>();

        // An Opus session without a config registers nothing, as today:
        // the player stays silent and no session is remembered.
        sync_network_audio(
            Some(StreamAudio {
                name: "game",
                sound: StreamSound::Opus {
                    packets: rx,
                    config: None,
                },
            }),
            &mut state,
            &pipeline,
        );
        assert!(state.is_none());
        assert_eq!(
            pipeline.lock().expect("the pipeline is not poisoned").active_device_name(),
            None
        );

        // The kind changes to a ready feed: registered at once, and the
        // player reads exactly what the test (the source) writes.
        let feed = Arc::new(SoundFeed::new());
        let format = SoundFormat::new(SampleKind::I16, 2, PLAYER_RATE).expect("a valid format");
        sync_network_audio(
            Some(StreamAudio {
                name: "game",
                sound: StreamSound::Ready(Arc::clone(&feed)),
            }),
            &mut state,
            &pipeline,
        );
        assert_eq!(
            pipeline.lock().expect("the pipeline is not poisoned").active_device_name(),
            Some("game")
        );
        let want: Vec<i16> = (0..480).map(|i| i as i16 * 37).collect();
        let want_bytes: Vec<u8> = want.iter().flat_map(|s| s.to_le_bytes()).collect();
        feed.start(format);
        feed.write(&want_bytes);
        assert_eq!(heard(&pipeline, want.len()), want);

        // The kind changes back to Opus (without a config): the ready feed
        // is stopped — a write into it is ignored — and the player gives
        // silence.
        let (_tx, rx) = crossbeam::channel::unbounded::<Vec<u8>>();
        sync_network_audio(
            Some(StreamAudio {
                name: "game",
                sound: StreamSound::Opus {
                    packets: rx,
                    config: None,
                },
            }),
            &mut state,
            &pipeline,
        );
        assert!(state.is_none());
        feed.write(&want_bytes);
        assert_eq!(feed.ring_buffer().available(), 0, "the feed must be stopped");
        assert!(heard(&pipeline, want.len()).iter().all(|&s| s == 0));
    }

    /// Row W4: GameStream's Opus session is registered once its config is
    /// there, stays registered while it is the same, and is gone with the
    /// session.
    #[cfg(feature = "audio")]
    #[test]
    fn an_opus_session_with_a_config_is_registered_until_it_ends() {
        let pipeline = test_pipeline();
        let mut state = None;
        let (_tx, rx) = crossbeam::channel::unbounded::<Vec<u8>>();
        let mut config: moonlight_sys::OPUS_MULTISTREAM_CONFIGURATION =
            unsafe { std::mem::zeroed() };
        config.sampleRate = 48_000;
        config.channelCount = 2;
        config.streams = 1;
        config.coupledStreams = 1;
        config.samplesPerFrame = 240;
        config.mapping[1] = 1;

        for _ in 0..2 {
            sync_network_audio(
                Some(StreamAudio {
                    name: "game",
                    sound: StreamSound::Opus { packets: rx.clone(), config: Some(config) },
                }),
                &mut state,
                &pipeline,
            );
            assert!(state.as_ref().is_some_and(|st| st.worker.is_some()));
            assert_eq!(
                pipeline.lock().expect("the pipeline is not poisoned").active_device_name(),
                Some("game")
            );
        }

        sync_network_audio(None, &mut state, &pipeline);
        assert!(state.is_none());
        assert_eq!(
            pipeline.lock().expect("the pipeline is not poisoned").active_device_name(),
            None
        );
    }

    /// Rows W4, W7: an unchanged ready session does nothing — no lock
    /// taken on the pipeline and no re-registration: the feed's unread
    /// sound survives many turns.
    #[cfg(feature = "audio")]
    #[test]
    fn an_unchanged_ready_session_does_nothing() {
        use core_pipeline::sound_convert::{PLAYER_RATE, SampleKind, SoundFormat};
        use core_pipeline::sound_feed::SoundFeed;

        let pipeline = test_pipeline();
        let mut state = None;
        let feed = Arc::new(SoundFeed::new());
        let format = SoundFormat::new(SampleKind::I16, 2, PLAYER_RATE).expect("a valid format");
        sync_network_audio(
            Some(StreamAudio {
                name: "game",
                sound: StreamSound::Ready(Arc::clone(&feed)),
            }),
            &mut state,
            &pipeline,
        );

        // Unread sound: the test is the only writer, the player never runs.
        let want: Vec<i16> = (0..480).map(|i| i as i16 * 37).collect();
        let want_bytes: Vec<u8> = want.iter().flat_map(|s| s.to_le_bytes()).collect();
        feed.start(format);
        feed.write(&want_bytes);

        // Many turns with the same feed handed out: nothing is done with
        // it, and the unread sound survives.
        for _ in 0..50 {
            sync_network_audio(
                Some(StreamAudio {
                    name: "game",
                    sound: StreamSound::Ready(Arc::clone(&feed)),
                }),
                &mut state,
                &pipeline,
            );
        }
        let mut out = vec![0i16; want.len()];
        pipeline
            .lock()
            .expect("the pipeline is not poisoned")
            .read_test_playback(&mut out);
        assert_eq!(out, want, "the unread sound must survive the turns");
    }
}
