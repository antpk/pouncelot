//! The capture loop: one thread that opens the selected source, reads its
//! pictures, sends them to the window, and switches, reconnects or parks.

use core_pipeline::{
    CaptureOutcome,
    VideoCapture,
};
use core_pipeline::capture_types::{TargetSpec as V4l2TargetSpec, V4l2Controls};
use device_manager::app_paths;
use log::{debug, error, info, warn};
use pouncelot_config::{SourceKind, SpiceLoginKind, VncLoginKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windowing::NetworkFeedStatus;

use spice_client::{Endpoint, SpiceProvider, SpiceTarget};
use remote_input::InputRegistry;
use vnc_client::{VncProvider, VncTarget};
use incus_client::api::ApiError;
use incus_client::bridge::Bridge;
use crate::incus_feed::{IncusProvider, OpenConsole, Screen};
use crate::incus_wait::ShortSessions;
use crate::driver_feed::{
    missing_password_action, session_end_action, store_failed_action, DriverErrorHandle,
    DriverFeedAction,
};
use crate::spice_session::{SessionNews, SpiceSession};

use core_pipeline::buffer_pool::{FramePool, DEFAULT_POOL_CAPACITY};
use gamestream_client::{GameStreamProvider, SessionEvent};
use crate::network_feed::{IdleProvider, NetworkFeed, NetworkFeedError, ReconnectBackoff};
use crate::driver_feed;
#[cfg(feature = "audio")]
use crate::network_feed;

/// Determine whether to use mock capture (for testing without hardware).
pub(crate) fn use_mock_capture() -> bool {
    app_paths::ENV_MOCK.get().is_some()
}

/// Name and kind of one configured feed, as the overlay's feeds list shows it.
pub(crate) fn feed_info(device: &pouncelot_config::ConfigDevice) -> windowing::FeedInfo {
    windowing::live_apply::feed_info(device)
}

/// Whether a GameStream setup failure is terminal for the automatic
/// reconnect (story 5.1): an unpaired host can never be fixed by retrying,
/// so the capture loop should park immediately instead of flashing
/// "Reconnecting" for one round only to park again. Every other failure
/// (offline host, TLS, launch refusal, ...) is worth retrying.
pub(crate) fn setup_failure_parks_reconnect(err: &NetworkFeedError) -> bool {
    matches!(err, NetworkFeedError::NotPaired { .. })
}

/// A capture and its exclusive device claim (ticket 10), kept in one struct
/// so the claim can never outlive the capture: struct fields drop in
/// declaration order, so the capture (and its V4L2 fd) closes BEFORE the
/// claim's flock releases. A `(capture, claim)` tuple would drop in reverse
/// declaration order and release the claim while the fd is still open.
pub(crate) struct ClaimedCapture {
    pub(crate) capture: VideoCapture,
    pub(crate) claim: Option<device_manager::claims::DeviceClaim>,
}

/// Create a VideoCapture for a specific device index (feed).
/// This is the primary function used by both initial capture and feed switching.
///
/// Returns the capture together with its exclusive device claim (ticket 10)
/// as a [`ClaimedCapture`]: the caller holds the
/// [`DeviceClaim`](device_manager::claims::DeviceClaim) exactly as long as
/// the capture and drops it with it (feed switch, Recreate, idle, shutdown).
/// On `Err` the claim — if one was taken — is already dropped again, and the
/// error text is the line the overlay shows (Busy: "<name> is in use in
/// another Pouncelot window", other open failures: "Can't open <name>:
/// <error>").
///
/// `park_reconnect` is set to `true` when the setup failed in a way that
/// retrying cannot fix — GameStream: the host is not paired (see
/// [`setup_failure_parks_reconnect`]); a driver source: no password is
/// saved for it. The caller should then park the automatic reconnect.
///
/// `driver_error` is the driver error-handle slot (story 9.2):
/// [`try_start_driver`] stores the handle of the provider it starts
/// there, and the capture loop reads it back when a driver session ends
/// — the handle outlives the boxed provider (plan Change Log C1).
#[allow(unused_mut)]
pub(crate) fn create_capture_for_feed(
    app_config: &device_manager::AppConfig,
    feed_index: usize,
    network_feed: &mut Option<NetworkFeed>,
    input_registry: &InputRegistry,
    driver_error: &mut Option<DriverErrorHandle>,
    status_tx: &crossbeam::channel::Sender<SessionEvent>,
    proxy: &Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    app_overrides: &std::collections::HashMap<String, String>,
    park_reconnect: &mut bool,
    // Story 9.2 review A: the capture thread's VNC session-liveness flag.
    // Set true when this call installs a live VNC provider, false on every
    // other successful install (and on a VNC start failure). The Err path
    // leaves it untouched — the caller keeps the OLD capture there, so the
    // old session (and the flag) stays as it was.
    driver_session_live: &mut bool,
    #[cfg(feature = "telemetry")] telemetry_logger: Arc<Mutex<core_pipeline::telemetry::LatencyLogger>>,
) -> Result<ClaimedCapture, String> {
    create_capture_for_feed_in(
        None,
        app_config,
        feed_index,
        network_feed,
        input_registry,
        driver_error,
        status_tx,
        proxy,
        app_overrides,
        park_reconnect,
        driver_session_live,
        #[cfg(feature = "telemetry")]
        telemetry_logger,
    )
}

/// [`create_capture_for_feed`] with the Incus config folder given, so tests
/// can point it elsewhere; `None` is the user's own.
#[allow(unused_mut, clippy::too_many_arguments)]
pub(crate) fn create_capture_for_feed_in(
    incus_dir: Option<PathBuf>,
    app_config: &device_manager::AppConfig,
    feed_index: usize,
    network_feed: &mut Option<NetworkFeed>,
    input_registry: &InputRegistry,
    driver_error: &mut Option<DriverErrorHandle>,
    status_tx: &crossbeam::channel::Sender<SessionEvent>,
    proxy: &Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    app_overrides: &std::collections::HashMap<String, String>,
    park_reconnect: &mut bool,
    // Story 9.2 review A: the capture thread's VNC session-liveness flag.
    // Set true when this call installs a live VNC provider, false on every
    // other successful install (and on a VNC start failure). The Err path
    // leaves it untouched — the caller keeps the OLD capture there, so the
    // old session (and the flag) stays as it was.
    driver_session_live: &mut bool,
    #[cfg(feature = "telemetry")] telemetry_logger: Arc<Mutex<core_pipeline::telemetry::LatencyLogger>>,
) -> Result<ClaimedCapture, String> {
    debug!("create_capture_for_feed called for feed {}", feed_index);
    // The network status of the feed that runs now is cleared only once a
    // local capture is open: when this fails on a switch, that feed goes on,
    // and its status (a missing password, a countdown) must stay. The network
    // branches below publish their own status.
    // Ticket 10: a new start attempt clears the previous capture-problem
    // line; the Busy / open-failure paths below report their own reason.
    publish_capture_problem(proxy, None);
    if use_mock_capture() {
        info!("Using mock capture (POUNCELOT_MOCK set)");
        let mut capture = VideoCapture::new_mock(10000);
        #[cfg(feature = "telemetry")]
        capture.set_logger(telemetry_logger);
        // Story 5.2: a mock feed is not a GameStream feed — clear the menu.
        publish_app_list(proxy, false, Vec::new(), None);
        stop_session_if_any(network_feed);
        // Story 9.2 review A: a mock capture is never a live VNC session.
        *driver_session_live = false;
        publish_network_status(proxy, None);
        return Ok(ClaimedCapture { capture, claim: None });
    }

    let device = app_config.devices.get(feed_index)
        .ok_or_else(|| format!("Feed index {} out of range ({} devices configured)", feed_index, app_config.devices.len()))?;

    // GameStream network feed (story 3): build the session on this thread
    // and wrap it in a GameStreamProvider. Never return Err from here — an
    // Err on a feed switch would keep the OLD feed active even though its
    // session was just stopped below, freezing the last frame; the error
    // path returns an idle capture instead (R3-a/R3-b/R3-c).
    match device.kind() {
        SourceKind::GameStream(gs) => {
            // Story 5.1: the overlay shows the connection state from here on.
            publish_network_status(proxy, Some(NetworkFeedStatus::Connecting));
            match try_start_gamestream(
                app_config,
                feed_index,
                network_feed,
                status_tx,
                app_overrides,
                proxy,
                #[cfg(feature = "telemetry")] telemetry_logger.clone(),
            ) {
                Ok(capture) => {
                    publish_network_status(proxy, Some(NetworkFeedStatus::Streaming));
                    // Story 9.2 review A: a GameStream session is not a VNC
                    // session — the VNC gates must read "dead".
                    *driver_session_live = false;
                    return Ok(ClaimedCapture { capture, claim: None });
                }
                Err(e) => {
                    // R3-a/R3-b/R3-c: log the actionable error and fall back to
                    // an idle capture — the switch still succeeds, the capture
                    // thread keeps running, and no frames are shown.
                    error!("GameStream feed '{}' setup failed: {}", device.name, e);
                    // Story 5.2: no session, no menu — clear the app list.
                    publish_app_list(proxy, false, Vec::new(), None);
                    publish_network_status(proxy, Some(e.status()));
                    // Story 5.1: tell the caller when retrying is pointless so
                    // it can park the auto-reconnect right away.
                    *park_reconnect = setup_failure_parks_reconnect(&e);
                    // Story 9.2 review A: no VNC session here either.
                    *driver_session_live = false;
                    return Ok(ClaimedCapture {
                        capture: idle_capture(gs.fps, #[cfg(feature = "telemetry")] telemetry_logger),
                        claim: None,
                    });
                }
            }
        }
        SourceKind::Capture => {}
        // Story 9.2: VNC and SPICE are driver sources — the driver
        // connects on its own thread and a failure is asynchronous, so
        // this never returns Err either (an Err on a feed switch would
        // keep the OLD feed active even though its session was just
        // stopped below, freezing the last frame). Setup-time failures
        // are credential problems only; publish the status and fall back
        // to an idle capture, exactly like the GameStream branch.
        SourceKind::Vnc(_) | SourceKind::Spice(_) => {
            // Stop a live GameStream session from the previous feed first
            // (same as the mock and V4L2 paths): switching away must drop
            // the session, not leave it running (R3-d).
            stop_session_if_any(network_feed);
            publish_network_status(proxy, Some(NetworkFeedStatus::Connecting));
            match try_start_driver(
                incus_dir,
                app_config,
                feed_index,
                input_registry,
                driver_error,
                proxy,
                #[cfg(feature = "telemetry")] telemetry_logger.clone(),
            ) {
                Ok(capture) => {
                    // Story 9.2 review A: a live driver provider is
                    // installed — the reconnect/switch/retarget gates must
                    // read "live". Story 9.2 review D: NO Streaming status
                    // here — the provider connects asynchronously; the
                    // status stays Connecting until the first frame
                    // arrives (the capture loop's Frame arm publishes
                    // Streaming once).
                    *driver_session_live = true;
                    return Ok(ClaimedCapture { capture, claim: None });
                }
                Err(action) => {
                    // R3-a/R3-b/R3-c pattern: log the actionable reason
                    // and fall back to an idle capture — the switch still
                    // succeeds, the capture thread keeps running, and no
                    // frames are shown.
                    error!("feed '{}' could not start: {}", device.name, action.status().display());
                    // A driver source has no app menu — clear any list a
                    // previous feed published (story 5.2).
                    publish_app_list(proxy, false, Vec::new(), None);
                    publish_network_status(proxy, Some(action.status().clone()));
                    // A missing password parks the auto-reconnect right
                    // away — retrying cannot fix a credential that was
                    // never saved; a broken store retries instead.
                    *park_reconnect = action.parks();
                    // Story 9.2 review A: the start failed — no live session.
                    *driver_session_live = false;
                    return Ok(ClaimedCapture {
                        capture: idle_capture(
                            app_config.pipeline.fps,
                            #[cfg(feature = "telemetry")] telemetry_logger,
                        ),
                        claim: None,
                    });
                }
            }
        }
    }

    // Prefer the persistent by-id symlink over the /dev/videoN node: node
    // numbers reorder between boots, the by-id path does not (AGENTS.md).
    // Fall back to video_node only when by_id is unset/empty; when neither
    // is set there is no path to open, so fail with an actionable message
    // instead of handing an empty string down to the V4L2 open.
    let device_path = if device.by_id.is_empty() {
        device.video_node.as_deref().filter(|s| !s.is_empty()).ok_or_else(|| {
            format!(
                "Device '{}' has no usable path: set by_id (the /dev/v4l/by-id symlink) or video_node in the config",
                device.name
            )
        })?
    } else {
        &device.by_id
    };
    info!(
        "Creating capture from feed {} — device: {} ({})",
        feed_index, device.name, device_path
    );

    // Ticket 10: one Pouncelot copy at a time per capture card. Only the
    // stable by-id path is claimed — a video_node fallback may point at a
    // node another copy already holds through its by-id symlink, so a
    // node-keyed claim would protect nothing. An Io error never blocks
    // capture: log it and carry on unclaimed.
    let mut device_claim = None;
    if !device.by_id.is_empty() {
        match device_manager::claims::try_claim(device_path) {
            Ok(claim) => device_claim = Some(claim),
            Err(device_manager::claims::ClaimError::Busy { pid }) => {
                // The caller turns this Err into the overlay line and the
                // idle/keep-old-feed behaviour; the holder pid goes to the
                // log, not the screen.
                error!(
                    "Capture '{}' is claimed by another Pouncelot copy (holder pid: {:?})",
                    device.name, pid
                );
                return Err(format!("{} is in use in another Pouncelot window", device.name));
            }
            Err(device_manager::claims::ClaimError::Io(e)) => {
                warn!("Device claim for {} failed ({}); carrying on unclaimed", device_path, e);
            }
        }
    }

    // Build target spec from config (or use defaults). A missing or zero
    // target_fps falls back to 60.
    let fps = device.target_fps.filter(|&f| f > 0).unwrap_or(60);
    let target = if let Some(res) = &device.target_resolution {
        V4l2TargetSpec { width: res.width, height: res.height, fps }
    } else {
        V4l2TargetSpec { width: 1920, height: 1080, fps }
    };

    // Build V4L2 controls from config (or use defaults)
    let controls = if let Some(ctrls) = &device.controls {
        debug!("Device '{}' has V4L2 controls: brightness={:?} contrast={:?}",
            device.name, ctrls.brightness, ctrls.contrast);
        V4l2Controls {
            brightness: ctrls.brightness,
            contrast: ctrls.contrast,
            saturation: ctrls.saturation,
            hue: ctrls.hue,
        }
    } else {
        debug!("Device '{}' has no V4L2 controls in config",
            device.name);
        Default::default()
    };

    // Try V4L2 first with full config, fall back to auto-detection
    let mut capture = match VideoCapture::new_v4l2_with_config(device_path, target, controls) {
        Ok(capture) => {
            info!("V4L2 capture initialized successfully");
            capture
        }
        Err(e) => {
            warn!("V4L2 init failed, falling back: {}", e);
            // Ticket 10: "Can't open <name>: <error>" is the overlay line
            // for any other open failure. The claim (if taken) drops with
            // this Err — a failed open must not hold the card.
            VideoCapture::new_auto(device_path)
                .map_err(|e| format!("Can't open {}: {}", device.name, e))?
        }
    };

    // Share telemetry logger for cross-thread frame correlation (FR14)
    #[cfg(feature = "telemetry")]
    capture.set_logger(telemetry_logger);

    // Story 5.2: a V4L2 feed is not a GameStream feed — clear the menu.
    publish_app_list(proxy, false, Vec::new(), None);
    stop_session_if_any(network_feed);
    // Story 9.2 review A: switching to a local feed drops any VNC session.
    *driver_session_live = false;
    publish_network_status(proxy, None);
    Ok(ClaimedCapture { capture, claim: device_claim })
}

/// R3-d/R3-f: stop any active GameStream session when switching to a local
/// (V4L2/mock) feed. Dropping the slot runs `NetworkFeed::Drop` →
/// `Session::stop` (LiStopConnection, never `/cancel` — the host app keeps
/// running so switching back resumes fast). Called only after the new
/// capture is built successfully, so a failed V4L2 open keeps the old feed —
/// session included — alive instead of freezing it (an `Err` on switch keeps
/// the old feed active; see the design note on the gamestream branch).
pub(crate) fn stop_session_if_any(network_feed: &mut Option<NetworkFeed>) {
    if network_feed.take().is_some() {
        info!("Stopped GameStream session — switching to a local capture feed");
    }
}

/// Idle capture for the GameStream error path (R3-a/R3-b/R3-c): an
/// [`IdleProvider`] never produces frames, so the capture loop treats every
/// iteration as retryable `NoFrameYet` — the thread keeps running, pacing
/// sleeps normally, and the error budget never trips.
#[allow(unused_mut)]
pub(crate) fn idle_capture(
    fps: u32,
    #[cfg(feature = "telemetry")] telemetry_logger: Arc<Mutex<core_pipeline::telemetry::LatencyLogger>>,
) -> VideoCapture {
    let mut capture = VideoCapture::new_with_provider(
        Box::new(IdleProvider),
        FramePool::new(DEFAULT_POOL_CAPACITY),
        fps,
    );
    #[cfg(feature = "telemetry")]
    capture.set_logger(telemetry_logger);
    capture
}

/// Start a fresh GameStream session for `device_index` and wrap it in a
/// capture (story 5.1). Shared by [`create_capture_for_feed`] (initial
/// capture and feed switch) and [`reconnect_network_feed`], so reconnect
/// re-runs the full feed lifecycle — `NetworkFeed::start` already does
/// resume-if-running-else-launch. Stops any previous session first (Session
/// has a single-session guard; dropping the slot runs `Session::stop` —
/// never `/cancel`, R3-d).
#[allow(unused_mut)]
pub(crate) fn try_start_gamestream(
    app_config: &device_manager::AppConfig,
    device_index: usize,
    network_feed: &mut Option<NetworkFeed>,
    status_tx: &crossbeam::channel::Sender<SessionEvent>,
    app_overrides: &std::collections::HashMap<String, String>,
    proxy: &Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    #[cfg(feature = "telemetry")] telemetry_logger: Arc<Mutex<core_pipeline::telemetry::LatencyLogger>>,
) -> Result<VideoCapture, NetworkFeedError> {
    let device = app_config.devices.get(device_index).ok_or_else(|| {
        NetworkFeedError::Identity(format!("feed index {} out of range", device_index))
    })?;
    let gs = match device.kind() {
        SourceKind::GameStream(gs) => gs,
        SourceKind::Capture => {
            return Err(NetworkFeedError::Identity(format!(
                "device '{}' has no gamestream config",
                device.name
            )));
        }
        SourceKind::Vnc(_) => {
            // Defensive: the capture loop only routes GameStream feeds
            // here (VNC starts through try_start_vnc).
            return Err(NetworkFeedError::Identity(format!(
                "device '{}' is a VNC feed — not a GameStream feed",
                device.name
            )));
        }
        SourceKind::Spice(_) => {
            // Defensive: SPICE sources never open a session yet (task 2b).
            return Err(NetworkFeedError::Identity(format!(
                "device '{}' is a SPICE feed — not a GameStream feed",
                device.name
            )));
        }
    };

    // Stop the previous session before starting a new one (Session has
    // a single-session guard). Dropping the slot runs NetworkFeed::Drop
    // → Session::stop — never /cancel (R3-d), so the host app keeps
    // running and switching back resumes fast.
    if network_feed.take().is_some() {
        info!("Stopped previous GameStream session before starting feed '{}'", device.name);
    }

    // Identity + pinned host certificates live under pouncelot/gamestream
    // (the same directory `pouncelot pair` writes to).
    let identity_dir = app_paths::gamestream_dir().ok_or_else(|| {
        NetworkFeedError::Identity(
            "no config directory available — cannot load client identity".to_string(),
        )
    })?;

    // Story 5.2: the user's menu pick for this feed (sticky in memory;
    // never written to config) wins over the configured default app.
    let app_override = app_overrides.get(&device.name).map(|s| s.as_str());
    let feed = NetworkFeed::start(gs, &device.name, &identity_dir, status_tx.clone(), app_override)?;

    // Story 5.2: publish the host's app list for the overlay menu —
    // filtered/ordered per gs.apps; names the host lacks are skipped and
    // logged. Runs on this (capture) thread; the window only stores the
    // latest list.
    let app_items: Vec<windowing::AppMenuItem> = feed
        .apps
        .iter()
        .map(|a| windowing::AppMenuItem { app_id: a.id, title: a.title.clone() })
        .collect();
    let (menu_apps, skipped) = windowing::app_menu::filter_and_order(&app_items, &gs.apps);
    if !skipped.is_empty() {
        warn!(
            "Feed '{}': configured gs.apps not offered by the host, skipped in menu: {}",
            device.name,
            skipped.join(", ")
        );
    }
    let current_title = feed.app.title.clone();

    let pool = FramePool::new(DEFAULT_POOL_CAPACITY);
    let provider = GameStreamProvider::new(
        feed.session.video_receiver(),
        pool.clone(),
        // Ask the host for a keyframe when the decoder hits an error
        // (channel overflow, lost IDR) — R3 recovery path.
        || unsafe { moonlight_sys::LiRequestIdrFrame() },
    );
    let mut capture = VideoCapture::new_with_provider(Box::new(provider), pool, gs.fps);
    #[cfg(feature = "telemetry")]
    capture.set_logger(telemetry_logger);
    *network_feed = Some(feed);
    publish_app_list(proxy, true, menu_apps, Some(current_title.clone()));
    info!("Feed '{}': GameStream network feed active — app '{}'", device.name, current_title);
    Ok(capture)
}

/// Start a VNC feed for `device_index` (story 9.2): load the source's
/// password from the secret store ON THIS THREAD (the keyring is an
/// external call — never on the winit event loop), build the target and
/// hand the provider to a fresh [`VideoCapture`].
///
/// The connection itself is asynchronous — the driver reports failures
/// later through `CaptureOutcome::EndOfStream`, decided by
/// [`session_end_action`]. The only setup-time failures are credentials:
/// a missing password parks ([`missing_password_action`]), a
/// secret-store failure retries ([`store_failed_action`]).
///
/// Plan Change Log C1: the [`DriverErrorHandle`] MUST be taken BEFORE the
/// provider is boxed into the capture — afterwards the provider belongs
/// to the capture, and the handle is the only way to read why a session
/// ended. The password never enters a log line or a status (INV-3).
#[allow(unused_mut)]
pub(crate) fn try_start_vnc(
    app_config: &device_manager::AppConfig,
    device_index: usize,
    input_registry: &InputRegistry,
    driver_error: &mut Option<DriverErrorHandle>,
    proxy: &Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    #[cfg(feature = "telemetry")] telemetry_logger: Arc<Mutex<core_pipeline::telemetry::LatencyLogger>>,
) -> Result<VideoCapture, DriverFeedAction> {
    let device = app_config.devices.get(device_index).ok_or_else(|| {
        DriverFeedAction::Park(NetworkFeedStatus::StreamFailed {
            reason: "feed index out of range".to_string(),
        })
    })?;
    let vnc = match device.kind() {
        SourceKind::Vnc(vnc) => vnc,
        // Defensive: the caller matched the kind before calling.
        _ => {
            return Err(DriverFeedAction::Park(NetworkFeedStatus::StreamFailed {
                reason: format!("device '{}' has no VNC config", device.name),
            }));
        }
    };

    // The password lives in the secret store, keyed by the source's
    // stable id (story 9.4). A device without an id cannot have one
    // stored; a `none` login never touches the store at all (story 9.2
    // review F — driver_feed::login_outcome would ignore it anyway). The
    // configured store is tried first and the other one second (story
    // 9.2 review E): the store choice does not move existing passwords,
    // so one may sit in either.
    let stored = match device.id.as_deref() {
        Some(id) if vnc.login != VncLoginKind::None => driver_feed::load_password_fallback(
            app_config.secrets.store,
            id,
            driver_feed::load_stored_password,
        ),
        _ => Ok(None),
    };
    let login = match driver_feed::login_outcome(vnc.login, &vnc.user, stored) {
        driver_feed::VncLoginOutcome::Ready(login) => login,
        driver_feed::VncLoginOutcome::MissingPassword => return Err(missing_password_action()),
        driver_feed::VncLoginOutcome::StoreFailed => return Err(store_failed_action()),
    };

    let target = VncTarget {
        host: vnc.host.clone(),
        port: vnc.port,
        login,
        // Story 9.2 review R2: pace the driver's refresh requests and
        // frames at the rate Pouncelot displays at, not a fixed 30/s.
        max_fps: app_config.pipeline.fps,
        // Story 9.3 task 6: claim this source's input slot. The driver
        // releases everything a previous connection may have left held,
        // brings this generation online, and drains the window's input
        // from here (plan P12). A source with no registry key (no id and
        // no vnc block — defensive only) stays view-only.
        input: match device.input_slot_key() {
            Some(key) => {
                let slot = input_registry.slot_for(&key);
                let gen = slot.begin_connection();
                Some((slot, gen))
            }
            None => None,
        },
    };
    let provider = VncProvider::connect(target);
    // Plan Change Log C1: take the error handle BEFORE boxing — from
    // here on the provider belongs to the capture, and this handle is
    // the only way to read why a session ended.
    *driver_error = Some(DriverErrorHandle::Vnc(provider.error_handle()));

    let pool = FramePool::new(DEFAULT_POOL_CAPACITY);
    let mut capture =
        VideoCapture::new_with_provider(Box::new(provider), pool, app_config.pipeline.fps);
    #[cfg(feature = "telemetry")]
    capture.set_logger(telemetry_logger);
    // VNC has no app menu — clear any list a previous feed published.
    publish_app_list(proxy, false, Vec::new(), None);
    info!("Feed '{}': VNC network feed active — {}:{}", device.name, vnc.host, vnc.port);
    Ok(capture)
}

/// The capture source of an Incus VM. Everything that touches the config
/// folder or the server happens in the opener, on the provider's thread.
pub(crate) fn start_incus(
    incus_dir: Option<PathBuf>,
    incus: &pouncelot_config::SpiceIncusConfig,
    max_fps: u32,
    input: Option<(Arc<remote_input::InputSlot>, u64)>,
) -> IncusProvider {
    let (remote, project, instance) =
        (incus.remote.clone(), incus.project.clone(), incus.instance.clone());
    info!("Opening the console of Incus VM '{instance}' (server '{remote}', project '{project}')");
    let vm = format!("{remote}/{project}/{instance}");
    let host = format!("{instance} on {remote}");
    let open = move || -> Result<Box<dyn OpenConsole>, ApiError> {
        let dir = incus_dir
            .clone()
            .or_else(incus_client::files::default_config_dir)
            .ok_or(ApiError::NotFound)?;
        let remotes = incus_client::files::read_remotes(&dir).map_err(|error| {
            warn!("{error}");
            ApiError::Files(incus_client::tls::TlsFilesError::Damaged("config.yml"))
        })?;
        let found = remotes
            .iter()
            .find(|found| found.name == remote)
            .filter(|found| matches!(found.access, incus_client::files::Access::Usable { .. }))
            .ok_or(ApiError::NotFound)?;
        let bridge = Bridge::open(&dir, found, &project, &instance)?;
        Ok(Box::new(bridge))
    };
    let start_screen = move |socket: &Path| -> Box<dyn Screen> {
        let target = SpiceTarget {
            host,
            endpoint: Endpoint::Unix(socket.to_path_buf()),
            password: None,
            ca_file: None,
            max_fps,
        };
        Box::new(SpiceProvider::connect_with_input(target, input))
    };
    IncusProvider::start(vm, open, start_screen)
}

/// Start a SPICE feed for `device_index` (story 10): load the source's
/// password from the secret store ON THIS THREAD (the keyring is an
/// external call — never on the winit event loop), build the target and
/// hand the provider to a fresh [`VideoCapture`].
///
/// The connection itself is asynchronous — the driver reports failures
/// later through `CaptureOutcome::EndOfStream`, decided by
/// [`spice_session_end_action`]. The only setup-time failures are
/// credentials: a missing password parks ([`missing_password_action`]),
/// a secret-store failure retries ([`store_failed_action`]).
///
/// Plan Change Log C1: the [`DriverErrorHandle`] MUST be taken BEFORE the
/// provider is boxed into the capture — afterwards the provider belongs
/// to the capture, and the handle is the only way to read why a session
/// ended. The password never enters a log line or a status (INV-3).
#[allow(unused_mut)]
pub(crate) fn try_start_spice(
    incus_dir: Option<PathBuf>,
    app_config: &device_manager::AppConfig,
    device_index: usize,
    input_registry: &InputRegistry,
    driver_error: &mut Option<DriverErrorHandle>,
    proxy: &Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    #[cfg(feature = "telemetry")] telemetry_logger: Arc<Mutex<core_pipeline::telemetry::LatencyLogger>>,
) -> Result<VideoCapture, DriverFeedAction> {
    let device = app_config.devices.get(device_index).ok_or_else(|| {
        DriverFeedAction::Park(NetworkFeedStatus::StreamFailed {
            reason: "feed index out of range".to_string(),
        })
    })?;
    let spice = match device.kind() {
        SourceKind::Spice(spice) => spice,
        // Defensive: the caller matched the kind before calling.
        _ => {
            return Err(DriverFeedAction::Park(NetworkFeedStatus::StreamFailed {
                reason: format!("device '{}' has no SPICE config", device.name),
            }));
        }
    };

    // The password lives in the secret store, keyed by the source's
    // stable id (story 9.4). A device without an id cannot have one
    // stored; a `none` login never touches the store at all. The
    // configured store is tried first and the other one second (story
    // 9.2 review E): the store choice does not move existing passwords,
    // so one may sit in either.
    // An Incus source has no password of its own.
    let stored = match device.id.as_deref() {
        Some(id) if spice.incus.is_none() && spice.login == SpiceLoginKind::Password => driver_feed::load_password_fallback(
            app_config.secrets.store,
            id,
            driver_feed::load_stored_password,
        ),
        _ => Ok(None),
    };
    let password = if spice.incus.is_some() {
        None
    } else {
        match driver_feed::spice_login_outcome(spice.login, stored) {
            driver_feed::SpiceLoginOutcome::Ready(password) => password,
            driver_feed::SpiceLoginOutcome::MissingPassword => return Err(missing_password_action()),
            driver_feed::SpiceLoginOutcome::StoreFailed => return Err(store_failed_action()),
        }
    };

    // Story 10.5 task 5b (row I2): with KVM on, claim this source's input
    // slot and hand it to the driver; without KVM the session stays
    // view-only. A source with no registry key is defensive only.
    let input = if device.kvm.as_ref().is_some_and(|k| k.enabled) {
        match device.input_slot_key() {
            Some(key) => {
                let slot = input_registry.slot_for(&key);
                let gen = slot.begin_connection();
                Some((slot, gen))
            }
            None => None,
        }
    } else {
        None
    };
    // Plan Change Log C1: take the error handle BEFORE boxing — from
    // here on the provider belongs to the capture, and this handle is
    // the only way to read why a session ended.
    let provider: Box<dyn core_pipeline::VideoCaptureProvider> = if let Some(incus) = &spice.incus {
        let provider = start_incus(incus_dir, incus, app_config.pipeline.fps, input);
        *driver_error = Some(DriverErrorHandle::Incus(provider.handle()));
        Box::new(provider)
    } else {
        let target = SpiceTarget {
            host: spice.host.trim().to_string(),
            // The config carries TCP ports only; a local socket reaches the
            // driver through another route (plan task 3).
            endpoint: Endpoint::Tcp {
                port: spice.port,
                tls_port: spice.tls_port,
            },
            password,
            ca_file: spice.ca_file.clone(),
            // Story 9.2 review R2, as VNC: pace the driver's frames at the
            // rate Pouncelot displays at.
            max_fps: app_config.pipeline.fps,
        };
        let provider = SpiceProvider::connect_with_input(target, input);
        *driver_error = Some(DriverErrorHandle::Spice(provider.error_handle()));
        Box::new(provider)
    };

    let pool = FramePool::new(DEFAULT_POOL_CAPACITY);
    let mut capture =
        VideoCapture::new_with_provider(provider, pool, app_config.pipeline.fps);
    #[cfg(feature = "telemetry")]
    capture.set_logger(telemetry_logger);
    // SPICE has no app menu — clear any list a previous feed published.
    publish_app_list(proxy, false, Vec::new(), None);
    // An Incus source has said where it connects when it started.
    if spice.incus.is_some() {
        return Ok(capture);
    }
    // The log names the endpoint the session uses: the TLS port when
    // set, else the plain port. The encryption is the TLS port's
    // presence — never the password (INV-3).
    let endpoint = match spice.endpoint_port() {
        Some(port) => port.to_string(),
        None => "no port".to_string(),
    };
    let encryption = if spice.tls_port.is_some() { "encrypted" } else { "not encrypted" };
    info!(
        "Feed '{}': SPICE network feed active — {}:{} ({})",
        device.name, spice.host, endpoint, encryption
    );
    Ok(capture)
}

/// Start any driver feed (VNC or SPICE) for `device_index`: an
/// exhaustive match on the device kind, so a new kind fails to compile
/// here instead of being silently misrouted. Capture cards and
/// GameStream feeds are not driver sources — reaching them here is a
/// caller bug, reported as a parking stream failure.
pub(crate) fn try_start_driver(
    incus_dir: Option<PathBuf>,
    app_config: &device_manager::AppConfig,
    device_index: usize,
    input_registry: &InputRegistry,
    driver_error: &mut Option<DriverErrorHandle>,
    proxy: &Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    #[cfg(feature = "telemetry")] telemetry_logger: Arc<Mutex<core_pipeline::telemetry::LatencyLogger>>,
) -> Result<VideoCapture, DriverFeedAction> {
    let device = app_config.devices.get(device_index).ok_or_else(|| {
        DriverFeedAction::Park(NetworkFeedStatus::StreamFailed {
            reason: "feed index out of range".to_string(),
        })
    })?;
    match device.kind() {
        SourceKind::Vnc(_) => try_start_vnc(
            app_config,
            device_index,
            input_registry,
            driver_error,
            proxy,
            #[cfg(feature = "telemetry")]
            telemetry_logger,
        ),
        SourceKind::Spice(_) => try_start_spice(
            incus_dir,
            app_config,
            device_index,
            input_registry,
            driver_error,
            proxy,
            #[cfg(feature = "telemetry")]
            telemetry_logger,
        ),
        SourceKind::Capture | SourceKind::GameStream(_) => {
            Err(DriverFeedAction::Park(NetworkFeedStatus::StreamFailed {
                reason: "not a driver source".to_string(),
            }))
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How many statuses this thread published, for the tests.
    pub(crate) static NETWORK_STATUSES_PUBLISHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Push a network feed status to the overlay via the event-loop proxy
/// (story 5.1). Only the capture thread calls this. The capture thread owns all network-feed I/O; the overlay
/// only ever reads the latest status from its own field — no I/O and no
/// allocation on the winit hot path (INV-1). Send failures mean the event
/// loop is gone (app shutting down): nothing to do.
pub(crate) fn publish_network_status(
    proxy: &Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    status: Option<NetworkFeedStatus>,
) {
    #[cfg(test)]
    NETWORK_STATUSES_PUBLISHED.set(NETWORK_STATUSES_PUBLISHED.get() + 1);
    // Poison-safe: a poisoned lock only means another thread panicked while
    // holding it; dropping the status is strictly better than unwinding.
    let holder = match proxy.lock() {
        Ok(h) => h,
        Err(_) => {
            debug!("publish_network_status: proxy lock poisoned — status dropped");
            return;
        }
    };
    if let Some(proxy) = holder.as_ref() {
        if let Err(e) = proxy.send_event(windowing::WindowCommand::SetNetworkStatus(status)) {
            debug!("publish_network_status: send_event failed: {}", e);
        }
    }
}

/// Push the host's app list (or a clear) to the overlay via the event-loop
/// proxy (story 5.2). Same poison-safe pattern as [`publish_network_status`]:
/// the window only ever stores the latest list — no I/O on the winit thread.
/// `active` gates the menu: only GameStream feeds may open it (R6-06).
pub(crate) fn publish_app_list(
    proxy: &Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    active: bool,
    apps: Vec<windowing::AppMenuItem>,
    current: Option<String>,
) {
    let holder = match proxy.lock() {
        Ok(h) => h,
        Err(_) => {
            debug!("publish_app_list: proxy lock poisoned — app list dropped");
            return;
        }
    };
    if let Some(proxy) = holder.as_ref() {
        if let Err(e) = proxy.send_event(windowing::WindowCommand::SetAppList { active, apps, current }) {
            debug!("publish_app_list: send_event failed: {}", e);
        }
    }
}

/// Push a capture-problem line (or clear it) to the overlay via the
/// event-loop proxy (ticket 10). Same poison-safe pattern as
/// [`publish_network_status`]: the window only ever stores the latest line —
/// no I/O on the winit thread. `None` clears the line.
pub(crate) fn publish_capture_problem(
    proxy: &Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    problem: Option<String>,
) {
    let holder = match proxy.lock() {
        Ok(h) => h,
        Err(_) => {
            debug!("publish_capture_problem: proxy lock poisoned — problem dropped");
            return;
        }
    };
    if let Some(proxy) = holder.as_ref() {
        if let Err(e) = proxy.send_event(windowing::WindowCommand::SetCaptureProblem(problem)) {
            debug!("publish_capture_problem: send_event failed: {}", e);
        }
    }
}

/// Automatically reconnect the active network feed with exponential
/// backoff (story 5.1): 1s, 2s, 4s, 8s, 16s, then capped at 30s; the
/// counter resets after a successful connection. Runs ONLY on the capture
/// thread — never on the winit event loop.
///
/// Stops retrying when the user switches to another feed (the pending
/// switch is left in the channel for the capture loop to handle), when the
/// app shuts down, or when the host is unpaired — pairing needs
/// `pouncelot pair <host>` and no amount of retrying fixes it.
///
/// Returns the new capture on success, or `None` when interrupted or
/// terminal. While waiting, publishes a `Reconnecting` status once per
/// elapsed second so the overlay shows a live countdown.
/// Failed reconnect attempts with a menu-picked app before falling back to
/// the feed's configured app (see [`reconnect_network_feed`]).
pub(crate) const OVERRIDE_RETRY_LIMIT: u32 = 3;

#[allow(unused_mut)]
pub(crate) fn reconnect_network_feed(
    app_config: &device_manager::AppConfig,
    current_feed: usize,
    network_feed: &mut Option<NetworkFeed>,
    status_tx: &crossbeam::channel::Sender<SessionEvent>,
    app_overrides: &mut std::collections::HashMap<String, String>,
    shutdown: &AtomicBool,
    feed_switch_rx: &crossbeam::channel::Receiver<windowing::live_apply::CaptureCommand>,
    app_switch_rx: &crossbeam::channel::Receiver<String>,
    proxy: &Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    backoff: &mut ReconnectBackoff,
    #[cfg(feature = "telemetry")] telemetry_logger: Arc<Mutex<core_pipeline::telemetry::LatencyLogger>>,
) -> Option<VideoCapture> {
    // Not a network feed (config changed under us?) — nothing to reconnect.
    let device = app_config.devices.get(current_feed)?;
    match device.kind() {
        SourceKind::Capture => return None,
        SourceKind::GameStream(_) => {}
        // Defensive: driver feeds reconnect through
        // reconnect_driver_feed — the capture loop routes by kind.
        SourceKind::Vnc(_) => return None,
        SourceKind::Spice(_) => return None,
    }

    loop {
        // Wait out the current backoff delay in ≤1s steps so shutdown and
        // feed switches are honored quickly, publishing the countdown once
        // per elapsed second.
        let delay = backoff.next_delay();
        let attempt = backoff.attempt();
        let mut remaining = delay;
        while !remaining.is_zero() {
            if shutdown.load(Ordering::Relaxed) {
                info!("Feed {}: reconnect aborted — shutdown requested", current_feed);
                return None;
            }
            if !feed_switch_rx.is_empty() {
                info!("Feed {}: reconnect aborted — command pending", current_feed);
                return None;
            }
            // A new app pick supersedes this retry; the capture loop handles
            // it (and un-parks) as soon as we return.
            if !app_switch_rx.is_empty() {
                info!("Feed {}: reconnect aborted — app switch pending", current_feed);
                return None;
            }
            publish_network_status(
                proxy,
                Some(NetworkFeedStatus::Reconnecting {
                    attempt,
                    retry_in_secs: remaining.as_secs().max(1),
                }),
            );
            let step = remaining.min(Duration::from_secs(1));
            std::thread::sleep(step);
            remaining -= step;
        }

        match try_start_gamestream(
            app_config,
            current_feed,
            network_feed,
            status_tx,
            app_overrides,
            proxy,
            #[cfg(feature = "telemetry")] telemetry_logger.clone(),
        ) {
            Ok(new_capture) => {
                // A successful connection resets the backoff (story 5.1).
                backoff.reset();
                publish_network_status(proxy, Some(NetworkFeedStatus::Streaming));
                info!("Feed {}: GameStream reconnect succeeded", current_feed);
                return Some(new_capture);
            }
            Err(NetworkFeedError::NotPaired { host }) => {
                // Terminal: retrying cannot fix a missing pairing.
                error!(
                    "Feed {}: host '{}' is not paired — run `pouncelot pair {}`; not retrying",
                    current_feed, host, host
                );
                publish_network_status(proxy, Some(NetworkFeedStatus::NotPaired { host }));
                return None;
            }
            Err(e) => {
                warn!(
                    "Feed {}: reconnect attempt {} failed: {}",
                    current_feed, attempt, e
                );
                publish_network_status(proxy, Some(e.status()));
                // A menu pick counts as an explicit choice, so every attempt
                // with it /cancels whatever the host runs. Don't do that
                // forever: after a few failures fall back to the configured
                // app, which resumes a running app instead of cancelling it.
                if attempt >= OVERRIDE_RETRY_LIMIT {
                    if let Some(pick) = app_overrides.remove(&device.name) {
                        warn!(
                            "Feed {}: '{}' failed {} times — falling back to the configured app",
                            current_feed, pick, attempt
                        );
                    }
                }
            }
        }
    }
}

/// Automatically reconnect the active driver feed (VNC or SPICE) with the
/// same exponential backoff as GameStream (story 9.2): wait out
/// `backoff.next_delay()` in ≤1s steps — publishing the `Reconnecting`
/// countdown — then start a fresh provider through [`try_start_driver`].
///
/// The driver connects asynchronously, so a new provider is a success
/// even if it fails right after; a session that dies before its first
/// frame comes back as `EndOfStream` and is decided by
/// [`session_end_action`]. The backoff counter is NOT reset here — the
/// capture loop resets it once the first frame proves the session works.
///
/// Stops retrying when the user switches to another feed (the pending
/// switch is left in the channel for the capture loop to handle), when
/// the app shuts down, or when a retry turns up a parking failure (the
/// password was deleted mid-loop). Returns the new capture, or `None`
/// when interrupted or terminal.
pub(crate) fn reconnect_driver_feed(
    app_config: &device_manager::AppConfig,
    current_feed: usize,
    input_registry: &InputRegistry,
    driver_error: &mut Option<DriverErrorHandle>,
    shutdown: &AtomicBool,
    feed_switch_rx: &crossbeam::channel::Receiver<windowing::live_apply::CaptureCommand>,
    proxy: &Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    backoff: &mut ReconnectBackoff,
    #[cfg(feature = "telemetry")] telemetry_logger: Arc<Mutex<core_pipeline::telemetry::LatencyLogger>>,
) -> Option<VideoCapture> {
    loop {
        // Wait out the current backoff delay in ≤1s steps so shutdown and
        // feed switches are honored quickly, publishing the countdown once
        // per elapsed second (same shape as reconnect_network_feed).
        let delay = backoff.next_delay();
        let attempt = backoff.attempt();
        let mut remaining = delay;
        while !remaining.is_zero() {
            if shutdown.load(Ordering::Relaxed) {
                info!("Feed {}: driver reconnect aborted — shutdown requested", current_feed);
                return None;
            }
            if !feed_switch_rx.is_empty() {
                info!("Feed {}: driver reconnect aborted — command pending", current_feed);
                return None;
            }
            publish_network_status(
                proxy,
                Some(NetworkFeedStatus::Reconnecting {
                    attempt,
                    retry_in_secs: remaining.as_secs().max(1),
                }),
            );
            let step = remaining.min(Duration::from_secs(1));
            std::thread::sleep(step);
            remaining -= step;
        }

        match try_start_driver(
            None,
            app_config,
            current_feed,
            input_registry,
            driver_error,
            proxy,
            #[cfg(feature = "telemetry")] telemetry_logger.clone(),
        ) {
            Ok(new_capture) => {
                // A provider is up; the backoff resets once its first
                // frame arrives (the capture loop's Frame arm). Story 9.2
                // review D: no Streaming status here either — the status
                // stays Reconnecting until the first frame.
                info!("Feed {}: driver reconnect succeeded", current_feed);
                return Some(new_capture);
            }
            Err(action) => {
                warn!(
                    "Feed {}: driver reconnect attempt {} failed: {}",
                    current_feed, attempt, action.status().display()
                );
                publish_network_status(proxy, Some(action.status().clone()));
                if action.parks() {
                    // Terminal for now (the password was deleted mid-loop):
                    // retrying cannot fix it; re-selecting the feed tries
                    // again.
                    return None;
                }
                // Transient: loop into the next backoff step.
            }
        }
    }
}

/// (Re)start the capture for feed `idx` — the exact steps a feed switch
/// takes: create the capture for the feed, reset the reconnect state and
/// pacing, and switch the audio. `capture`, `current_feed` and the
/// pacing/reconnect state are updated in place on success. Returns the
/// error message when the new capture could not be created; the caller
/// decides what to keep (a plain switch keeps the old capture, a live
/// recreate goes idle).
/// Why a feed switch was rejected and what the window needs to know about
/// it: the feed the capture thread is still on (`active`), plus the switch's
/// sequence number and the applied source-list epoch, echoed back on the
/// `SwitchRejected` event so the window can ignore superseded rejections.
#[derive(Debug)]
pub(crate) struct SwitchRejection {
    pub(crate) reason: String,
    pub(crate) active: usize,
    pub(crate) seq: u64,
    pub(crate) epoch: u64,
}

pub(crate) fn switch_capture_for_feed(
    app_config: &device_manager::AppConfig,
    idx: usize,
    // Sequence number the window stamped on this switch, and the source-list
    // epoch the capture thread has applied; both are echoed back on a
    // rejection so the window can tell a stale one apart (review fix).
    switch_seq: u64,
    capture_epoch: u64,
    // Ticket 10: the running capture together with the outgoing device claim.
    // Both are replaced with the new feed's on success (or left untouched
    // when the switch fails).
    claimed: &mut ClaimedCapture,
    current_feed: &mut usize,
    network_feed: &mut Option<NetworkFeed>,
    input_registry: &InputRegistry,
    driver_error: &mut Option<DriverErrorHandle>,
    status_tx: &crossbeam::channel::Sender<SessionEvent>,
    proxy: &Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    app_overrides: &std::collections::HashMap<String, String>,
    reconnect_parked: &mut bool,
    reconnect_backoff: &mut ReconnectBackoff,
    frame_accumulator: &mut Duration,
    errors: &mut u64,
    // Story 9.2 review A: the capture thread's VNC session-liveness flag,
    // forwarded to create_capture_for_feed (which sets it for the feed the
    // switch installs). On a rejected switch the old capture — and the flag
    // — stay untouched.
    driver_session_live: &mut bool,
    #[cfg(feature = "audio")] audio_pipeline: &Arc<std::sync::Mutex<core_pipeline::audio::AudioPipeline>>,
    #[cfg(feature = "telemetry")] telemetry_logger: &Arc<Mutex<core_pipeline::telemetry::LatencyLogger>>,
) -> Result<(), SwitchRejection> {
    info!("Feed switch requested: {} → {}", *current_feed, idx);
    #[cfg(feature = "telemetry")]
    let telemetry_clone = telemetry_logger.clone();
    let mut park_reconnect = false;
    match create_capture_for_feed(app_config, idx, network_feed, input_registry, driver_error, status_tx, proxy, app_overrides, &mut park_reconnect, driver_session_live, #[cfg(feature = "telemetry")] telemetry_clone) {
        Ok(ClaimedCapture { capture: new_capture, claim: new_claim }) => {
            // Ticket 10: replace the capture FIRST, then the claim — the old
            // card's claim is released only once the old capture (and its
            // V4L2 fd) is gone.
            claimed.capture = new_capture;
            claimed.claim = new_claim;
            *current_feed = idx;
            // A setup failure that retrying cannot fix (unpaired host,
            // VNC source without a saved password) parks the
            // auto-reconnect right away.
            *reconnect_parked = use_mock_capture() || park_reconnect;
            reconnect_backoff.reset();
            // Reset pacing accumulator on feed switch — debt from old feed's
            // frame timing would corrupt pacing for the new feed's fps target.
            *frame_accumulator = Duration::ZERO;
            // Reset the error budget on feed switch — the old feed's
            // accumulated errors must not kill the thread after a switch.
            *errors = 0;
            info!("Capture reinitialized for feed {}", *current_feed);

            // Switch audio to match the new video feed
            #[cfg(feature = "audio")]
            if let Some(device) = app_config.devices.get(idx) {
                let device_name = device.name.as_str();
                if let Ok(mut audio) = audio_pipeline.lock() {
                    match device.kind() {
                        // GameStream, VNC and SPICE network feeds have no
                        // local audio path — play silence under the video.
                        SourceKind::GameStream(_) | SourceKind::Vnc(_) | SourceKind::Spice(_) => {
                            network_feed::activate_network_audio_placeholder(&mut audio, device_name);
                        }
                        SourceKind::Capture => {
                            if let Err(e) = audio.set_active_device(device_name) {
                                warn!("Failed to switch audio to '{}': {}", device_name, e);
                                // A card added while running has no audio stream
                                // registered until restart: play silence rather than
                                // leave the previous feed's audio under this video.
                                network_feed::activate_network_audio_placeholder(&mut audio, device_name);
                            } else {
                                debug!("Audio switched to '{}' (feed {})", device_name, idx);
                            }
                        }
                    }
                }
            }
            Ok(())
        }
        Err(e) => {
            // Ticket 10 review: the window already moved its state to the
            // requested feed (switch_feed ran before the capture thread saw
            // the command). Tell it which feed actually still runs — with
            // this switch's seq and the applied epoch so a late rejection
            // cannot revert a newer switch — so it can restore its state;
            // the error itself becomes the overlay line in the caller.
            publish_switch_rejected(proxy, *current_feed, switch_seq, capture_epoch);
            Err(SwitchRejection { reason: e, active: *current_feed, seq: switch_seq, epoch: capture_epoch })
        }
    }
}

/// Tell the window a feed switch was rejected and the capture thread is
/// still on `active` (device index, 0-based): the window restores its feed
/// state to that feed (ticket 10 review). Same poison-safe pattern as
/// [`publish_capture_problem`]: fire-and-forget, no I/O on either thread.
pub(crate) fn publish_switch_rejected(
    proxy: &Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    active: usize,
    seq: u64,
    epoch: u64,
) {
    let holder = match proxy.lock() {
        Ok(h) => h,
        Err(_) => {
            debug!("publish_switch_rejected: proxy lock poisoned — rejection dropped");
            return;
        }
    };
    if let Some(proxy) = holder.as_ref() {
        if let Err(e) = proxy.send_event(windowing::WindowCommand::SwitchRejected { active, seq, epoch }) {
            debug!("publish_switch_rejected: send_event failed: {}", e);
        }
    }
}

/// Sends frames to the window, always keeping the newest picture.
///
/// The frame channel is bounded (capacity 1 in production): when the
/// window is busy and has not drained the previous frame, the new frame
/// replaces the unread one instead of the new one being dropped — the
/// window must always be able to pick up the most recent picture.
///
/// The sender holds a clone of the receiver, so the channel can never
/// report `Disconnected` while the capture thread lives; the thread ends
/// through the shared shutdown flag instead (set as soon as the window
/// loop returns). There is a single producer, so taking the unread frame
/// out always leaves room for the new one and the swap ends.
pub(crate) struct LatestFrameSender {
    pub(crate) tx: crossbeam::channel::Sender<windowing::IncomingFrame>,
    pub(crate) rx: crossbeam::channel::Receiver<windowing::IncomingFrame>,
}

impl LatestFrameSender {
    pub(crate) fn new(
        tx: crossbeam::channel::Sender<windowing::IncomingFrame>,
        rx: crossbeam::channel::Receiver<windowing::IncomingFrame>,
    ) -> Self {
        Self { tx, rx }
    }

    /// Send `frame`, replacing an unread frame when the channel is full.
    ///
    /// Returns the number of frames dropped to make room. The held
    /// receiver clone rules out `Disconnected`; the degenerate branches
    /// below are unreachable in practice and only exist to keep the send
    /// total — no panics in the capture loop.
    pub(crate) fn send(&self, frame: windowing::IncomingFrame) -> u64 {
        let mut dropped = 0;
        let mut current = frame;
        loop {
            match self.tx.try_send(current) {
                Ok(()) => return dropped,
                Err(crossbeam::channel::TrySendError::Full(returned)) => {
                    current = returned;
                    // Take the unread frame out: the window is busy, and
                    // the newest picture must win.
                    match self.rx.try_recv() {
                        Ok(_unread) => dropped += 1,
                        // The window drained the channel between the Full
                        // and the take — the slot is free; retry the send.
                        Err(crossbeam::channel::TryRecvError::Empty) => continue,
                        // Unreachable: this sender holds a receiver clone.
                        Err(crossbeam::channel::TryRecvError::Disconnected) => {
                            debug!("LatestFrameSender: receiver gone — dropping frame");
                            return dropped + 1;
                        }
                    }
                }
                // Unreachable: this sender holds a receiver clone, so the
                // channel cannot disconnect while send() runs.
                Err(crossbeam::channel::TrySendError::Disconnected(_)) => {
                    debug!("LatestFrameSender: sender disconnected — dropping frame");
                    return dropped + 1;
                }
            }
        }
    }
}

/// Idle sleep to take after a `NoFrameYet` outcome, or `None` to keep
/// looping without sleeping.
///
/// Real V4L2 devices already block ~1s inside dqbuf before reporting no
/// frame; the short sleep only prevents a busy spin on sources that return
/// no frame immediately. Providers that wait for data themselves (network
/// sources, `waits_for_frames`) already pace their own reads — sleeping on
/// top would only add latency, so they get `None` (E09-REQ-02). A source
/// that reports no frame immediately — a capture card without signal —
/// keeps the 100 ms sleep as before (INV-4).
pub(crate) fn idle_sleep_after_no_frame(waits_for_frames: bool) -> Option<Duration> {
    if waits_for_frames {
        None
    } else {
        Some(Duration::from_millis(100))
    }
}

/// Wait until the window can receive messages, or the app is ending.
///
/// A source can fail at once, for example because its password is missing.
/// Told before the window listens, that message is lost and the window stays
/// black. The limit only keeps a window that never comes from blocking the
/// capture thread.
pub(crate) fn wait_for_window<T>(proxy_holder: &Mutex<Option<T>>, shutdown: &AtomicBool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while proxy_holder.lock().unwrap_or_else(|e| e.into_inner()).is_none()
        && !shutdown.load(Ordering::Relaxed)
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Spawn the capture thread that pulls frames, converts YUV→RGB, and sends
/// them through the crossbeam channel to the main thread.
///
/// # Arguments
///
/// * `frame_sender` — The latest-frame sender for the crossbeam channel.
///   Holds a clone of the receiver: a full channel swaps the unread frame
///   for the new one, and `Disconnected` can never end the capture thread —
///   it ends through the `shutdown` flag instead.
/// * `app_config` — Application configuration containing devices and pipeline settings.
/// * `shutdown` — Shared `AtomicBool` flag. When set to `true`, the thread
///   exits the capture loop on its next iteration.
///
/// # Returns
///
/// A `JoinHandle` for the capture thread. The caller owns the handle and
/// should join it during shutdown.
pub(crate) fn spawn_capture_thread(
    frame_sender: LatestFrameSender,
    app_config: device_manager::AppConfig,
    initial_feed: usize,
    shutdown: Arc<AtomicBool>,
    drop_counter: Arc<AtomicU64>,
    redraw_proxy_holder: Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    feed_switch_rx: crossbeam::channel::Receiver<windowing::live_apply::CaptureCommand>,
    app_switch_rx: crossbeam::channel::Receiver<String>,
    status_tx: crossbeam::channel::Sender<SessionEvent>,
    // Session events from the network-feed pump — drained and logged each
    // loop iteration (story 5.1). Reconnect is driven by EndOfStream.
    status_rx: crossbeam::channel::Receiver<SessionEvent>,
    // VNC input registry (story 9.3): shared with the window's KvmManager;
    // every VNC start claims the source's slot and hands it to the driver.
    input_registry: Arc<InputRegistry>,
    #[cfg(feature = "audio")] audio_pipeline: Arc<std::sync::Mutex<core_pipeline::audio::AudioPipeline>>,
    #[cfg(feature = "telemetry")] telemetry_logger: Arc<Mutex<core_pipeline::telemetry::LatencyLogger>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        // The tests run this thread without a window.
        #[cfg(not(test))]
        wait_for_window(&redraw_proxy_holder, &shutdown);
        // The runtime source list can be replaced live (Stage B2): keep the
        // config mutable so an ApplySources command updates it in place.
        let mut app_config = app_config;
        // Create the capture source using the full app config
        let mut current_feed = if initial_feed < app_config.devices.len() { initial_feed } else { 0 };
        // Source-list epoch the newest applied ApplySources carried (0 before
        // the first apply); echoed back on SwitchRejected so the window can
        // tell a rejection that predates a newer apply apart (review fix).
        let mut current_epoch: u64 = 0;
        // True while the thread has no capture and must not try to start
        // one immediately: set when startup fails or a live apply goes
        // idle; the idle loop below then waits for a command that brings
        // sources back.
        let mut need_start = false;
        // Live GameStream session slot (story 3): switching to a network
        // feed starts one here; switching away drops it (Session::stop,
        // never /cancel — R3-d). Owned by this thread so provider setup and
        // session lifecycle never touch the winit event-loop thread.
        let mut network_feed: Option<NetworkFeed> = None;
        // VNC error-handle slot (story 9.2): try_start_vnc stores the
        // handle of the provider it starts; when a VNC session ends the
        // handle outlives the boxed provider, so the loop can still read
        // why it died (plan Change Log C1). Owned by this thread.
        let mut driver_error: Option<DriverErrorHandle> = None;
        // Story 9.2 review A: whether the CURRENT capture holds a live VNC
        // session. A VNC provider lives inside the capture, so the
        // `network_feed` slot stays None while it runs — this flag is the
        // VNC gates' liveness signal (the reconnect gate, the switch gate's
        // dead-session test and the Retarget un-park all read it through
        // driver_feed::session_is_live). Set true on every try_start_vnc
        // success, false on VNC end of stream, failed start, Recreate/Idle
        // and switching away; cleared with driver_error on the same paths.
        let mut driver_session_live = false;
        // Story 10 task 2b-3: the SPICE session timeline (S8, S11, S13) —
        // one per capture thread, fed by the Frame, NoFrameYet and
        // EndOfStream arms. Declared before 'run so it lives across the
        // loop's restarts: a reselect resets it, a session end clears
        // everything but the quick-loss count.
        let mut spice_session = SpiceSession::default();
        // Incus feeds end by their own rule (O5).
        let mut incus_sessions = ShortSessions::default();
        // The waiting status last published for this session's Incus console.
        let mut incus_waiting: Option<NetworkFeedStatus>;
        // A password was saved while the driver session runs; see
        // driver_feed::after_password_saved. Cleared with that session.
        let mut password_saved_while_live = false;
        // Story 9.2 review D: whether the CURRENT VNC session already
        // published its Streaming status. The status stays Connecting /
        // Reconnecting until the first frame arrives; the Frame arm then
        // publishes Streaming exactly once per session (and the backoff
        // reset runs on every frame, as before). Reset false whenever a
        // session (re)starts or dies, so the next session publishes again.
        // (Uninitialized on purpose: every path that can reach the Frame
        // arm installs a capture first — startup Ok / switch success — and
        // both reset the flag there.)
        let mut driver_streaming_published: bool;
        // Story 5.2: user app-menu picks, keyed by device name. Sticky per
        // feed until the user picks another; in memory only — never written
        // to config (R6-07).
        let mut app_overrides: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        // Stream audio for that session (story 4.1), started once moonlight
        // reports the Opus config and torn down when the session goes away.
        #[cfg(feature = "audio")]
        let mut network_audio: Option<network_feed::NetworkAudio> = None;

        'run: loop {
            // ---- Idle state ----
            // Nothing to capture: wait for a command that brings a non-empty
            // source list back instead of opening a missing device; the
            // window shows the "No sources" hint and the settings panel.
            // `need_start = false` below is defensively redundant (both paths
            // that set it `continue 'run` into this idle state, and every
            // `continue 'run` out of the frame loop sets it first), but the
            // assignment documents the invariant that startup always runs with
            // need_start cleared.
            #[allow(unused_assignments)]
            if app_config.devices.is_empty() || need_start {
                if app_config.devices.is_empty() {
                    info!("No sources configured — capture thread idle");
                }
                while !shutdown.load(Ordering::Relaxed) {
                    // Keep the channels drained so senders never see them full.
                    while app_switch_rx.try_recv().is_ok() {}
                    while status_rx.try_recv().is_ok() {}
                    // Drain the whole command batch at once: an apply
                    // replaces the list, then any switch sent after it (and
                    // within range) picks the active feed. Leaving the idle
                    // loop requires a command that chose an index.
                    let cmds: Vec<windowing::live_apply::CaptureCommand> = feed_switch_rx.try_iter().collect();
                    if !cmds.is_empty() {
                        // Story 9.2 review P: a password-save retry signal
                        // while idle has no feed to restart (the window
                        // only signals a feed it is showing) — dropped.
                        let (switches, apply, _retries) = windowing::live_apply::latest_apply(cmds);
                        let mut chosen: Option<usize> = None;
                        if let Some((epoch, devices, active)) = apply {
                            current_epoch = epoch;
                            app_config.devices = devices;
                            app_overrides.retain(|name, _| app_config.devices.iter().any(|d| &d.name == name));
                            if !app_config.devices.is_empty() {
                                chosen = Some(active.filter(|a| *a < app_config.devices.len()).unwrap_or(0));
                            }
                        }
                        // The last in-range switch wins, matching the main
                        // loop where surviving switches run in order and the
                        // final index is the last valid one.
                        if let Some((i, _seq)) =
                            switches.into_iter().filter(|(i, _)| *i < app_config.devices.len()).last()
                        {
                            chosen = Some(i);
                        }
                        if let Some(i) = chosen {
                            current_feed = i;
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                if shutdown.load(Ordering::Relaxed) {
                    info!("Capture thread: shutdown requested while idle, exiting");
                    return;
                }
                // Leaving the idle loop with a non-empty list and a chosen
                // index: the startup path below opens the capture.
                need_start = false;
            }
            // Exponential backoff for automatic network-feed reconnects
            // (story 5.1): 1s, 2s, 4s, 8s, 16s, then capped at 30s; reset
            // after a successful connection.
            let mut reconnect_backoff = ReconnectBackoff::default();
            #[cfg(feature = "telemetry")]
            let telemetry_clone = telemetry_logger.clone();
            let mut park_reconnect = false;
            // Ticket 10: the device claim lives next to the capture in a
            // ClaimedCapture and is dropped with it — the capture (and its
            // V4L2 fd) closes first, then the claim — on a feed switch, on
            // Recreate (`continue 'run` drops both at the end of the
            // iteration, before the reopen) and on idle/shutdown.
            let mut claimed = match create_capture_for_feed(&app_config, current_feed, &mut network_feed, &input_registry, &mut driver_error, &status_tx, &redraw_proxy_holder, &app_overrides, &mut park_reconnect, &mut driver_session_live, #[cfg(feature = "telemetry")] telemetry_clone) {
                Ok(pair) => {
                    // Story 9.2 review D: a fresh session has not published
                    // Streaming yet — the first frame will.
                    driver_streaming_published = false;
                    incus_waiting = None;
                    pair
                }
                Err(e) => {
                    error!("Failed to create capture: {}", e);
                    // Ticket 10: report why (Busy / "Can't open …" / a config
                    // problem). The line stays while idle until a feed starts
                    // — the next attempt clears it.
                    publish_capture_problem(&redraw_proxy_holder, Some(e));
                    // Do not kill the thread: go idle and wait for a command
                    // that can restart the capture with a (re)saved source list.
                    network_feed = None;
                    // Story 9.2 review A: no capture was installed — no live
                    // VNC session either.
                    driver_session_live = false;
                    publish_network_status(&redraw_proxy_holder, None);
                    publish_app_list(&redraw_proxy_holder, false, Vec::new(), None);
                    #[cfg(feature = "audio")]
                    {
                        network_feed::sync_network_audio(None, &mut network_audio, &audio_pipeline);
                        if let Ok(mut audio) = audio_pipeline.lock() {
                            network_feed::activate_network_audio_placeholder(&mut audio, "(no source)");
                        }
                    }
                    need_start = true;
                    continue 'run;
                }
            };
            // Set when automatic reconnect gave up (unpaired host, or interrupted
            // by a feed switch/shutdown). Cleared by any user-driven (re)start of
            // the feed, so re-selecting it or picking an app tries again.
            // Mock capture never opens a session, so it must not auto-reconnect.
            // An unpaired host at startup parks immediately too: retrying cannot
            // fix a missing pairing (story 5.1); same for a VNC source whose
            // password was never saved (story 9.2).
            let mut reconnect_parked = use_mock_capture() || park_reconnect;

            // Share the telemetry logger with this capture for cross-thread correlation (FR14)
            #[cfg(feature = "telemetry")]
            claimed.capture.set_logger(telemetry_logger.clone());

            info!("Capture thread initialized for feed {}", current_feed);

            // Start audio for the initial feed
            #[cfg(feature = "audio")]
            if let Some(device) = app_config.devices.get(current_feed) {
                let device_name = device.name.as_str();
                if let Ok(mut audio) = audio_pipeline.lock() {
                    match device.kind() {
                        // GameStream, VNC and SPICE network feeds have no
                        // local audio path — play silence under the video.
                        SourceKind::GameStream(_) | SourceKind::Vnc(_) | SourceKind::Spice(_) => {
                            network_feed::activate_network_audio_placeholder(&mut audio, device_name);
                        }
                        SourceKind::Capture => {
                            if let Err(e) = audio.set_active_device(device_name) {
                                warn!("Failed to start audio for initial feed '{}': {}", device_name, e);
                                // A card added while running has no audio stream
                                // registered until restart: play silence rather than
                                // leave the previous feed's audio under this video.
                                network_feed::activate_network_audio_placeholder(&mut audio, device_name);
                            } else {
                                info!("Audio started for initial feed '{}' ({})", device_name, current_feed);
                            }
                        }
                    }
                }
            }

            let frame_interval = Duration::from_secs_f64(1.0 / app_config.pipeline.fps as f64);
            // Adaptive pacing accumulator: tracks total frame time across iterations.
            // sleep_time = target_interval - accumulated_frame_time, which corrects systematic
            // drift over time — unlike naive `frame_interval - elapsed` that resets every iteration.
            // Capped at 2× frame_interval to prevent unbounded growth from sustained slow frames.
            let mut frame_accumulator = Duration::ZERO;
            let max_accumulator = Duration::from_millis(2 * (frame_interval.as_millis() as u64));
            let mut capture_count: u64 = 0; // Increments on every successful capture+conversion
            let mut send_count: u64 = 0;   // Increments only on successful channel sends
            // No drop tracking needed here — frames are swapped, never blocked
            // on: a full channel means the newest frame replaces the unread one
            // (see `LatestFrameSender`), and every swap is counted in `drop_counter`.
            let mut errors: u64 = 0;
            // Ticket 10: a rejected switch shows its capture-problem line
            // briefly (~3 s) while the old feed keeps playing; startup
            // problems persist until the next attempt clears them.
            let mut problem_clear_at: Option<std::time::Instant> = None;
            info!("Capture thread started (target FPS: {})", app_config.pipeline.fps);

            loop {
                // Ticket 10: expire the brief capture-problem line.
                if let Some(until) = problem_clear_at {
                    if std::time::Instant::now() >= until {
                        problem_clear_at = None;
                        publish_capture_problem(&redraw_proxy_holder, None);
                    }
                }
                #[cfg(feature = "audio")]
                network_feed::sync_network_audio(network_feed.as_ref(), &mut network_audio, &audio_pipeline);
                // Drain GameStream session events forwarded by the feed pump
                // (story 5.1). Log-only — automatic reconnect is driven by
                // EndOfStream, not by individual events.
                while let Ok(event) = status_rx.try_recv() {
                    match event {
                        SessionEvent::ConnectionTerminated { code } => {
                            warn!("GameStream session terminated (code {})", code);
                        }
                        SessionEvent::StageFailed { stage, code } => {
                            warn!("GameStream stage {} failed (code {})", stage, code);
                        }
                        SessionEvent::ConnectionStarted => {
                            debug!("GameStream connection started");
                        }
                        _ => {}
                    }
                }

                // Handle pending capture commands (non-blocking — check between
                // frames): take the whole batch at once. latest_apply keeps only
                // the newest ApplySources and the Switches sent after it; the
                // apply is handled FIRST, then each surviving switch index runs
                // the existing switch logic against the (possibly new) list.
                let cmds: Vec<windowing::live_apply::CaptureCommand> = feed_switch_rx.try_iter().collect();
                if !cmds.is_empty() {
                    let (mut switches, mut apply, retries) = windowing::live_apply::latest_apply(cmds);
                    if let Some((epoch, devices, _active)) = &apply {
                        // A switch sent after the apply targets the NEW list.
                        // The Recreate arm below `continue 'run`s (skipping the
                        // switch loop), so fold the last in-range switch into
                        // the apply's active feed here — otherwise a recreate
                        // drops it.
                        if let Some((last, _seq)) =
                            switches.iter().copied().filter(|(i, _)| *i < devices.len()).last()
                        {
                            apply = Some((*epoch, devices.clone(), Some(last)));
                        }
                        // Out-of-range switches target nothing in the new list.
                        switches.clear();
                    }
                    if let Some((epoch, devices, active)) = apply {
                        let step = windowing::live_apply::plan_capture_apply(
                            &app_config.devices,
                            Some(current_feed),
                            &devices,
                            active,
                        );
                        app_config.devices = devices;
                        // The window's epoch moved: rejections stamped with an
                        // older epoch are stale from now on.
                        current_epoch = epoch;
                        // App-menu picks are keyed by device name: drop the ones
                        // whose source is no longer configured.
                        app_overrides.retain(|name, _| app_config.devices.iter().any(|d| &d.name == name));
                        info!(
                            "ApplySources epoch {}: {} device(s), active {:?} → {:?}",
                            epoch,
                            app_config.devices.len(),
                            active,
                            step
                        );
                        match step {
                            windowing::live_apply::CaptureApply::Retarget(i) => {
                                // The running pipeline is still the right one —
                                // only its index moved. Touch nothing else.
                                current_feed = i;
                                // GameStream only: an unpaired host may be
                                // paired by now. A driver feed is parked on
                                // purpose (login, certificate, another
                                // viewer), and an unrelated change must not
                                // start it; an interrupted retry is not
                                // parked and goes on by itself.
                                if !driver_feed::is_driver_feed(app_config.devices.get(i))
                                    && network_feed.is_none()
                                {
                                    reconnect_parked = use_mock_capture();
                                }
                            }
                            windowing::live_apply::CaptureApply::Recreate(i) => {
                                // Reopen the capture from the top of 'run: the
                                // old capture still holds the same V4L2 device
                                // (editing the active card's resolution/fps/format
                                // reopens the same path) and must be dropped
                                // first, so switch_capture_for_feed would EBUSY.
                                // The startup path opens a fresh capture with new
                                // backoff/pacing/error locals and restarts audio.
                                current_feed = i;
                                network_feed = None;
                                driver_error = None;
                                // Story 9.2 review A: the old capture (and any
                                // VNC session in it) goes away with this apply.
                                driver_session_live = false;
                                // Story 10 (S14): the source was edited or
                                // re-picked — the SPICE timeline starts fresh.
                                spice_session.reselected();
                                incus_sessions.reselected();
                                password_saved_while_live = false;
                                // Tear down the old session's stream audio now,
                                // before the startup path registers the new
                                // feed's placeholder under the same name.
                                #[cfg(feature = "audio")]
                                network_feed::sync_network_audio(None, &mut network_audio, &audio_pipeline);
                                need_start = false;
                                continue 'run;
                            }
                            windowing::live_apply::CaptureApply::Idle => {
                                // Empty list: drop the running capture and its
                                // session; the idle state takes over.
                                network_feed = None;
                                driver_error = None;
                                // Story 9.2 review A: no capture, no VNC session.
                                driver_session_live = false;
                                // Story 10 (S14): the sources went away — the
                                // SPICE timeline starts fresh with the next one.
                                spice_session.reselected();
                                incus_sessions.reselected();
                                password_saved_while_live = false;
                                publish_network_status(&redraw_proxy_holder, None);
                                publish_app_list(&redraw_proxy_holder, false, Vec::new(), None);
                                #[cfg(feature = "audio")]
                                {
                                    network_feed::sync_network_audio(None, &mut network_audio, &audio_pipeline);
                                    if let Ok(mut audio) = audio_pipeline.lock() {
                                        network_feed::activate_network_audio_placeholder(&mut audio, "(no source)");
                                    }
                                }
                                need_start = true;
                                continue 'run;
                            }
                        }
                    }
                    // Switches that survived latest_apply (sent after the kept
                    // ApplySources) run against the new list. Only the switch
                    // actually attempted reports its seq on a rejection.
                    for (new_feed, seq) in switches {
                        // Re-selecting the current feed is a no-op, except for
                        // a network feed whose session has died (GameStream
                        // or VNC): that reconnects — and un-parks a feed a
                        // refused login or a missing password parked.
                        let feed_is_network = match app_config.devices.get(new_feed) {
                            Some(d) => match d.kind() {
                                SourceKind::Capture => false,
                                SourceKind::GameStream(_) | SourceKind::Vnc(_) | SourceKind::Spice(_) => true,
                            },
                            None => false,
                        };
                        // Story 9.2 review A: the dead-session test reads the
                        // feed's own liveness — the session slot for
                        // GameStream, the thread's flag for VNC. The old
                        // `network_feed.is_none()` test was always true for
                        // VNC, so re-selecting a LIVE feed tore its provider
                        // down and restarted it every time.
                        let feed_is_driver =
                            driver_feed::is_driver_feed(app_config.devices.get(new_feed));
                        let reconnect = new_feed == current_feed
                            && feed_is_network
                            && driver_feed::reselect_restarts(
                                feed_is_driver,
                                network_feed.is_some(),
                                driver_session_live,
                            );
                        if (new_feed != current_feed || reconnect) && new_feed < app_config.devices.len() {
                            if let Err(rej) = switch_capture_for_feed(
                                &app_config,
                                new_feed,
                                seq,
                                current_epoch,
                                &mut claimed,
                                &mut current_feed,
                                &mut network_feed,
                                &input_registry,
                                &mut driver_error,
                                &status_tx,
                                &redraw_proxy_holder,
                                &app_overrides,
                                &mut reconnect_parked,
                                &mut reconnect_backoff,
                                &mut frame_accumulator,
                                &mut errors,
                                &mut driver_session_live,
                                #[cfg(feature = "audio")]
                                &audio_pipeline,
                                #[cfg(feature = "telemetry")]
                                &telemetry_logger,
                            ) {
                                error!(
                                    "Failed to switch to feed {}: {} — capture still on feed {} (rejection seq {}, epoch {})",
                                    new_feed, rej.reason, rej.active, rej.seq, rej.epoch
                                );
                                // Ticket 10: the rejected switch keeps the old
                                // feed playing; show the reason (Busy /
                                // "Can't open …") briefly instead of letting
                                // it persist over the running feed.
                                publish_capture_problem(&redraw_proxy_holder, Some(rej.reason));
                                problem_clear_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
                            } else {
                                // Story 9.2 review D: the new session has not
                                // published Streaming yet — the first frame
                                // will. A rejected switch keeps the old
                                // capture (and its flag) untouched.
                                driver_streaming_published = false;
                                incus_waiting = None;
                                // Story 10 (S14): the user chose this source
                                // again — the SPICE timeline starts fresh.
                                spice_session.reselected();
                                incus_sessions.reselected();
                                password_saved_while_live = false;
                            }
                        }
                    }
                    // Story 9.2 review P: a VNC password was just saved for
                    // the source a feed shows — the window matched the saved
                    // source against the feed it is showing. A password save
                    // changes nothing in the runtime source list (the id is
                    // not pipeline-relevant), so no apply ever reached the
                    // capture thread; a feed parked on the missing password
                    // would stay parked until the app restarts. Un-park the
                    // current feed when its source owns the saved id and let
                    // the auto-reconnect gate below restart it through the
                    // usual reconnect path.
                    for (id, name) in retries {
                        let Some(device) = app_config.devices.get(current_feed) else {
                            continue;
                        };
                        let feed_is_driver = driver_feed::is_driver_source(device.kind());
                        if !driver_feed::password_saved_restarts(
                            feed_is_driver,
                            (device.id.as_deref(), &device.name),
                            (&id, &name),
                        ) {
                            continue;
                        }
                        // The id was only just assigned by this very save (the
                        // first password save assigns it) and the runtime list
                        // has not seen it: attach it — the password is stored
                        // under it and the driver start looks it up by the id.
                        if let Some(device) = app_config.devices.get_mut(current_feed) {
                            device.id = Some(id);
                        }
                        // Un-park and let the auto-reconnect gate below
                        // restart the feed through the usual reconnect path
                        // — the reset backoff makes the retry immediate. A
                        // live session is NOT interrupted (the new password
                        // takes effect on its next start); the gate only
                        // restarts dead or parked feeds.
                        //
                        // A live session keeps its error handle and its
                        // timeline. It may be failing its login right now,
                        // with the old password: the flag turns that park
                        // into a retry.
                        let live = driver_feed::session_is_live(
                            feed_is_driver,
                            network_feed.is_some(),
                            driver_session_live,
                        );
                        reconnect_parked = false;
                        reconnect_backoff.reset();
                        password_saved_while_live = live;
                        if !live {
                            driver_error = None;
                            spice_session.reselected();
                            incus_sessions.reselected();
                            info!(
                                "Password saved for feed {} — un-parking and retrying",
                                current_feed
                            );
                        }
                    }
                }

                // Story 5.2: drain app-switch requests from the overlay app menu.
                // The /cancel + /launch + session restart happen HERE, off the
                // winit event-loop thread. The picked app is sticky per feed
                // (in memory only) until the user picks another.
                while let Ok(app_title) = app_switch_rx.try_recv() {
                    let device_name = match app_config.devices.get(current_feed) {
                        Some(d) => d.name.clone(),
                        None => continue,
                    };
                    // R6-06: only GameStream feeds may switch apps.
                    let feed_is_network = match app_config.devices.get(current_feed) {
                        Some(d) => match d.kind() {
                            SourceKind::Capture => false,
                            SourceKind::GameStream(_) => true,
                            // VNC feeds have no app list to switch in.
                            SourceKind::Vnc(_) => false,
                            // SPICE feeds have no app list to switch in.
                            SourceKind::Spice(_) => false,
                        },
                        None => false,
                    };
                    if !feed_is_network {
                        debug!(
                            "App menu: ignoring pick '{}' — feed {} is not a GameStream feed",
                            app_title, current_feed
                        );
                        continue;
                    }
                    info!("Feed {} app switch requested: '{}'", current_feed, app_title);
                    reconnect_parked = use_mock_capture();
                    reconnect_backoff.reset();
                    app_overrides.insert(device_name.clone(), app_title.clone());
                    publish_network_status(&redraw_proxy_holder, Some(NetworkFeedStatus::Connecting));
                    // /cancel the running app (best effort — the host may already
                    // have stopped it). LiStopConnection in try_start_gamestream
                    // stops the session; it never replaces /cancel during a switch.
                    if let Some(feed) = network_feed.as_ref() {
                        if let Err(e) = feed.cancel_current() {
                            warn!(
                                "Feed '{}': /cancel failed ({e}); continuing with the launch",
                                device_name
                            );
                        }
                    }
                    // Restart the session with the new app through the existing
                    // feed lifecycle: try_start_gamestream stops the old session
                    // and runs resume-or-launch (the override is now recorded).
                    #[cfg(feature = "telemetry")]
                    let telemetry_clone = telemetry_logger.clone();
                    match try_start_gamestream(
                        &app_config,
                        current_feed,
                        &mut network_feed,
                        &status_tx,
                        &app_overrides,
                        &redraw_proxy_holder,
                        #[cfg(feature = "telemetry")] telemetry_clone,
                    ) {
                        Ok(new_capture) => {
                            claimed.capture = new_capture;
                            frame_accumulator = Duration::ZERO;
                            errors = 0;
                            publish_network_status(&redraw_proxy_holder, Some(NetworkFeedStatus::Streaming));
                            info!("Feed {} switched to app '{}'", current_feed, app_title);
                        }
                        Err(e) => {
                            error!("Feed {}: app switch to '{}' failed: {}", current_feed, app_title, e);
                            // Keep the thread alive with an idle capture rather
                            // than killing video.
                            if let Some(gs) = app_config.devices.get(current_feed).and_then(|d| d.gamestream.as_ref()) {
                                claimed.capture = idle_capture(gs.fps, #[cfg(feature = "telemetry")] telemetry_logger.clone());
                            }
                            frame_accumulator = Duration::ZERO;
                            // Keep the app list published (unlike a failed feed
                            // setup): the host and its apps are known, and the
                            // user must be able to pick another app while the
                            // retry below runs — it yields to a pending pick.
                            publish_network_status(&redraw_proxy_holder, Some(e.status()));
                            // A failed switch is usually transient: Sunshine
                            // stops answering HTTP while it runs the old app's
                            // undo command (e.g. closing Big Picture). The
                            // auto-reconnect below retries it with backoff — the
                            // pick is recorded, so each attempt cancels and
                            // launches it.
                        }
                    }
                }

                // Story 5.1: a GameStream feed with no live session (setup
                // failed at startup or on a switch, or an app switch failed)
                // reconnects with backoff instead of staying black. Pending feed
                // switches go first — reconnect_network_feed bails out on them.
                let feed_is_network = match app_config.devices.get(current_feed) {
                    Some(d) => match d.kind() {
                        SourceKind::Capture => false,
                        SourceKind::GameStream(_) | SourceKind::Vnc(_) | SourceKind::Spice(_) => true,
                    },
                    None => false,
                };
                let feed_is_driver =
                    driver_feed::is_driver_feed(app_config.devices.get(current_feed));
                // Story 9.2 review A: the gate reads the feed's own liveness —
                // the session slot for GameStream, the thread's flag for VNC.
                // `network_feed.is_none()` alone was always true for VNC: the
                // gate tore the live provider down and reconnected on every
                // loop pass, so a VNC picture never showed.
                if feed_switch_rx.is_empty()
                    && !shutdown.load(Ordering::Relaxed)
                    && feed_is_network
                    && driver_feed::should_auto_reconnect(
                        feed_is_driver,
                        network_feed.is_some(),
                        driver_session_live,
                        reconnect_parked,
                    )
                {
                    // GameStream and VNC reconnect through their own
                    // helpers (story 9.2): the same backoff, the same
                    // Reconnecting countdown, different start paths.
                    let result = if feed_is_driver {
                        reconnect_driver_feed(
                            &app_config,
                            current_feed,
                            &input_registry,
                            &mut driver_error,
                            &shutdown,
                            &feed_switch_rx,
                            &redraw_proxy_holder,
                            &mut reconnect_backoff,
                            #[cfg(feature = "telemetry")] telemetry_logger.clone(),
                        )
                    } else {
                        reconnect_network_feed(
                            &app_config,
                            current_feed,
                            &mut network_feed,
                            &status_tx,
                            &mut app_overrides,
                            &shutdown,
                            &feed_switch_rx,
                            &app_switch_rx,
                            &redraw_proxy_holder,
                            &mut reconnect_backoff,
                            #[cfg(feature = "telemetry")] telemetry_logger.clone(),
                        )
                    };
                    match result {
                        Some(new_capture) => {
                            claimed.capture = new_capture;
                            frame_accumulator = Duration::ZERO;
                            errors = 0;
                            // Story 9.2 review A: a successful VNC reconnect
                            // installs a live session again. Story 9.2 review
                            // D: the new session publishes Streaming on its
                            // first frame.
                            if feed_is_driver {
                                driver_session_live = true;
                                driver_streaming_published = false;
                                incus_waiting = None;
                            }
                            info!("Capture reinitialized for feed {} after reconnect", current_feed);
                        }
                        // A waiting command only interrupts the retries: when
                        // it is a switch that then fails, they must go on.
                        None => reconnect_parked = feed_switch_rx.is_empty(),
                    }
                }

                // Check shutdown flag each iteration — exit within ~1/fps of signal
                if shutdown.load(Ordering::Relaxed) {
                    info!("Capture thread: shutdown requested, exiting");
                    break;
                }

                let frame_start = std::time::Instant::now();

                // Phase A: Capture + split planes
                let t_phase_a = std::time::Instant::now();
                match core_pipeline::capture_and_split_planes(&mut claimed.capture) {
                    Ok(CaptureOutcome::Frame(width, height, y_plane, uv_plane)) => {
                        capture_count += 1;
                        // A successful frame clears the consecutive-error budget.
                        // Without this, `errors` accumulated over the whole thread
                        // lifetime and the >10 check below killed the thread after
                        // 11 cumulative (not consecutive) errors.
                        errors = 0;

                        // Story 9.2: a frame from the driver feed proves the
                        // session actually works. VNC resets the reconnect
                        // backoff at every frame; SPICE (story 10, S8) resets
                        // it once the session SETTLES — 10 s of live session —
                        // not at the first picture. (The reconnect helpers do
                        // NOT reset on provider creation: a provider that
                        // dies before its first frame must keep the
                        // backoff growing.) Story 9.2 review D: the first
                        // frame also publishes Streaming (once per session)
                        // — the status stays Connecting / Reconnecting until
                        // a real frame proves the session works.
                        let feed_device = app_config.devices.get(current_feed);
                        if driver_feed::is_driver_feed(feed_device) {
                            if driver_feed::is_spice_feed(feed_device) {
                                if spice_session.frame(std::time::Instant::now()) == SessionNews::Settled {
                                    reconnect_backoff.reset();
                                }
                            } else {
                                reconnect_backoff.reset();
                            }
                            if driver_feed::take_first_frame_publish(&mut driver_streaming_published) {
                                publish_network_status(
                                    &redraw_proxy_holder,
                                    Some(NetworkFeedStatus::Streaming),
                                );
                            }
                        }

                        let phase_a_elapsed = t_phase_a.elapsed();

                        // Capture plane sizes before moving into the channel send.
                        let y_len = y_plane.len();
                        let uv_len = uv_plane.len();

                        // Phase B: Channel send (non-blocking — latest-frame policy)
                        let t_phase_b = std::time::Instant::now();

                        // Send through the bounded channel (capacity 1). The
                        // sender holds a clone of the receiver: when the
                        // channel is full it swaps the unread frame for this
                        // one, so the window always ends up with the newest
                        // picture and the capture loop never blocks. This
                        // keeps the loop running continuously, preventing
                        // V4L2 kernel ring-buffer buildup and guaranteeing
                        // zero latency lag.
                        let dropped = frame_sender.send(windowing::IncomingFrame {
                            width,
                            height,
                            y_plane,
                            uv_plane,
                        });
                        if dropped > 0 {
                            drop_counter.fetch_add(dropped, std::sync::atomic::Ordering::Relaxed);
                            let total_dropped = drop_counter.load(std::sync::atomic::Ordering::Relaxed);
                            if total_dropped % 60 == 1 {
                                debug!(
                                    "CaptureDrop: frame #{} swapped out (channel full, total dropped={})",
                                    capture_count, total_dropped
                                );
                            }
                        }

                        send_count += 1;

                        let phase_b_elapsed = t_phase_b.elapsed();

                        // Wake the event loop to process this frame
                        // immediately — also after a swap: the window may
                        // have drained the channel between the take and the
                        // re-send, so its earlier wake could have found it
                        // empty.
                        if let Some(proxy) = redraw_proxy_holder.lock().unwrap().as_ref() {
                            let _ = proxy.send_event(windowing::WindowCommand::RedrawRequested);
                        }

                        let total_frame_time = phase_a_elapsed + phase_b_elapsed;

                        // Periodic detailed timing log (every 60 frames)
                        if capture_count % 60 == 0 {
                            debug!(
                                "CaptureFrame: #{} {:.2}ms (capture={:.2}ms send={:.2}ms) {}x{} Y={}B UV={}B",
                                capture_count,
                                total_frame_time.as_secs_f64() * 1000.0,
                                phase_a_elapsed.as_secs_f64() * 1000.0,
                                phase_b_elapsed.as_secs_f64() * 1000.0,
                                width, height,
                                y_len, uv_len
                            );
                        }

                        if send_count % 60 == 0 {
                            debug!("Capture: {} frames sent (latest-frame non-blocking mode)", send_count);
                        }
                    }
                    Ok(CaptureOutcome::NoFrameYet) => {
                        // No frame available right now — e.g. the capture card has
                        // no HDMI signal (target PC asleep/rebooting), which is a
                        // normal state for a KVM tool. This is NOT an error: do not
                        // count it toward `errors`. The loop top re-checks the
                        // shutdown flag and feed-switch requests each iteration, so
                        // switching away from a dead feed and quitting still work.
                        debug!(
                            "Capture thread: no frame available (no signal?), retrying ({} captures, {} sent)",
                            capture_count, send_count
                        );
                        // An Incus source says what it waits for (O2, O4).
                        if driver_session_live && !driver_streaming_published {
                            let waiting = driver_error.as_ref().and_then(|h| h.waiting_status());
                            if waiting != incus_waiting {
                                // The server answers: earlier failures count no more.
                                if waiting.as_ref().is_some_and(|w| *w != NetworkFeedStatus::Connecting) {
                                    reconnect_backoff.reset();
                                }
                                publish_network_status(
                                    &redraw_proxy_holder,
                                    Some(waiting.clone().unwrap_or(NetworkFeedStatus::Connecting)),
                                );
                                incus_waiting = waiting;
                            }
                        }
                        // Story 10 (S13, S8): a SPICE feed with no frame yet —
                        // feed the session timeline while the session runs;
                        // the error handle says whether the display channel
                        // opened. Settled resets the backoff; NoPicture is
                        // published once and the session is kept — the first
                        // frame afterwards publishes Streaming as before.
                        if driver_session_live
                            && driver_feed::is_spice_feed(app_config.devices.get(current_feed))
                        {
                            let connected =
                                driver_error.as_ref().is_some_and(|h| h.is_connected());
                            match spice_session.idle(std::time::Instant::now(), connected) {
                                SessionNews::Settled => reconnect_backoff.reset(),
                                SessionNews::NoPicture => {
                                    // 10 s of live session, as Settled (S8).
                                    reconnect_backoff.reset();
                                    info!("Feed {}: connected, but the machine shows no picture", current_feed);
                                    publish_network_status(
                                        &redraw_proxy_holder,
                                        Some(NetworkFeedStatus::NoPicture),
                                    );
                                }
                                SessionNews::Nothing => {}
                            }
                        }
                        // Real V4L2 devices already block ~1s inside dqbuf before
                        // reporting no frame; this short sleep only prevents a busy
                        // spin on sources that return no frame immediately.
                        // Providers that wait for data themselves (network
                        // sources, `waits_for_frames`) already pace their own
                        // reads — sleeping on top would only add latency, so
                        // skip it (E09-REQ-02). A card without signal keeps the
                        // sleep as before (INV-4).
                        frame_accumulator = Duration::ZERO;
                        if let Some(sleep) = idle_sleep_after_no_frame(claimed.capture.waits_for_frames()) {
                            std::thread::sleep(sleep);
                        }
                        continue;
                    }
                    Ok(CaptureOutcome::EndOfStream) if network_feed.is_some() => {
                        // The GameStream session died mid-stream (host reboot,
                        // network drop). Unlike a file/mock EOF this must NOT end
                        // the capture thread — that would freeze the window and
                        // turn every later feed switch into a no-op. Stop the dead
                        // session, show no signal, then reconnect automatically
                        // with exponential backoff (story 5.1). The reconnect
                        // helper stops if the user switches feeds or the app shuts
                        // down; re-selecting this feed also reconnects manually.
                        warn!(
                            "Feed {}: GameStream session ended (host disconnected?) — reconnecting",
                            current_feed
                        );
                        network_feed.take();
                        let fps = app_config
                            .devices
                            .get(current_feed)
                            .and_then(|d| d.gamestream.as_ref())
                            .map(|g| g.fps)
                            .unwrap_or(60);
                        claimed.capture = idle_capture(fps, #[cfg(feature = "telemetry")] telemetry_logger.clone());
                        frame_accumulator = Duration::ZERO;
                        if let Some(new_capture) = reconnect_network_feed(
                            &app_config,
                            current_feed,
                            &mut network_feed,
                            &status_tx,
                            &mut app_overrides,
                            &shutdown,
                            &feed_switch_rx,
                            &app_switch_rx,
                            &redraw_proxy_holder,
                            &mut reconnect_backoff,
                            #[cfg(feature = "telemetry")] telemetry_logger.clone(),
                        ) {
                            claimed.capture = new_capture;
                            frame_accumulator = Duration::ZERO;
                            errors = 0;
                            info!("Capture reinitialized for feed {} after reconnect", current_feed);
                        } else {
                            // As above: only a real give-up parks.
                            reconnect_parked = feed_switch_rx.is_empty();
                        }
                        continue;
                    }
                    Ok(CaptureOutcome::EndOfStream)
                        if driver_feed::is_driver_feed(app_config.devices.get(current_feed)) =>
                    {
                        // The driver session ended (host reboot, network
                        // drop, the server closed). Read the driver's
                        // error through the handle taken before the
                        // provider was boxed (plan Change Log C1) and
                        // decide: login failures and an unsupported
                        // screen size park, everything else retries with
                        // the same backoff as GameStream (story 9.2).
                        let handle = driver_error.take();
                        let mut action = match handle.as_ref() {
                            Some(h) => h.session_end_action(),
                            None => session_end_action(None),
                        };
                        if std::mem::take(&mut password_saved_while_live) {
                            action = driver_feed::after_password_saved(action);
                        }
                        // Story 10 (S11, S8): for a SPICE feed the session
                        // timeline decides the end — three quick losses park
                        // (ScreenBusy); everything else passes through. Runs
                        // before the log line and the status publish, so a
                        // park parks like every other Park.
                        // An Incus feed counts short sessions instead (O5).
                        if let Some(DriverErrorHandle::Incus(incus)) = &handle {
                            let now = std::time::Instant::now();
                            action = incus_sessions.ended(
                                spice_session.since_first_picture(now),
                                incus.waited(),
                                action,
                            );
                            spice_session.reselected();
                        } else if driver_feed::is_spice_feed(app_config.devices.get(current_feed)) {
                            action = spice_session.ended(std::time::Instant::now(), action);
                        }
                        warn!(
                            "Feed {}: session ended ({}) — {}",
                            current_feed,
                            handle
                                .as_ref()
                                .and_then(|h| h.last_error_text())
                                .unwrap_or_else(|| "connection lost".to_string()),
                            if action.parks() {
                                "not retrying"
                            } else {
                                "reconnecting"
                            }
                        );
                        claimed.capture = idle_capture(
                            app_config.pipeline.fps,
                            #[cfg(feature = "telemetry")] telemetry_logger.clone(),
                        );
                        frame_accumulator = Duration::ZERO;
                        // Story 9.2 review A: the session is dead — the gates
                        // must read "dead" from here on (the reconnect below
                        // re-arms it on success). Story 9.2 review D: the next
                        // session publishes Streaming on its first frame.
                        driver_session_live = false;
                        driver_streaming_published = false;
                        incus_waiting = None;
                        publish_network_status(&redraw_proxy_holder, Some(action.status().clone()));
                        if action.parks() {
                            reconnect_parked = true;
                            continue;
                        }
                        if let Some(new_capture) = reconnect_driver_feed(
                            &app_config,
                            current_feed,
                            &input_registry,
                            &mut driver_error,
                            &shutdown,
                            &feed_switch_rx,
                            &redraw_proxy_holder,
                            &mut reconnect_backoff,
                            #[cfg(feature = "telemetry")] telemetry_logger.clone(),
                        ) {
                            claimed.capture = new_capture;
                            frame_accumulator = Duration::ZERO;
                            errors = 0;
                            // Story 9.2 review A: the reconnect installed a
                            // live session again. Story 9.2 review D: the
                            // new session publishes Streaming on its first
                            // frame.
                            driver_session_live = true;
                            driver_streaming_published = false;
                            incus_waiting = None;
                            info!("Capture reinitialized for feed {} after reconnect", current_feed);
                        } else {
                            // As above: only a real give-up parks.
                            reconnect_parked = feed_switch_rx.is_empty();
                        }
                        continue;
                    }
                    Ok(CaptureOutcome::EndOfStream) => {
                        // The source is permanently exhausted (file/mock EOF) —
                        // retrying will never produce a frame again. Exit cleanly
                        // instead of spinning forever.
                        info!(
                            "Capture thread: end of stream after {} captures ({} sent), exiting",
                            capture_count, send_count
                        );
                        break;
                    }
                    Err(e) => {
                        errors += 1;
                        error!("CaptureThread ERROR (#{}): {}", errors, e);
                        if errors > 10 {
                            warn!("Too many consecutive errors, stopping capture thread");
                            break;
                        }
                        // Brief pause before retry to avoid busy-looping on persistent errors.
                        // Reset accumulator to prevent error-retry sleep (100ms) from corrupting
                        // pacing when the next frame succeeds — the 100ms would otherwise be
                        // added as elapsed time, causing sleep starvation.
                        frame_accumulator = Duration::ZERO;
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }

                // Adaptive FPS throttling with drift-accumulating accumulator.
                // Instead of naive `frame_interval - elapsed` (which resets every iteration and
                // lets small timing errors compound), we maintain a running total so that
                // slow frames borrow from future sleep time and fast frames accumulate spare sleep.
                // Cap accumulator growth to prevent permanent sleep starvation.
                // Without this cap, sustained slow frames (e.g., GC pauses) cause the
                // accumulator to grow monotonically — once it exceeds frame_interval,
                // sleep_time is always zero and throttling never recovers.
                if frame_accumulator > max_accumulator {
                    frame_accumulator = max_accumulator;
                }

                let elapsed = frame_start.elapsed();
                if capture_count % 60 == 0 {
                    debug!("CaptureLoop: frame {} took {:.2}ms (target {:.2}ms)", capture_count, elapsed.as_secs_f64() * 1000.0, frame_interval.as_secs_f64() * 1000.0);
                }
                frame_accumulator += elapsed;
                let sleep_time = frame_interval.saturating_sub(frame_accumulator);
                if sleep_time > Duration::from_millis(1) {
                    std::thread::sleep(sleep_time);
                    // Reset only after spending credit — keeps accumulated drift
                    // available for future slow frames to consume.
                    frame_accumulator = Duration::ZERO;
                }
            }

            info!(
                "Capture thread exiting: {} captures, {} sent, {} errors",
                capture_count, send_count, errors
            );
            // The main loop only breaks on terminal conditions (shutdown, end of
            // stream, exhausted error budget) — the thread is done. A live apply
            // going idle uses `continue 'run` instead.
            return;
        } // 'run
    })
}
