//! The capture loop: one thread that opens the selected source, reads its
//! pictures, sends them to the window, and switches, reconnects or parks.

use core_pipeline::{
    CaptureOutcome,
    VideoCapture,
};
use core_pipeline::capture_types::{TargetSpec as V4l2TargetSpec, V4l2Controls};
use device_manager::app_paths;
use log::{debug, error, info, warn};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windowing::NetworkFeedStatus;

use crossbeam::channel::Receiver;
use pouncelot_config::ConfigDevice;
use remote_input::InputRegistry;
use windowing::live_apply::CaptureCommand;

use core_pipeline::buffer_pool::{FramePool, DEFAULT_POOL_CAPACITY};

use crate::driver_feed::{self, DriverFeedAction};
use crate::network_feed::{IdleProvider, ReconnectBackoff};
#[cfg(feature = "audio")]
use crate::network_feed;
use crate::source_driver::{DriverFactory, OpenContext, SourceDriver};

/// The way to the window; empty until its event loop runs.
pub(crate) type WindowProxy =
    Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>;

/// Determine whether to use mock capture (for testing without hardware).
pub(crate) fn use_mock_capture() -> bool {
    app_paths::ENV_MOCK.get().is_some()
}

/// Name and kind of one configured feed, as the overlay's feeds list shows it.
pub(crate) fn feed_info(device: &pouncelot_config::ConfigDevice) -> windowing::FeedInfo {
    windowing::live_apply::feed_info(device)
}

/// A capture and its exclusive device claim (ticket 10), kept in one struct
/// so the claim can never outlive the capture: struct fields drop in
/// declaration order, so the capture (and its V4L2 fd) closes BEFORE the
/// claim's flock releases. A `(capture, claim)` tuple would drop in reverse
/// declaration order and release the claim while the fd is still open.
pub(crate) struct ClaimedCapture {
    pub(crate) capture: VideoCapture,
    /// Held, never read.
    #[allow(dead_code)]
    pub(crate) claim: Option<device_manager::claims::DeviceClaim>,
}

/// What the parts of the loop that open a source share.
pub(crate) struct Shared<'a> {
    pub(crate) window: &'a WindowProxy,
    pub(crate) input: &'a InputRegistry,
    pub(crate) driver_for: DriverFactory,
    pub(crate) open_card: CardOpener,
}

/// Opens the capture card at a path. The tests put a scripted card here.
pub(crate) type CardOpener = fn(&str, V4l2TargetSpec, V4l2Controls) -> Result<VideoCapture, String>;

/// The wait before each automatic return try: the device node appears
/// before the card is ready (plan T8c).
pub(crate) const CARD_RETURN_DELAY: Duration = Duration::from_secs(1);

/// How many times a lost card is opened again by itself before the loop
/// gives up and waits for a new plug-in (plan T8c).
pub(crate) const CARD_RETURN_TRIES: u32 = 3;

/// What the capture loop needs to bring a lost capture card back: the
/// monitor's watch on the card's path, and the delay before each try.
pub(crate) struct CardReturn {
    /// The monitor thread checks this on every pass.
    pub(crate) watch: device_manager::CardWatch,
    /// How long to wait before each try.
    pub(crate) delay: Duration,
}

/// Plan T8c, row L: a loose cable makes a card disconnect again and again.
/// After this many automatic returns that worked within the window, the
/// card is left lost — the watch is cleared and only a choice by hand
/// brings it back. Only Linux watches cards, so only Linux counts returns.
#[cfg(target_os = "linux")]
pub(crate) const CARD_RETURN_LIMIT: usize = 3;

/// The window the return limit counts over: returns older than this do not
/// count toward the limit.
#[cfg(target_os = "linux")]
pub(crate) const CARD_RETURN_WINDOW: Duration = Duration::from_secs(60);

/// The times of the automatic returns that worked, for the loose-cable
/// limit (plan T8c, row L). `now` is passed in — the type never reads the
/// clock — so the tests drive it with made-up instants. Only the capture
/// thread owns it.
#[derive(Default)]
pub(crate) struct ReturnHistory {
    times: Vec<Instant>,
}

impl ReturnHistory {
    /// A return that opened the card at `now`: it counts toward the limit.
    /// Failed tries never call this, so they do not count.
    pub(crate) fn record(&mut self, now: Instant) {
        self.times.push(now);
    }

    /// Whether `CARD_RETURN_LIMIT` returns lie within the last
    /// `CARD_RETURN_WINDOW`; the ones older than the window are dropped.
    /// Only the Linux loss path asks, so the method is Linux only.
    #[cfg(target_os = "linux")]
    pub(crate) fn reached(&mut self, now: Instant) -> bool {
        self.times
            .retain(|then| now.saturating_duration_since(*then) <= CARD_RETURN_WINDOW);
        self.times.len() >= CARD_RETURN_LIMIT
    }

    /// Forget every recorded return: a choice by hand starts the counting
    /// over (plan T8c, row M).
    pub(crate) fn clear(&mut self) {
        self.times.clear();
    }
}

/// The wait before each further sound try, counted from the try before it
/// (plan T9): the first try runs at the switch, then the card's sound is
/// searched for again after 500 ms, 1 s, 2 s and 4 s.
#[cfg(feature = "audio")]
pub(crate) const SOUND_RETRY_WAITS: [Duration; 4] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];

/// Restarts the search for a card's sound: the pipeline, the card's name,
/// and its path (the by-id link or the video node) when it is known. `Err`
/// means the sound was not found — the capture loop retries, it never warns
/// about a single try (plan T9).
#[cfg(feature = "audio")]
pub(crate) type SoundRestart = Box<
    dyn FnMut(&mut core_pipeline::audio::AudioPipeline, &str, Option<&str>) -> Result<(), core_pipeline::audio::AudioError>
        + Send,
>;

/// The capture loop's sound-retry setup (plan T9): the waits before the
/// further tries, and the restart the loop calls for the first try and every
/// further one. The production setup is [`SoundRetry::production`]; the loop
/// tests pass their own, with a restart that never reaches a sound device.
#[cfg(feature = "audio")]
pub(crate) struct SoundRetry {
    /// The wait before try 1, 2, 3, 4, counted from the try before it.
    pub(crate) waits: Vec<Duration>,
    /// The restart of the sound search.
    pub(crate) restart: SoundRestart,
}

#[cfg(feature = "audio")]
impl SoundRetry {
    /// The production setup: the four waits of [`SOUND_RETRY_WAITS`] and the
    /// real restart, [`core_pipeline::audio::AudioPipeline::restart_capture`],
    /// which returns `Ok` for a running capture — a try never disturbs a
    /// sound that plays.
    pub(crate) fn production() -> Self {
        Self {
            waits: SOUND_RETRY_WAITS.to_vec(),
            restart: Box::new(|audio, name, path| audio.restart_capture(name, path)),
        }
    }
}

/// A sound retry in flight (plan T9): how many tries have failed, and when
/// the next one is due. `now` is passed in — the type never reads the clock,
/// like [`ReturnHistory`] — so the tests drive it with made-up instants.
/// Only the capture thread owns it, and it is a local of one run: every way
/// out of the inner loop (shutdown, a lost card, a recreate, an idle list)
/// drops it, so pending tries end by themselves.
#[cfg(feature = "audio")]
pub(crate) struct PendingSound {
    /// The tries that have failed so far; the first try is the one at the
    /// switch, before any state exists.
    done: usize,
    /// When the next try is due.
    due: Instant,
}

#[cfg(feature = "audio")]
impl PendingSound {
    /// The state after the first try failed at `now`: the next try is due
    /// after the first wait. `None` when there is no wait left — an empty
    /// list gives up at once.
    pub(crate) fn start(waits: &[Duration], now: Instant) -> Option<Self> {
        waits.first().map(|wait| Self { done: 1, due: now + *wait })
    }

    /// Whether the next try is due at `now`.
    pub(crate) fn is_due(&self, now: Instant) -> bool {
        now >= self.due
    }

    /// The state after the try that just failed: the next try is due after
    /// the next wait. `None` means give up — every wait has been used, and
    /// the loop warns once.
    pub(crate) fn failed(&self, waits: &[Duration], now: Instant) -> Option<Self> {
        let done = self.done + 1;
        waits.get(done - 1).map(|wait| Self { done, due: now + *wait })
    }
}

/// Why a feed could not be opened: the text the overlay shows, and whether
/// another Pouncelot copy holds the device.
#[derive(Debug)]
pub(crate) struct OpenError {
    /// The line the overlay shows.
    pub(crate) text: String,
    /// True only for the claim `Busy` error: the card is in use in another
    /// Pouncelot window, and trying again is pointless.
    pub(crate) in_use: bool,
}

pub(crate) fn open_card(
    path: &str,
    target: V4l2TargetSpec,
    controls: V4l2Controls,
) -> Result<VideoCapture, String> {
    // Try V4L2 first with full config, fall back to auto-detection
    match VideoCapture::new_v4l2_with_config(path, target, controls) {
        Ok(capture) => {
            info!("V4L2 capture initialized successfully");
            Ok(capture)
        }
        Err(e) => {
            warn!("V4L2 init failed, falling back: {}", e);
            VideoCapture::new_auto(path).map_err(|e| e.to_string())
        }
    }
}

impl Shared<'_> {
    fn capture(
        &self,
        video: Box<dyn core_pipeline::VideoCaptureProvider>,
        pool: FramePool,
        fps: u32,
    ) -> VideoCapture {
        VideoCapture::new_with_provider(video, pool, fps)
    }

    /// Never gives a picture and never ends, so the loop keeps running while
    /// a source is away.
    fn idle_capture(&self, fps: u32) -> VideoCapture {
        self.capture(Box::new(IdleProvider), FramePool::new(DEFAULT_POOL_CAPACITY), fps)
    }
}

/// A source the loop has switched to.
pub(crate) struct Opened {
    pub(crate) claimed: ClaimedCapture,
    /// `None` for a device on this computer.
    pub(crate) driver: Option<Box<dyn SourceDriver>>,
    /// The driver has a session; it may still be connecting.
    pub(crate) live: bool,
    /// The window was told that this session streams.
    pub(crate) streaming_shown: bool,
    /// Trying again by itself is pointless.
    pub(crate) parks: bool,
    /// The node a capture card was opened on, so the card-return watch can
    /// tell a new plug-in (a new node) from the same card still there.
    /// `None` for every other source.
    pub(crate) node: Option<device_manager::NodeId>,
}

/// Opens a session of `driver` and tells the window about it. Returns the
/// capture and whether the stream already runs.
fn open_session(
    driver: &mut dyn SourceDriver,
    ctx: &OpenContext<'_>,
    shared: &Shared<'_>,
) -> Result<(VideoCapture, bool), DriverFeedAction> {
    let session = driver.open(ctx)?;
    let capture = shared.capture(session.video, session.pool, driver.fps(ctx));
    match session.apps {
        Some(list) => publish_app_list(shared.window, true, list.apps, Some(list.current)),
        None => publish_app_list(shared.window, false, Vec::new(), None),
    }
    // Otherwise the first picture is the proof.
    if session.live_on_open {
        publish_network_status(shared.window, Some(NetworkFeedStatus::Streaming));
    }
    Ok((capture, session.live_on_open))
}

/// Opens the source at `feed_index`, at start-up and on every switch.
///
/// A network source never fails here: when it cannot start, the loop gets an
/// idle picture and the window the reason, because the source before it may
/// already be stopped. A capture card that cannot be opened is an error, and
/// the running source (`current`) then goes on untouched. The error text is
/// what the overlay shows.
///
/// Start-up and switch clear the capture-problem line before calling this.
/// A return try does not, so it changes nothing on screen until it works
/// and the start-up path then clears the line. The error says whether the
/// card is in use in another Pouncelot window.
pub(crate) fn create_capture_for_feed(
    app_config: &device_manager::AppConfig,
    feed_index: usize,
    current: &mut Option<Box<dyn SourceDriver>>,
    app_overrides: &std::collections::HashMap<String, String>,
    shared: &Shared<'_>,
) -> Result<Opened, OpenError> {
    debug!("create_capture_for_feed called for feed {}", feed_index);
    let proxy = shared.window;
    let device = app_config.devices.get(feed_index);
    if use_mock_capture() {
        info!("Using mock capture (POUNCELOT_MOCK set)");
        let capture = VideoCapture::new_mock(10000);
        publish_app_list(proxy, false, Vec::new(), None);
        *current = None;
        publish_network_status(proxy, None);
        return Ok(Opened {
            claimed: ClaimedCapture { capture, claim: None },
            driver: device.and_then(shared.driver_for),
            live: false,
            streaming_shown: false,
            parks: true,
            node: None,
        });
    }

    let device = device.ok_or_else(|| OpenError {
        text: format!("Feed index {} out of range ({} devices configured)", feed_index, app_config.devices.len()),
        in_use: false,
    })?;

    if let Some(driver) = (shared.driver_for)(device) {
        publish_network_status(proxy, Some(NetworkFeedStatus::Connecting));
        if let Some(current) = current {
            current.stop();
        }
        let ctx = OpenContext {
            config: app_config,
            index: feed_index,
            input: shared.input,
            app: app_overrides.get(&device.name).map(String::as_str),
        };
        return Ok(open_network_source(driver, &ctx, &device.name, shared));
    }

    // Prefer the persistent by-id symlink over the /dev/videoN node: node
    // numbers reorder between boots, the by-id path does not (AGENTS.md).
    // Fall back to video_node only when by_id is unset/empty; when neither
    // is set there is no path to open, so fail with an actionable message
    // instead of handing an empty string down to the V4L2 open.
    let Some(device_path) = card_path(device) else {
        return Err(OpenError {
            text: format!(
                "Device '{}' has no usable path: set by_id (the /dev/v4l/by-id symlink) or video_node in the config",
                device.name
            ),
            in_use: false,
        });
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
                return Err(OpenError {
                    text: format!("{} is in use in another Pouncelot window", device.name),
                    in_use: true,
                });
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

    // The node the card is opened on: the card-return watch compares it
    // with what the path points at later, to tell a new plug-in (a new
    // node) from the same card still there (plan T8c). Read before the
    // open: the path may change underneath while it runs.
    let node = device_manager::NodeId::of(device_path);

    // Ticket 10: "Can't open <name>: <error>" is the overlay line
    // for any other open failure. A card whose path is gone is not an
    // open failure but a lost card: the overlay says what to do, and
    // the original error only goes to the log. The claim (if taken)
    // drops with this Err — a failed open must not hold the card.
    let capture = (shared.open_card)(device_path, target, controls).map_err(|e| {
        if !std::path::Path::new(device_path).exists() {
            warn!("Open of {} ({}) failed: {}", device.name, device_path, e);
            OpenError { text: not_connected(&device.name), in_use: false }
        } else {
            OpenError { text: format!("Can't open {}: {}", device.name, e), in_use: false }
        }
    })?;

    publish_app_list(proxy, false, Vec::new(), None);
    // Only now that the card is open does the old session end.
    *current = None;
    publish_network_status(proxy, None);
    Ok(Opened {
        claimed: ClaimedCapture { capture, claim: device_claim },
        driver: None,
        live: false,
        streaming_shown: false,
        parks: false,
        node,
    })
}

pub(crate) fn open_network_source(
    mut driver: Box<dyn SourceDriver>,
    ctx: &OpenContext<'_>,
    name: &str,
    shared: &Shared<'_>,
) -> Opened {
    let (capture, live, streaming_shown, parks) = match open_session(driver.as_mut(), ctx, shared) {
        Ok((capture, streams)) => (capture, true, streams, false),
        Err(action) => {
            error!("feed '{}' could not start: {}", name, action.status().display());
            // No session, no menu.
            publish_app_list(shared.window, false, Vec::new(), None);
            publish_network_status(shared.window, Some(action.status().clone()));
            (shared.idle_capture(driver.fps(ctx)), false, false, action.parks())
        }
    };
    Opened {
        claimed: ClaimedCapture { capture, claim: None },
        driver: Some(driver),
        live,
        streaming_shown,
        parks,
        node: None,
    }
}

/// What the tests check of the commands sent to a window.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Sent {
    Status(Option<NetworkFeedStatus>),
    /// Whether the app menu can be opened.
    Apps(bool),
    Problem(Option<String>),
    /// The source that goes on after a failed switch.
    Rejected(usize),
    /// The picture on screen is no longer live (a lost capture card).
    Stopped,
}

/// Everything sent to a window: the window's address first.
#[cfg(test)]
static SENT: Mutex<Vec<(usize, Sent)>> = Mutex::new(Vec::new());

#[cfg(test)]
fn record(window: &WindowProxy, command: &windowing::WindowCommand) {
    use windowing::WindowCommand::{
        PictureStopped, SetAppList, SetCaptureProblem, SetNetworkStatus, SwitchRejected,
    };
    let sent = match command {
        SetNetworkStatus(status) => Sent::Status(status.clone()),
        SetAppList { active, .. } => Sent::Apps(*active),
        SetCaptureProblem(problem) => Sent::Problem(problem.clone()),
        SwitchRejected { active, .. } => Sent::Rejected(*active),
        PictureStopped => Sent::Stopped,
        _ => return,
    };
    let address = Arc::as_ptr(window) as usize;
    SENT.lock().unwrap_or_else(|e| e.into_inner()).push((address, sent));
}

/// Forgets what was sent to an earlier window at the same address.
#[cfg(test)]
pub(crate) fn forget_sent(window: &WindowProxy) {
    let address = Arc::as_ptr(window) as usize;
    SENT.lock().unwrap_or_else(|e| e.into_inner()).retain(|(to, _)| *to != address);
}

/// What was sent to `window` so far.
#[cfg(test)]
pub(crate) fn sent_to(window: &WindowProxy) -> Vec<Sent> {
    let address = Arc::as_ptr(window) as usize;
    let sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
    sent.iter().filter(|(to, _)| *to == address).map(|(_, sent)| sent.clone()).collect()
}

/// Sends a command to the window, which only stores what it gets: no I/O on
/// its thread (INV-1). Without a window, or when the app is closing, there is
/// nothing to do.
fn send_to_window(window: &WindowProxy, command: windowing::WindowCommand) {
    #[cfg(test)]
    record(window, &command);
    let Ok(holder) = window.lock() else {
        debug!("the way to the window is poisoned — command dropped");
        return;
    };
    if let Some(proxy) = holder.as_ref() {
        if let Err(e) = proxy.send_event(command) {
            debug!("the window is gone: {}", e);
        }
    }
}

/// Shows how the network source is doing; `None` for a source that is none.
pub(crate) fn publish_network_status(window: &WindowProxy, status: Option<NetworkFeedStatus>) {
    send_to_window(window, windowing::WindowCommand::SetNetworkStatus(status));
}

/// Fills the app menu. `active` says whether it can be opened at all (R6-06).
pub(crate) fn publish_app_list(
    window: &WindowProxy,
    active: bool,
    apps: Vec<windowing::AppMenuItem>,
    current: Option<String>,
) {
    send_to_window(window, windowing::WindowCommand::SetAppList { active, apps, current });
}

/// Shows why a capture card cannot be used, or clears that line.
pub(crate) fn publish_capture_problem(window: &WindowProxy, problem: Option<String>) {
    send_to_window(window, windowing::WindowCommand::SetCaptureProblem(problem));
}

/// Failed attempts with an app picked from the menu before going back to the
/// configured one. Every attempt with a pick ends whatever the host runs, and
/// that must not go on for ever.
pub(crate) const OVERRIDE_RETRY_LIMIT: u32 = 3;

/// The waits and counters around a source that is being opened again.
struct Retry<'a> {
    shutdown: &'a AtomicBool,
    commands: &'a Receiver<CaptureCommand>,
    app_picks: &'a Receiver<String>,
    backoff: &'a mut ReconnectBackoff,
}

/// Opens the current network source again: 1, 2, 4, 8, 16, then every 30
/// seconds, with a countdown in the overlay. Runs on the capture thread.
///
/// Gives up when the app closes, a command waits (it stays in the channel for
/// the loop), an app was picked in a source that has apps, or trying again
/// has become pointless. The backoff starts over only when the stream already
/// runs; other sources have to prove themselves first.
///
/// Returns the capture and whether the stream already runs.
fn reconnect(
    driver: &mut dyn SourceDriver,
    app_config: &device_manager::AppConfig,
    current_feed: usize,
    app_overrides: &mut std::collections::HashMap<String, String>,
    shared: &Shared<'_>,
    retry: Retry<'_>,
) -> Option<(VideoCapture, bool)> {
    let device = app_config.devices.get(current_feed)?;
    let has_apps = device.caps().app_list;
    let interrupted = || {
        if retry.shutdown.load(Ordering::Relaxed) {
            Some("shutdown requested")
        } else if !retry.commands.is_empty() {
            Some("command pending")
        } else if has_apps && !retry.app_picks.is_empty() {
            // A stale pick must not stop the retries of a source without apps.
            Some("app switch pending")
        } else {
            None
        }
    };
    loop {
        let mut remaining = retry.backoff.next_delay();
        let attempt = retry.backoff.attempt();
        while !remaining.is_zero() {
            if let Some(why) = interrupted() {
                info!("Feed {}: reconnect aborted — {}", current_feed, why);
                return None;
            }
            publish_network_status(
                shared.window,
                Some(NetworkFeedStatus::Reconnecting {
                    attempt,
                    retry_in_secs: remaining.as_secs().max(1),
                }),
            );
            let step = remaining.min(Duration::from_secs(1));
            // The tests count the same seconds, only faster.
            std::thread::sleep(if cfg!(test) { step / 10 } else { step });
            remaining -= step;
        }

        // The countdown is over and the attempt runs: show "Connecting…",
        // not the stale "in Ns" (plan T12b item 6.7). The attempt's own
        // result — a clear message or the picture — replaces it right after.
        publish_network_status(shared.window, Some(NetworkFeedStatus::Connecting));

        let ctx = OpenContext {
            config: app_config,
            index: current_feed,
            input: shared.input,
            app: app_overrides.get(&device.name).map(String::as_str),
        };
        match open_session(driver, &ctx, shared) {
            Ok((capture, streams)) => {
                if streams {
                    retry.backoff.reset();
                }
                info!("Feed {}: reconnected", current_feed);
                return Some((capture, streams));
            }
            Err(action) => {
                warn!(
                    "Feed {}: reconnect attempt {} failed: {}{}",
                    current_feed,
                    attempt,
                    action.status().display(),
                    if action.parks() { " — not retrying" } else { "" }
                );
                publish_network_status(shared.window, Some(action.status().clone()));
                if action.parks() {
                    return None;
                }
                if has_apps && attempt >= OVERRIDE_RETRY_LIMIT {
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

/// The source the loop shows and everything that starts over with it.
pub(crate) struct Current {
    pub(crate) feed: usize,
    pub(crate) source: Opened,
    /// The node a capture card was opened on, `None` for every other
    /// source: the card-return watch arms with it (plan T8c).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) node: Option<device_manager::NodeId>,
    /// Automatic reconnecting gave up. Any (re)start by the user clears it.
    pub(crate) parked: bool,
    pub(crate) backoff: ReconnectBackoff,
    /// When the next frame is due, see [`pace`].
    pub(crate) next_due: Option<Instant>,
    /// Errors in a row; too many mean that the source is gone.
    pub(crate) errors: u64,
}

impl Current {
    pub(crate) fn new(feed: usize, source: Opened) -> Self {
        Self {
            feed,
            node: source.node,
            parked: source.parks,
            source,
            backoff: ReconnectBackoff::default(),
            next_due: None,
            errors: 0,
        }
    }

    /// A new session of the same source took over.
    fn session_opened(&mut self, capture: VideoCapture, streams: bool) {
        self.source.claimed.capture = capture;
        self.source.live = true;
        self.source.streaming_shown = streams;
        self.next_due = None;
        self.errors = 0;
    }

    /// The session is gone; an idle picture stands in for it.
    fn session_gone(&mut self, idle: VideoCapture) {
        self.source.claimed.capture = idle;
        self.source.live = false;
        self.source.streaming_shown = false;
        self.next_due = None;
    }

    fn take_news(&mut self, news: crate::source_driver::News, window: &WindowProxy) {
        if news.settled {
            self.backoff.reset();
        }
        if news.status.is_some() {
            publish_network_status(window, news.status);
        }
    }
}

/// What a `CaptureCommand::Switch` became, for the switch number the frames
/// carry (plan T12b task C).
pub(crate) enum SwitchOutcome {
    /// The switch succeeded: the source now running is the one it asked for.
    Switched,
    /// The switch asked for the source already running with a live session:
    /// nothing to do, but the picture is of the source it asked for.
    NoOp,
    /// The switch was rejected: the old source goes on with its number.
    Rejected,
    /// The switch targets nothing in the current source list.
    OutOfRange,
}

/// The switch number the frames carry after a switch with number `seq`
/// ended with `outcome`. A carried-out switch — a success, or picking the
/// live current source again — moves the number up to `seq`; a rejected or
/// out-of-range switch leaves the old source running, so the number stays.
/// The number never goes down: frames always carry the newest switch the
/// capture thread has carried out.
pub(crate) fn carried_switch_seq(done: u64, seq: u64, outcome: SwitchOutcome) -> u64 {
    match outcome {
        SwitchOutcome::Switched | SwitchOutcome::NoOp => done.max(seq),
        SwitchOutcome::Rejected | SwitchOutcome::OutOfRange => done,
    }
}

/// Switches to feed `idx`. When its device cannot be opened, `current` goes on
/// as it was and the caller gets the reason.
///
/// `switch_seq` is the number the window gave this switch and `capture_epoch`
/// the source list it is about; both go back with a rejection so that the
/// window can tell a stale one apart.
pub(crate) fn switch_capture_for_feed(
    app_config: &device_manager::AppConfig,
    idx: usize,
    switch_seq: u64,
    capture_epoch: u64,
    current: &mut Current,
    app_overrides: &std::collections::HashMap<String, String>,
    shared: &Shared<'_>,
    #[cfg(feature = "audio")] audio_pipeline: &Arc<std::sync::Mutex<core_pipeline::audio::AudioPipeline>>,
    #[cfg(feature = "audio")] sound_retry: &mut SoundRetry,
    #[cfg(feature = "audio")] pending_sound: &mut Option<PendingSound>,
) -> Result<(), SwitchRejection> {
    info!("Feed switch requested: {} → {}", current.feed, idx);
    // A new attempt clears the line about the last capture problem. The
    // network status stays until the new source is open: when this fails, the
    // old one goes on and its status must stay.
    publish_capture_problem(shared.window, None);
    match create_capture_for_feed(app_config, idx, &mut current.source.driver, app_overrides, shared) {
        Ok(source) => {
            *current = Current::new(idx, source);
            info!("Capture reinitialized for feed {}", idx);
            #[cfg(feature = "audio")]
            if let Some(device) = app_config.devices.get(idx) {
                // A new source replaces the sound-retry state, also with
                // None: the pending tries of the old source must not go on
                // (plan T9).
                *pending_sound = first_sound_try(audio_pipeline, device, sound_retry);
            }
            Ok(())
        }
        Err(e) => {
            // The window has already moved to the requested feed: tell it
            // which one still runs, so that it can go back.
            publish_switch_rejected(shared.window, current.feed, switch_seq, capture_epoch);
            Err(SwitchRejection { reason: e.text, active: current.feed, seq: switch_seq, epoch: capture_epoch })
        }
    }
}

/// The first sound try of a source that just started (plan T9):
/// [`switch_audio`] reports whether the sound was not found; a failed first
/// try starts the retry state, a found sound — or a network source, which
/// never reports "not found" — leaves it empty.
#[cfg(feature = "audio")]
fn first_sound_try(
    pipeline: &Arc<std::sync::Mutex<core_pipeline::audio::AudioPipeline>>,
    device: &ConfigDevice,
    sound_retry: &mut SoundRetry,
) -> Option<PendingSound> {
    match switch_audio(pipeline, device, &mut sound_retry.restart) {
        Ok(()) => None,
        Err(_) => PendingSound::start(&sound_retry.waits, std::time::Instant::now()),
    }
}

/// Lets the sound follow the picture. A network source starts silent; its own
/// sound, if it has any, comes with the stream.
///
/// The first sound try is the `restart` call; its error means the sound was
/// not found. That is no warning here — the capture loop schedules the
/// retries (plan T9) — only a debug line. The result tells the caller
/// whether to start the retry state.
#[cfg(feature = "audio")]
fn switch_audio(
    pipeline: &std::sync::Mutex<core_pipeline::audio::AudioPipeline>,
    device: &ConfigDevice,
    restart: &mut SoundRestart,
) -> Result<(), core_pipeline::audio::AudioError> {
    let name = device.name.as_str();
    let Ok(mut audio) = pipeline.lock() else {
        return Ok(());
    };
    if !device.caps().local_device {
        network_feed::activate_network_audio_placeholder(&mut audio, name);
        return Ok(());
    }
    // A card that was lost, or one that was missing at start-up, has
    // something to restart: its sound is searched for again — by-hand name
    // first, then the sound card on the same USB device, then the stored
    // name, then the old detection for a node not on USB. When its own
    // sound device is not there, its stream stays closed: silence.
    let found = restart(&mut audio, name, card_path(device));
    if let Err(e) = &found {
        debug!("No sound from '{}' yet: {}", name, e);
    }
    if let Err(e) = audio.set_active_device(name) {
        warn!("Failed to switch audio to '{}': {}", name, e);
        // A card added while running has no sound until a restart: silence
        // rather than the sound of the source before it.
        network_feed::activate_network_audio_placeholder(&mut audio, name);
    } else {
        info!("Audio switched to '{}'", name);
    }
    found
}

/// No source at all: no status, no app menu, no sound, and the picture
/// on screen is not live.
fn publish_no_source(
    window: &WindowProxy,
    #[cfg(feature = "audio")] network_audio: &mut Option<network_feed::NetworkAudio>,
    #[cfg(feature = "audio")] pipeline: &std::sync::Mutex<core_pipeline::audio::AudioPipeline>,
) {
    send_to_window(window, windowing::WindowCommand::PictureStopped);
    publish_network_status(window, None);
    publish_app_list(window, false, Vec::new(), None);
    #[cfg(feature = "audio")]
    {
        network_feed::sync_network_audio(None, network_audio, pipeline);
        if let Ok(mut audio) = pipeline.lock() {
            network_feed::activate_network_audio_placeholder(&mut audio, "(no source)");
        }
    }
}

/// The path to open a card at: the by-id symlink, else the video node when
/// it is set and not empty. `None` when the card has no path at all.
pub(crate) fn card_path(device: &ConfigDevice) -> Option<&str> {
    if !device.by_id.is_empty() {
        Some(&device.by_id)
    } else {
        device.video_node.as_deref().filter(|s| !s.is_empty())
    }
}

/// The overlay line for a card that is not there at all.
fn not_connected(name: &str) -> String {
    format!("{name} is not connected — plug it in, then choose it again")
}

/// The overlay line for a watched card that is not there at all: plugged
/// in, it comes back by itself, so nothing else has to be chosen (plan
/// T8c). Only Linux watches cards.
#[cfg(target_os = "linux")]
fn comes_back(name: &str) -> String {
    format!("{name} is not connected — plug it in and it comes back by itself")
}

/// The overlay line for a card that keeps disconnecting (plan T8c, row L):
/// too many automatic returns within the window — a loose cable. Only a
/// choice by hand brings it back, so the card is not watched any more.
#[cfg(target_os = "linux")]
fn keeps_disconnecting(name: &str) -> String {
    format!("{name} keeps disconnecting — check its cable, then choose it again")
}

/// Whether this device is a capture card on this computer with a path the
/// card-return watch can keep an eye on (plan T8c).
#[cfg(target_os = "linux")]
fn watchable_card(device: &ConfigDevice) -> bool {
    device.caps().local_device && card_path(device).is_some()
}

/// The overlay line for a card that was running and is lost: its path gone
/// means unplugged, anything else means the card itself stopped. A watched
/// card on Linux says it comes back by itself when its path is gone.
fn lost_card_text(device: Option<&ConfigDevice>) -> String {
    let Some(device) = device else {
        return "The source stopped working — check its cable, then choose it again".to_string();
    };
    let gone = match card_path(device) {
        Some(path) => !std::path::Path::new(path).exists(),
        None => false,
    };
    #[cfg(target_os = "linux")]
    if watchable_card(device) {
        return if gone {
            comes_back(&device.name)
        } else {
            format!("{} stopped working — plug it in again, or choose it again", device.name)
        };
    }
    if gone {
        not_connected(&device.name)
    } else {
        format!("{} stopped working — check its cable, then choose it again", device.name)
    }
}

/// The overlay line for a source that could not start, and the watch state
/// that goes with it (plan T8c). A card whose path is gone is watched with
/// no node: the monitor sees a node appear and the return tries begin, and
/// the line says the card comes back by itself. Any other failure — a card
/// in use elsewhere, a card that is there but will not open, a network
/// source — watches nothing: the user has to act before it can run.
#[cfg(target_os = "linux")]
fn startup_failure_text(e: &OpenError, device: Option<&ConfigDevice>, card_return: &CardReturn) -> String {
    if let Some(device) = device {
        if !e.in_use && watchable_card(device) {
            if let Some(path) = card_path(device) {
                if !std::path::Path::new(path).exists() {
                    card_return.watch.watch(path, None);
                    return comes_back(&device.name);
                }
            }
        }
    }
    card_return.watch.clear();
    e.text.clone()
}

/// Ends the session of the source that is running: the driver says whether
/// to park, an idle picture stands in, and the window hears the reason.
/// The error count starts over with the next session.
fn end_session(
    current: &mut Current,
    app_config: &device_manager::AppConfig,
    input_registry: &InputRegistry,
    window: &WindowProxy,
    shared: &Shared<'_>,
) {
    let Some(driver) = current.source.driver.as_mut() else {
        return;
    };
    let end = driver.ended(std::time::Instant::now());
    warn!(
        "Feed {}: session ended ({}) — {}",
        current.feed,
        end.reason,
        if end.parks { "not retrying" } else { "reconnecting" }
    );
    let ctx = OpenContext {
        config: app_config,
        index: current.feed,
        input: input_registry,
        app: None,
    };
    let fps = driver.fps(&ctx);
    current.session_gone(shared.idle_capture(fps));
    if end.status.is_some() {
        publish_network_status(window, end.status);
    }
    current.parked = end.parks;
    current.errors = 0;
    if end.at_once {
        // A failure leaves the session gone, and the usual retries run.
        if let Some(driver) = current.source.driver.as_mut() {
            match open_session(driver.as_mut(), &ctx, shared) {
                Ok((capture, streams)) => current.session_opened(capture, streams),
                Err(action) => {
                    publish_network_status(window, Some(action.status().clone()));
                    current.parked = action.parks();
                }
            }
        }
    }
}

/// Tells the window that a switch failed and which feed still runs, so that it
/// goes back to that one.
pub(crate) fn publish_switch_rejected(window: &WindowProxy, active: usize, seq: u64, epoch: u64) {
    send_to_window(window, windowing::WindowCommand::SwitchRejected { active, seq, epoch });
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

/// How far the frame-rate limit may fall behind and still make up for it.
/// Longer than the longest queue that has to be read in full: 8 pictures of
/// GameStream are 133 ms at 60 per second.
const MAX_LATENESS: Duration = Duration::from_millis(250);

/// Waits shorter than this are skipped; the next frame makes up for them.
/// A source that is on time, give or take 1 ms, then never waits.
const SHORTEST_WAIT: Duration = Duration::from_millis(2);

/// The most pictures per second for a source: `pipeline.fps`, or the rate set
/// for the source itself if that is higher.
pub(crate) fn frame_rate_limit(pipeline_fps: u32, source: Option<&ConfigDevice>) -> u32 {
    let own = source.and_then(|source| source.caps().own_frame_rate);
    own.map_or(pipeline_fps, |own| own.max(pipeline_fps))
}

/// The time per frame that [`pace`] works with, 2% shorter than the limit
/// asks for. The clocks of source and computer never agree exactly: without
/// the margin, a source that sends 60.02 pictures per second would slowly
/// fill its queue.
pub(crate) fn pacing_interval(frame_interval: Duration) -> Duration {
    frame_interval.mul_f64(0.98)
}

/// The frame-rate limit: how long to wait after a frame that was finished at
/// `now`, and when the next one is due. `due` is `None` for the first frame.
///
/// The due times are a fixed `interval` apart, so a late frame, or a sleep
/// that took too long, shortens the waits after it until the time is made up.
pub(crate) fn pace(due: Option<Instant>, now: Instant, interval: Duration) -> (Duration, Instant) {
    let due = due.unwrap_or(now);
    let early = due.saturating_duration_since(now);
    let wait = if early < SHORTEST_WAIT { Duration::ZERO } else { early };
    let late = now.saturating_duration_since(due).min(MAX_LATENESS);
    // `now` plus how early, or minus how late, the frame was.
    (wait, now + early + interval - late)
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

/// The outcome of one automatic return try of a lost card (plan T8c): the
/// idle loop acts on it and then either leaves with the opened source, gives
/// up, or schedules the next try.
enum CardReturnTry {
    /// The card is open: the watch is cleared and the loss line gone; the
    /// idle loop leaves with this source and runs it like a normal start.
    Opened(Opened),
    /// No more tries: the watch is left in the state the try set (cleared,
    /// or re-armed for a new plug-in) and the idle loop keeps waiting.
    Done,
    /// Another try is due at this instant, with this many tries left.
    Again(u32, Instant),
}

/// One automatic return try of a lost card in the idle loop (plan T8c).
///
/// Opens the card at `feed` and reports what the idle loop does next. A
/// failed try logs one line and, except for the two lines the design names,
/// publishes nothing: the loss message stays until the card is back or the
/// tries run out. `tries` is the number of tries left, including this one.
fn card_return_try(
    card_return: &CardReturn,
    app_config: &device_manager::AppConfig,
    feed: usize,
    app_overrides: &std::collections::HashMap<String, String>,
    shared: &Shared<'_>,
    window: &WindowProxy,
    tries: u32,
) -> CardReturnTry {
    // The node this try is about, read before the open: a plug-in while the
    // open runs is then a new node for the watch.
    let node = app_config.devices.get(feed).and_then(card_path).and_then(device_manager::NodeId::of);
    match create_capture_for_feed(app_config, feed, &mut None, app_overrides, shared) {
        Ok(source) => {
            // The card is back: the watch is done. The start-up path, which
            // runs this source next, clears the loss line.
            card_return.watch.clear();
            CardReturnTry::Opened(source)
        }
        Err(e) => {
            // One line per failed try; nothing else repeats while waiting.
            warn!("Card return try for feed {} failed: {}", feed, e.text);
            if e.in_use {
                // Another Pouncelot copy holds the card: trying again by
                // itself is pointless, so the watch goes and the reason shows.
                publish_capture_problem(window, Some(e.text));
                card_return.watch.clear();
                return CardReturnTry::Done;
            }
            let device = app_config.devices.get(feed);
            let Some(path) = device.and_then(card_path) else {
                // No path to watch: nothing to bring back by itself.
                return CardReturnTry::Done;
            };
            if !std::path::Path::new(path).exists() {
                // The card went away again mid-try: watch it and wait for the
                // next plug-in, saying nothing new.
                card_return.watch.watch(path, None);
                return CardReturnTry::Done;
            }
            if tries <= 1 {
                // No tries left: say why, and watch for a new plug-in (a new
                // node) that starts the tries over.
                publish_capture_problem(window, Some(e.text));
                card_return.watch.watch(path, node);
                return CardReturnTry::Done;
            }
            CardReturnTry::Again(tries - 1, Instant::now() + card_return.delay)
        }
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
    redraw_proxy_holder: WindowProxy,
    feed_switch_rx: crossbeam::channel::Receiver<windowing::live_apply::CaptureCommand>,
    app_switch_rx: crossbeam::channel::Receiver<String>,
    // Shared with the window's KvmManager: a session claims its source's
    // slot here and takes the window's input from it.
    input_registry: Arc<InputRegistry>,
    driver_for: DriverFactory,
    open_card: CardOpener,
    card_return: CardReturn,
    #[cfg(feature = "audio")] mut sound_retry: SoundRetry,
    #[cfg(feature = "audio")] audio_pipeline: Arc<std::sync::Mutex<core_pipeline::audio::AudioPipeline>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        // The tests run this thread without a window.
        #[cfg(not(test))]
        wait_for_window(&redraw_proxy_holder, &shutdown);
        // The runtime source list can be replaced live (Stage B2): keep the
        // config mutable so an ApplySources command updates it in place.
        let mut app_config = app_config;
        let shared = Shared {
            window: &redraw_proxy_holder,
            input: &input_registry,
            driver_for,
            open_card,
        };
        // Only what 'run opens next; `current.feed` is the one that is open.
        let mut next_feed = if initial_feed < app_config.devices.len() { initial_feed } else { 0 };
        // Source-list epoch the newest applied ApplySources carried (0 before
        // the first apply); echoed back on SwitchRejected so the window can
        // tell a rejection that predates a newer apply apart (review fix).
        let mut current_epoch: u64 = 0;
        // The newest CaptureCommand::Switch the thread has carried out (plan
        // T12b task C): every frame says it, so the window can tell a picture
        // of the previous source from one of the source just switched to. It
        // survives restarts, retries and ApplySources: never reset, not lowered.
        let mut done_switch_seq: u64 = 0;
        // A switch whose feed was chosen but whose source has not opened yet
        // (the idle loop, or a Recreate): adopted when that feed opens.
        let mut pending_switch: Option<(usize, u64)> = None;
        // True while the thread has no capture and must not try to start
        // one immediately: set when startup fails, a card is lost, or a
        // live apply goes idle; the idle loop below then waits for a
        // command that brings sources back.
        let mut need_start = false;
        // A lost card that came back by itself: the idle loop's return try
        // opened it, and the startup path below runs it instead of opening
        // again (plan T8c).
        let mut returned: Option<Opened> = None;
        // A card return in flight: the tries left and the instant the next
        // try is due; `None` when no return is in flight (plan T8c).
        let mut pending: Option<(u32, Instant)> = None;
        // The times of the automatic returns that worked, for the loose-cable
        // limit (plan T8c, row L): a card that keeps disconnecting is left
        // lost until the user chooses it again.
        let mut return_history = ReturnHistory::default();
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
            // Only the failed start, the lost card and the idle apply set
            // `need_start`, and every `continue 'run` that leaves this state
            // clears it below, so startup always runs with it cleared.
            #[allow(unused_assignments)]
            if app_config.devices.is_empty() || need_start {
                if app_config.devices.is_empty() {
                    info!("No sources configured — capture thread idle");
                }
                while !shutdown.load(Ordering::Relaxed) {
                    // Keep the channels drained so senders never see them full.
                    while app_switch_rx.try_recv().is_ok() {}
                    // Drain the whole command batch at once: an apply
                    // replaces the list, then any switch sent after it (and
                    // within range) picks the active feed. Leaving the idle
                    // loop requires a command that chose an index.
                    let cmds: Vec<windowing::live_apply::CaptureCommand> = feed_switch_rx.try_iter().collect();
                    // An apply or an in-range switch ends a card return
                    // in flight: the user chose a source. Retry signals
                    // alone do not count (plan T8c).
                    let mut chose = false;
                    if !cmds.is_empty() {
                        // Story 9.2 review P: a password-save retry signal
                        // while idle has no feed to restart (the window
                        // only signals a feed it is showing) — dropped.
                        let (switches, apply, _retries) = windowing::live_apply::latest_apply(cmds);
                        let mut chosen: Option<usize> = None;
                        if let Some((epoch, devices, active)) = apply {
                            chose = true;
                            // A new list: a switch still waiting named an
                            // index of the old one.
                            pending_switch = None;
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
                        if let Some((i, seq)) =
                            switches.into_iter().filter(|(i, _)| *i < app_config.devices.len()).last()
                        {
                            chose = true;
                            chosen = Some(i);
                            // The source has not opened yet: remember the
                            // switch so the number lands on the frames once the
                            // feed it asked for opens (plan T12b task C).
                            pending_switch = Some((i, seq));
                        }
                        if chose {
                            // The watch must never stay armed while a source
                            // runs, and a chosen source ends any return.
                            card_return.watch.clear();
                            pending = None;
                            // A choice by hand starts the loose-cable counting
                            // over (plan T8c, row M).
                            return_history.clear();
                        }
                        if let Some(i) = chosen {
                            next_feed = i;
                            break;
                        }
                    }
                    if !chose && card_return.watch.take_returned() {
                        // The watched card came back: the first try is due
                        // after the delay (plan T8c).
                        pending = Some((CARD_RETURN_TRIES, Instant::now() + card_return.delay));
                    }
                    // A due return try runs only when no command waits: a
                    // command that just arrived must win — the loop reads it
                    // first (plan T8c).
                    if let Some((tries, due)) = pending {
                        if Instant::now() >= due && feed_switch_rx.is_empty() {
                            pending = None;
                            match card_return_try(
                                &card_return,
                                &app_config,
                                next_feed,
                                &app_overrides,
                                &shared,
                                &redraw_proxy_holder,
                                tries,
                            ) {
                                CardReturnTry::Opened(source) => {
                                    // The return worked: it counts toward the
                                    // loose-cable limit (plan T8c, row L).
                                    return_history.record(Instant::now());
                                    returned = Some(source);
                                    break;
                                }
                                CardReturnTry::Done => {}
                                CardReturnTry::Again(left, due) => pending = Some((left, due)),
                            }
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
            // A new attempt clears the line about the last capture problem;
            // `create_capture_for_feed` no longer does it, so a return try
            // changes nothing on screen until it works.
            publish_capture_problem(&redraw_proxy_holder, None);
            let mut current = match returned.take() {
                // The return try opened the card, cleared the line and the
                // watch: run it exactly like a normal start.
                Some(source) => Current::new(next_feed, source),
                None => match create_capture_for_feed(&app_config, next_feed, &mut None, &app_overrides, &shared) {
                    Ok(source) => Current::new(next_feed, source),
                    Err(e) => {
                        error!("Failed to create capture: {}", e.text);
                        // A card whose path is gone is watched: plugged in,
                        // it comes back by itself, and the line says so
                        // (plan T8c). Any other failure watches nothing.
                        #[cfg(target_os = "linux")]
                        let text = startup_failure_text(&e, app_config.devices.get(next_feed), &card_return);
                        #[cfg(not(target_os = "linux"))]
                        let text = e.text;
                        // The reason stays on screen until the next attempt. The
                        // thread goes idle and waits for a command that can start
                        // a source.
                        publish_capture_problem(&redraw_proxy_holder, Some(text));
                        publish_no_source(
                            &redraw_proxy_holder,
                            #[cfg(feature = "audio")]
                            &mut network_audio,
                            #[cfg(feature = "audio")]
                            &audio_pipeline,
                        );
                        // The switch that asked for this source failed: its
                        // number must not land on a source that comes back
                        // by itself later (T12b).
                        pending_switch = None;
                        need_start = true;
                        continue 'run;
                    }
                },
            };

            // A switch waiting for its source is carried out when the feed it
            // asked for is the one that just opened (plan T12b task C).
            if let Some((feed, seq)) = pending_switch {
                if feed == next_feed {
                    done_switch_seq = done_switch_seq.max(seq);
                    pending_switch = None;
                }
            }

            info!("Capture thread initialized for feed {}", next_feed);

            // Plan T9: the sound-retry state of the source that just
            // started, set from the first try's result. A local of this
            // run: every way out of the inner loop drops it, so pending
            // tries end by themselves.
            #[cfg(feature = "audio")]
            let mut pending_sound: Option<PendingSound> = None;
            #[cfg(feature = "audio")]
            if let Some(device) = app_config.devices.get(next_feed) {
                pending_sound = first_sound_try(&audio_pipeline, device, &mut sound_retry);
            }

            let mut capture_count: u64 = 0; // Increments on every successful capture+conversion
            let mut send_count: u64 = 0;   // Increments only on successful channel sends
            // No drop tracking needed here — frames are swapped, never blocked
            // on: a full channel means the newest frame replaces the unread one
            // (see `LatestFrameSender`), and every swap is counted in `drop_counter`.
            // Ticket 10: a rejected switch shows its capture-problem line
            // briefly (~3 s) while the old feed keeps playing; startup
            // problems persist until the next attempt clears them.
            let mut problem_clear_at: Option<std::time::Instant> = None;
            info!(
                "Capture thread started (frame rate limit: {})",
                frame_rate_limit(app_config.pipeline.fps, app_config.devices.get(next_feed))
            );

            // The inner loop ends at shutdown (the thread is done) or when
            // the card is lost (the thread goes on, see below).
            let lost = loop {
                // Ticket 10: expire the brief capture-problem line.
                if let Some(until) = problem_clear_at {
                    if std::time::Instant::now() >= until {
                        problem_clear_at = None;
                        publish_capture_problem(&redraw_proxy_holder, None);
                    }
                }
                // Plan T9: a sound retry that is due. It runs only when no
                // command waits — a command that just arrived must win, the
                // same rule as the idle loop's return tries. The pipeline
                // lock is taken here and released again before the picture;
                // nothing else in the loop holds it. The loop never sleeps
                // for a try, and there is no `continue` after one: the
                // picture goes on either way.
                #[cfg(feature = "audio")]
                if let Some(device) = app_config.devices.get(current.feed) {
                    let now = std::time::Instant::now();
                    let due = pending_sound.as_ref().is_some_and(|pending| pending.is_due(now))
                        && feed_switch_rx.is_empty();
                    if due {
                        let result = match audio_pipeline.lock() {
                            Ok(mut audio) => {
                                (sound_retry.restart)(&mut audio, &device.name, card_path(device))
                            }
                            // A poisoned pipeline cannot be restarted;
                            // count it as a failed try so the schedule
                            // keeps moving.
                            Err(_) => Err(core_pipeline::audio::AudioError::NoCaptureDevice(
                                "the audio pipeline is poisoned".to_string(),
                            )),
                        };
                        match result {
                            Ok(()) => {
                                info!("Sound of '{}' found", device.name);
                                pending_sound = None;
                            }
                            Err(e) => match pending_sound.take().and_then(|pending| {
                                pending.failed(&sound_retry.waits, std::time::Instant::now())
                            }) {
                                Some(next) => {
                                    debug!("No sound from '{}' yet: {}", device.name, e);
                                    pending_sound = Some(next);
                                }
                                // Every wait is used: one warning, and no
                                // further tries. When the sound device was
                                // not found, the one shared sentence names
                                // the card and says how to set the name by
                                // hand (plan T9 row N3); other errors keep
                                // this line.
                                None => match core_pipeline::audio::card_sound_not_found_warning(
                                    &device.name, &e,
                                ) {
                                    Some(warning) => warn!("{}", warning),
                                    None => warn!("No sound from '{}': {}", device.name, e),
                                },
                            },
                        }
                    }
                }
                #[cfg(feature = "audio")]
                network_feed::sync_network_audio(
                    current.source.driver.as_ref().and_then(|driver| driver.audio()),
                    &mut network_audio,
                    &audio_pipeline,
                );
                // Handle pending capture commands (non-blocking — check between
                // frames): take the whole batch at once. latest_apply keeps only
                // the newest ApplySources and the Switches sent after it; the
                // apply is handled FIRST, then each surviving switch index runs
                // the existing switch logic against the (possibly new) list.
                let cmds: Vec<windowing::live_apply::CaptureCommand> = feed_switch_rx.try_iter().collect();
                if !cmds.is_empty() {
                    // A start or resume goes to the source that is current
                    // after the batch's switches.
                    let changes: Vec<(String, windowing::VmAction)> = cmds
                        .iter()
                        .filter_map(|cmd| match cmd {
                            CaptureCommand::ChangeVm { vm, action } => Some((vm.clone(), *action)),
                            _ => None,
                        })
                        .collect();
                    let (mut switches, mut apply, retries) = windowing::live_apply::latest_apply(cmds);
                    // The last in-range switch folded into the apply, if any:
                    // it is carried when its feed ends up running (plan T12b
                    // task C); the steps below decide how.
                    let mut folded_switch: Option<(usize, u64)> = None;
                    if let Some((epoch, devices, _active)) = &apply {
                        // A switch sent after the apply targets the NEW list.
                        // The Recreate arm below `continue 'run`s (skipping the
                        // switch loop), so fold the last in-range switch into
                        // the apply's active feed here — otherwise a recreate
                        // drops it.
                        folded_switch =
                            switches.iter().copied().filter(|(i, _)| *i < devices.len()).last();
                        if let Some((last, _seq)) = folded_switch {
                            apply = Some((*epoch, devices.clone(), Some(last)));
                        }
                        // Out-of-range switches target nothing in the new list.
                        switches.clear();
                    }
                    if let Some((epoch, devices, active)) = apply {
                        let step = windowing::live_apply::plan_capture_apply(
                            &app_config.devices,
                            Some(current.feed),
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
                        // A change that restarts or ends the source starts the
                        // loose-cable counting over (plan T8c, row M); one
                        // that leaves the running source alone does not.
                        if !matches!(step, windowing::live_apply::CaptureApply::Retarget(_)) {
                            return_history.clear();
                        }
                        match step {
                            windowing::live_apply::CaptureApply::Retarget(i) => {
                                // The running pipeline is still the right one —
                                // only its index moved. A parked source stays
                                // parked on purpose (login, certificate, another
                                // viewer) unless it says that settings may help.
                                current.feed = i;
                                let retries = current
                                    .source
                                    .driver
                                    .as_ref()
                                    .is_some_and(|driver| driver.retries_after_settings_change());
                                if retries && !current.source.live {
                                    current.parked = use_mock_capture();
                                }
                                // A switch folded into the apply asked for this
                                // feed and the running pipeline is already it:
                                // the number lands now (plan T12b task C).
                                if let Some((feed, seq)) = folded_switch {
                                    if feed == i {
                                        done_switch_seq =
                                            carried_switch_seq(done_switch_seq, seq, SwitchOutcome::Switched);
                                    }
                                }
                            }
                            windowing::live_apply::CaptureApply::Recreate(i) => {
                                // Start over from the top of 'run. The old
                                // capture holds the same device and must be gone
                                // before it is opened again; its session ends
                                // first.
                                next_feed = i;
                                current.source.driver = None;
                                // Its sound too, before the new source registers
                                // under the same name.
                                #[cfg(feature = "audio")]
                                network_feed::sync_network_audio(None, &mut network_audio, &audio_pipeline);
                                // A folded switch is carried when the source reopens
                                // on the feed it asked for (plan T12b task C).
                                if let Some((feed, seq)) = folded_switch {
                                    if feed == i {
                                        pending_switch = Some((feed, seq));
                                    }
                                }
                                need_start = false;
                                continue 'run;
                            }
                            windowing::live_apply::CaptureApply::Idle => {
                                // Empty list: the idle state takes over.
                                current.source.driver = None;
                                publish_no_source(
                                    &redraw_proxy_holder,
                                    #[cfg(feature = "audio")]
                                    &mut network_audio,
                                    #[cfg(feature = "audio")]
                                    &audio_pipeline,
                                );
                                need_start = true;
                                continue 'run;
                            }
                        }
                    }
                    // Switches that survived latest_apply (sent after the kept
                    // ApplySources) run against the new list. Only the switch
                    // actually attempted reports its seq on a rejection.
                    for (new_feed, seq) in switches {
                        let Some(device) = app_config.devices.get(new_feed) else {
                            // Out of range: the switch targets nothing (T12b task C).
                            done_switch_seq =
                                carried_switch_seq(done_switch_seq, seq, SwitchOutcome::OutOfRange);
                            continue;
                        };
                        // Choosing the current source again does nothing, except
                        // for a network source without a session: that starts
                        // over, also when it was parked.
                        let restarts = !device.caps().local_device && !current.source.live;
                        if new_feed == current.feed && !restarts {
                            // The picture is of the source the switch asked for
                            // (plan T12b task C).
                            done_switch_seq =
                                carried_switch_seq(done_switch_seq, seq, SwitchOutcome::NoOp);
                            continue;
                        }
                        if let Err(rej) = switch_capture_for_feed(
                            &app_config,
                            new_feed,
                            seq,
                            current_epoch,
                            &mut current,
                            &app_overrides,
                            &shared,
                            #[cfg(feature = "audio")]
                            &audio_pipeline,
                            #[cfg(feature = "audio")]
                            &mut sound_retry,
                            #[cfg(feature = "audio")]
                            &mut pending_sound,
                        ) {
                            error!(
                                "Failed to switch to feed {}: {} — capture still on feed {} (rejection seq {}, epoch {})",
                                new_feed, rej.reason, rej.active, rej.seq, rej.epoch
                            );
                            // The old source keeps playing, so the reason is
                            // shown only briefly. The switch was not carried
                            // out: its number does not land (plan T12b task C).
                            publish_capture_problem(&redraw_proxy_holder, Some(rej.reason));
                            problem_clear_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
                        } else {
                            // The source now running is the one the switch asked
                            // for (plan T12b task C).
                            done_switch_seq =
                                carried_switch_seq(done_switch_seq, seq, SwitchOutcome::Switched);
                            // Another source chosen by hand starts the
                            // loose-cable counting over (plan T8c, row M).
                            return_history.clear();
                        }
                    }
                    for (vm, action) in changes {
                        if let Some(driver) = &mut current.source.driver {
                            driver.change_vm(&vm, action);
                        }
                    }
                    // A password was saved. That changes nothing in the source
                    // list, so the current source has to be woken here if the
                    // password is its own.
                    for (id, name) in retries {
                        let Some(device) = app_config.devices.get_mut(current.feed) else {
                            continue;
                        };
                        if !driver_feed::password_saved_restarts(
                            device.caps().saved_password,
                            (device.id.as_deref(), &device.name),
                            (&id, &name),
                        ) {
                            continue;
                        }
                        // The first save has only just given the source its id,
                        // and the password is stored under it.
                        device.id = Some(id);
                        current.parked = false;
                        current.backoff.reset();
                        if current.source.live {
                            // Not interrupted. It may be failing its login with
                            // the old password right now, though.
                            if let Some(driver) = &mut current.source.driver {
                                driver.password_saved();
                            }
                        } else {
                            // A fresh driver: the user asked for a new start.
                            current.source.driver = (shared.driver_for)(device);
                            info!("Password saved for feed {} — un-parking and retrying", current.feed);
                        }
                    }
                }

                // Apps picked in the menu. A pick is remembered per source, in
                // memory only, until the next one.
                while let Ok(app_title) = app_switch_rx.try_recv() {
                    let Some(device) = app_config.devices.get(current.feed) else {
                        continue;
                    };
                    let driver = match &mut current.source.driver {
                        Some(driver) if device.caps().app_list => driver,
                        _ => {
                            debug!("App menu: ignoring pick '{}' — feed {} has no apps", app_title, current.feed);
                            continue;
                        }
                    };
                    info!("Feed {} app switch requested: '{}'", current.feed, app_title);
                    current.parked = use_mock_capture();
                    current.backoff.reset();
                    app_overrides.insert(device.name.clone(), app_title.clone());
                    publish_network_status(&redraw_proxy_holder, Some(NetworkFeedStatus::Connecting));
                    driver.cancel_app();
                    let ctx = OpenContext {
                        config: &app_config,
                        index: current.feed,
                        input: &input_registry,
                        app: Some(&app_title),
                    };
                    match open_session(driver.as_mut(), &ctx, &shared) {
                        Ok((capture, streams)) => {
                            current.session_opened(capture, streams);
                            info!("Feed {} switched to app '{}'", current.feed, app_title);
                        }
                        Err(action) => {
                            error!(
                                "Feed {}: app switch to '{}' failed: {}",
                                current.feed, app_title, action.status().display()
                            );
                            // The app list stays: the user must be able to pick
                            // another one while the retries below run. Such a
                            // failure usually passes, because the host is busy
                            // closing the old app.
                            let idle = shared.idle_capture(driver.fps(&ctx));
                            current.session_gone(idle);
                            publish_network_status(&redraw_proxy_holder, Some(action.status().clone()));
                        }
                    }
                }

                // A network source without a session opens again by itself,
                // unless it was parked. Waiting commands go first.
                if !current.source.live
                    && !current.parked
                    && feed_switch_rx.is_empty()
                    && !shutdown.load(Ordering::Relaxed)
                {
                    if let Some(driver) = &mut current.source.driver {
                        let retry = Retry {
                            shutdown: &shutdown,
                            commands: &feed_switch_rx,
                            app_picks: &app_switch_rx,
                            backoff: &mut current.backoff,
                        };
                        match reconnect(driver.as_mut(), &app_config, current.feed, &mut app_overrides, &shared, retry) {
                            Some((capture, streams)) => {
                                current.session_opened(capture, streams);
                                info!("Capture reinitialized for feed {} after reconnect", current.feed);
                            }
                            // A waiting command only interrupts the retries: when
                            // it is a switch that then fails, they must go on.
                            None => current.parked = feed_switch_rx.is_empty(),
                        }
                    }
                }

                // Check shutdown flag each iteration — exit within ~1/fps of signal
                if shutdown.load(Ordering::Relaxed) {
                    info!("Capture thread: shutdown requested, exiting");
                    break false;
                }

                let frame_start = std::time::Instant::now();

                // Phase A: Capture + split planes
                let t_phase_a = std::time::Instant::now();
                match core_pipeline::capture_and_split_planes(&mut current.source.claimed.capture) {
                    Ok(CaptureOutcome::Frame(width, height, y_plane, uv_plane)) => {
                        capture_count += 1;
                        // A successful frame clears the consecutive-error budget.
                        // Without this, `errors` accumulated over the whole thread
                        // lifetime and the >10 check below killed the thread after
                        // 11 cumulative (not consecutive) errors.
                        current.errors = 0;

                        if current.source.live {
                            if !std::mem::replace(&mut current.source.streaming_shown, true) {
                                publish_network_status(&redraw_proxy_holder, Some(NetworkFeedStatus::Streaming));
                            }
                            // Not frame_start: the read may have waited for the picture.
                            let now = std::time::Instant::now();
                            let news = current.source.driver.as_mut().map(|driver| driver.on_frame(now));
                            current.take_news(news.unwrap_or_default(), &redraw_proxy_holder);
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
                            switch_seq: done_switch_seq,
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
                        send_to_window(&redraw_proxy_holder, windowing::WindowCommand::RedrawRequested);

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
                        // The source answered: errors only count in a row.
                        current.errors = 0;
                        debug!(
                            "Capture thread: no frame available (no signal?), retrying ({} captures, {} sent)",
                            capture_count, send_count
                        );
                        if current.source.live {
                            let now = std::time::Instant::now();
                            let news = current.source.driver.as_mut().map(|driver| driver.on_idle(now));
                            current.take_news(news.unwrap_or_default(), &redraw_proxy_holder);
                        }
                        // Real V4L2 devices already block ~1s inside dqbuf before
                        // reporting no frame; this short sleep only prevents a busy
                        // spin on sources that return no frame immediately.
                        // Providers that wait for data themselves (network
                        // sources, `waits_for_frames`) already pace their own
                        // reads — sleeping on top would only add latency, so
                        // skip it (E09-REQ-02). A card without signal keeps the
                        // sleep as before (INV-4).
                        current.next_due = None;
                        if let Some(sleep) = idle_sleep_after_no_frame(current.source.claimed.capture.waits_for_frames()) {
                            std::thread::sleep(sleep);
                        }
                        continue;
                    }
                    Ok(CaptureOutcome::EndOfStream) if current.source.live => {
                        // The session ended (host restarted, network gone, login
                        // refused). The thread goes on: the driver says whether
                        // to park, and otherwise the next pass opens it again.
                        end_session(
                            &mut current,
                            &app_config,
                            &input_registry,
                            &redraw_proxy_holder,
                            &shared,
                        );
                        continue;
                    }
                    Ok(CaptureOutcome::EndOfStream) => {
                        // No session to end: the stream is over like a lost
                        // card's, and the lost path below says so.
                        break true;
                    }
                    Err(e) => {
                        current.errors += 1;
                        error!("CaptureThread ERROR (#{}): {}", current.errors, e);
                        if current.errors > 10 {
                            if current.source.live && current.source.driver.is_some() {
                                // A network source that will not stream: end
                                // its session and let the usual retries run.
                                warn!("Too many consecutive errors, ending the session");
                                end_session(
                                    &mut current,
                                    &app_config,
                                    &input_registry,
                                    &redraw_proxy_holder,
                                    &shared,
                                );
                                continue;
                            }
                            // The card is gone.
                            break true;
                        }
                        // Brief pause before retry to avoid busy-looping on persistent errors.
                        // The frame-rate limit starts anew: this pause is nothing to make up for.
                        current.next_due = None;
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }

                // Asked every time: the source on screen or its settings may have changed.
                let limit = frame_rate_limit(app_config.pipeline.fps, app_config.devices.get(current.feed));
                let frame_interval = Duration::from_secs_f64(1.0 / limit as f64);
                let elapsed = frame_start.elapsed();
                if capture_count % 60 == 0 {
                    debug!("CaptureLoop: frame {} took {:.2}ms (target {:.2}ms)", capture_count, elapsed.as_secs_f64() * 1000.0, frame_interval.as_secs_f64() * 1000.0);
                }
                let (wait, next_due) = pace(current.next_due, Instant::now(), pacing_interval(frame_interval));
                current.next_due = Some(next_due);
                if !wait.is_zero() {
                    std::thread::sleep(wait);
                }
            };

            if !lost {
                info!(
                    "Capture thread exiting: {} captures, {} sent, {} errors",
                    capture_count, send_count, current.errors
                );
                // Only shutdown ends the thread here; a lost card and a live
                // apply going idle use `continue 'run` instead.
                return;
            }
            // The card is lost: exactly what a failed start does — the
            // message stays until the next attempt, the picture is marked
            // stopped, and the thread waits for a command that can start a
            // source. `continue 'run` drops `current`: the capture closes
            // before its claim is freed.
            // A lost card: the overlay text and the watch action go together.
            // A card past its return limit (a loose cable, plan T8c row L) is
            // left lost — the watch is cleared and the line says the cable;
            // only a choice by hand brings it back. Otherwise a local card
            // with a path is watched: when it comes back, the idle loop opens
            // it again by itself (plan T8c). `next_feed` may be an older index
            // than the lost feed until this sets it.
            #[cfg(target_os = "linux")]
            let text = {
                let mut text = lost_card_text(app_config.devices.get(current.feed));
                if let Some(device) = app_config.devices.get(current.feed) {
                    if watchable_card(device) {
                        if return_history.reached(Instant::now()) {
                            card_return.watch.clear();
                            text = keeps_disconnecting(&device.name);
                        } else if let Some(path) = card_path(device) {
                            card_return.watch.watch(path, current.node);
                        }
                    }
                }
                text
            };
            #[cfg(not(target_os = "linux"))]
            let text = lost_card_text(app_config.devices.get(current.feed));
            warn!("Feed {}: {}", current.feed, text);
            next_feed = current.feed;
            publish_capture_problem(&redraw_proxy_holder, Some(text));
            #[cfg(feature = "audio")]
            if let Some(device) = app_config.devices.get(current.feed) {
                if let Ok(mut audio) = audio_pipeline.lock() {
                    audio.stop_capture(&device.name);
                }
            }
            publish_no_source(
                &redraw_proxy_holder,
                #[cfg(feature = "audio")]
                &mut network_audio,
                #[cfg(feature = "audio")]
                &audio_pipeline,
            );
            need_start = true;
            continue 'run;
        } // 'run
    })
}

#[cfg(test)]
mod tests {
    use std::env;

    use super::*;
    use crate::test_support::{self, TestLoop};

    // Story 5.5: feed names and kinds handed to the overlay's feeds list.
    #[test]
    fn feed_info_tells_capture_cards_from_network_hosts() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("config.yaml");
        std::fs::write(
            &path,
            "devices:\n  - name: Card\n    by_id: /dev/v4l/by-id/usb-card\n  - name: Host\n    gamestream:\n      host: 10.0.0.9\n      codec: hevc\n  - name: Auto\n    gamestream:\n      host: 10.0.0.10\n      port: 48989\n",
        )
        .unwrap();
        let config = device_manager::load_config(path.to_str().unwrap()).unwrap();
        let feeds: Vec<_> = config.devices.iter().map(feed_info).collect();
        let network = |host: &str, port, codec: Option<&str>| windowing::FeedKind::Network {
            address: Some((host.to_string(), port)),
            codec: codec.map(str::to_string),
        };
        assert_eq!(feeds[0].name, "Card");
        assert_eq!(feeds[0].kind, windowing::FeedKind::Capture);
        assert_eq!(feeds[1].kind, network("10.0.0.9", 47989, Some("HEVC")));
        assert_eq!(feeds[2].kind, network("10.0.0.10", 48989, None));
    }

    #[test]
    fn test_create_capture_no_devices_uses_mock() {
        // Same as above — mock flag is the mechanism, not device count.
        env::set_var("POUNCELOT_MOCK", "1");
        assert_eq!(use_mock_capture(), true);
        env::remove_var("POUNCELOT_MOCK");
    }

    /// E09-REQ-19: window busy — the channel is full with A, then B is
    /// sent. The receiver gets B (the newest picture wins), the drop
    /// counter goes up by one, and the swap completes — a single producer
    /// means the send never blocks and never spins.
    #[test]
    fn test_latest_frame_sender_replaces_unread_frame() {
        let (tx, rx) = crossbeam::channel::bounded::<windowing::IncomingFrame>(1);
        let sender = LatestFrameSender::new(tx, rx.clone());

        let frame_a = windowing::IncomingFrame {
            width: 2,
            height: 2,
            y_plane: vec![1; 16],
            uv_plane: vec![],
            switch_seq: 0,
        };
        let frame_b = windowing::IncomingFrame {
            width: 2,
            height: 2,
            y_plane: vec![2; 16],
            uv_plane: vec![],
            switch_seq: 0,
        };

        // Channel empty: the first send lands, nothing dropped.
        assert_eq!(sender.send(frame_a.clone()), 0);
        let got = rx.try_recv().unwrap();
        assert_eq!((got.width, got.height), (2, 2));
        assert_eq!(got.y_plane, vec![1; 16]);

        // The window is busy again: fill the channel with A.
        assert_eq!(sender.send(frame_a.clone()), 0);

        // Send B: the channel is full, so B swaps the unread A out — the
        // drop counter goes up by one and the receiver gets B.
        assert_eq!(sender.send(frame_b.clone()), 1);
        let got = rx.try_recv().unwrap();
        assert_eq!((got.width, got.height), (2, 2));
        assert_eq!(got.y_plane, vec![2; 16], "the newest frame must win");

        // The swap ended — the channel is empty again.
        assert!(rx.try_recv().is_err());
    }

    /// The capture loop's idle-sleep decision after a `NoFrameYet` outcome,
    /// isolated from the loop so both matrix rows are testable:
    /// - E09-REQ-02: a provider that waits for data itself (`waits_for_frames`
    ///   true) paces its own reads, so the loop adds no sleep.
    /// - INV-4: a source that reports no frame immediately (a signal-less
    ///   capture card) keeps the 100 ms sleep to avoid a busy spin.
    #[test]
    fn test_idle_sleep_after_no_frame_skips_for_waiting_providers() {
        assert_eq!(
            idle_sleep_after_no_frame(true),
            None,
            "a provider that waits for data itself must not add an idle sleep"
        );
        assert_eq!(
            idle_sleep_after_no_frame(false),
            Some(Duration::from_millis(100)),
            "a source that reports no frame immediately keeps the 100 ms sleep"
        );
    }

    // Plan T12b task C: the switch number the frames carry. A switch is
    // carried out when the source now running (or starting) is the one it
    // asked for; the number never goes down.

    #[test]
    fn carried_switch_seq_a_switched_switch_moves_the_number_up() {
        assert_eq!(carried_switch_seq(0, 7, SwitchOutcome::Switched), 7);
        assert_eq!(carried_switch_seq(7, 9, SwitchOutcome::Switched), 9);
    }

    #[test]
    fn carried_switch_seq_picking_the_live_source_again_counts() {
        assert_eq!(carried_switch_seq(3, 9, SwitchOutcome::NoOp), 9);
    }

    #[test]
    fn carried_switch_seq_a_rejected_switch_keeps_the_old_number() {
        assert_eq!(carried_switch_seq(7, 9, SwitchOutcome::Rejected), 7);
    }

    #[test]
    fn carried_switch_seq_an_out_of_range_switch_keeps_the_old_number() {
        assert_eq!(carried_switch_seq(7, 9, SwitchOutcome::OutOfRange), 7);
    }

    #[test]
    fn carried_switch_seq_the_number_never_goes_down() {
        assert_eq!(carried_switch_seq(9, 3, SwitchOutcome::Switched), 9);
        assert_eq!(carried_switch_seq(9, 3, SwitchOutcome::NoOp), 9);
    }

    #[test]
    fn wait_for_window_ends_with_the_window_or_the_app() {
        let holder = Arc::new(Mutex::new(None));
        let (done_tx, done_rx) = crossbeam::channel::bounded(1);
        let thread_holder = Arc::clone(&holder);
        let waiter = std::thread::spawn(move || {
            super::wait_for_window(&thread_holder, &AtomicBool::new(false));
            done_tx.send(()).unwrap();
        });
        assert!(done_rx.recv_timeout(Duration::from_millis(50)).is_err(), "no window yet");
        *holder.lock().unwrap() = Some(());
        done_rx.recv_timeout(Duration::from_secs(5)).expect("the window is there");
        waiter.join().unwrap();

        let started = std::time::Instant::now();
        super::wait_for_window::<()>(&Mutex::new(None), &AtomicBool::new(true));
        assert!(started.elapsed() < Duration::from_secs(5), "ends with the app");
    }

    /// Spawn a capture thread (mock capture) wired to fresh channels.
    /// The caller must set POUNCELOT_MOCK before calling and reset it after.
    /// Returns (join handle, command sender, frame receiver, shutdown flag).
    fn spawn_mock_capture_thread(
        devices: Vec<device_manager::ConfigDevice>,
        initial_feed: usize,
    ) -> (
        std::thread::JoinHandle<()>,
        crossbeam::channel::Sender<windowing::live_apply::CaptureCommand>,
        crossbeam::channel::Receiver<windowing::IncomingFrame>,
        Arc<AtomicBool>,
    ) {
        let config = device_manager::AppConfig { devices, ..Default::default() };
        let running = TestLoop::start(config, initial_feed);
        (running.thread, running.commands, running.frames, running.stop.disarm())
    }

    #[test]
    fn test_capture_thread_idle_until_apply_sources() {
        // A thread started with no sources must idle without frames, then
        // come alive when an ApplySources command supplies a source list.
        env::set_var("POUNCELOT_MOCK", "1");

        let (handle, cmd_tx, frame_rx, shutdown) = spawn_mock_capture_thread(vec![], 0);

        // No frames while idle.
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            frame_rx.try_recv().is_err(),
            "idle capture thread must not send frames"
        );

        // Apply a single source: the thread must leave the idle state and
        // start delivering frames.
        let device = device_manager::ConfigDevice::with_defaults("Mock", "/dev/v4l/by-id/mock-0");
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::ApplySources {
                epoch: 1,
                devices: vec![device],
                active: Some(0),
            })
            .unwrap();

        assert!(
            frame_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "capture thread must produce frames after ApplySources"
        );

        shutdown.store(true, Ordering::Relaxed);
        let result = handle.join();
        assert!(result.is_ok(), "Capture thread should exit cleanly on shutdown");

        env::remove_var("POUNCELOT_MOCK");
    }

    #[test]
    fn test_capture_thread_live_source_list_changes() {
        // Live source-list changes: removing an inactive device keeps frames
        // flowing; emptying the list stops them; shutdown still joins cleanly.
        env::set_var("POUNCELOT_MOCK", "1");

        let devices = vec![
            device_manager::ConfigDevice::with_defaults("Mock A", "/dev/v4l/by-id/mock-a"),
            device_manager::ConfigDevice::with_defaults("Mock B", "/dev/v4l/by-id/mock-b"),
        ];
        let (handle, cmd_tx, frame_rx, shutdown) = spawn_mock_capture_thread(devices, 0);

        // Frames flow on the initial feed.
        assert!(
            frame_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "frames should flow with two devices configured"
        );

        // Remove device 1 while the active feed stays 0: the running capture
        // is retargeted, frames keep flowing.
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::ApplySources {
                epoch: 2,
                devices: vec![device_manager::ConfigDevice::with_defaults(
                    "Mock A",
                    "/dev/v4l/by-id/mock-a",
                )],
                active: Some(0),
            })
            .unwrap();
        // Let the thread process the apply, drain what is in flight, then
        // require fresh frames.
        std::thread::sleep(Duration::from_millis(200));
        while frame_rx.try_recv().is_ok() {}
        assert!(
            frame_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "frames should keep flowing after removing the inactive device"
        );

        // Empty the list: frames must stop.
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::ApplySources {
                epoch: 3,
                devices: vec![],
                active: None,
            })
            .unwrap();
        // Give the thread time to process the apply and drop the capture,
        // drain whatever is still in flight, then require silence.
        std::thread::sleep(Duration::from_millis(300));
        while frame_rx.try_recv().is_ok() {}
        assert!(
            frame_rx.recv_timeout(Duration::from_millis(500)).is_err(),
            "frames must stop after the source list is emptied"
        );

        shutdown.store(true, Ordering::Relaxed);
        let result = handle.join();
        assert!(result.is_ok(), "Capture thread should exit cleanly on shutdown");

        env::remove_var("POUNCELOT_MOCK");
    }

    #[test]
    fn test_capture_thread_recreate_on_pipeline_change() {
        // Changing the active device's target_resolution forces a Recreate:
        // the old capture is dropped and a fresh one opens from the top of
        // 'run, so frames keep arriving. With mock capture there is no EBUSY,
        // but this proves the continue-'run restart path works.
        env::set_var("POUNCELOT_MOCK", "1");

        let devices = vec![device_manager::ConfigDevice::with_defaults(
            "Mock",
            "/dev/v4l/by-id/mock-0",
        )];
        let (handle, cmd_tx, frame_rx, shutdown) = spawn_mock_capture_thread(devices, 0);

        // Frames flow on the initial feed.
        assert!(
            frame_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "frames should flow initially"
        );

        // Apply a change to the active device's resolution: this forces a
        // Recreate (same_pipeline_config returns false when target_resolution
        // differs). The old capture must be dropped and a new one opened.
        let mut changed = device_manager::ConfigDevice::with_defaults(
            "Mock",
            "/dev/v4l/by-id/mock-0",
        );
        changed.target_resolution = Some(pouncelot_config::TargetResolution {
            width: 1280,
            height: 720,
        });
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::ApplySources {
                epoch: 2,
                devices: vec![changed],
                active: Some(0),
            })
            .unwrap();
        // Let the thread process the apply, drop the old capture, and open a
        // fresh one, then drain what is in flight and require new frames.
        std::thread::sleep(Duration::from_millis(300));
        while frame_rx.try_recv().is_ok() {}
        assert!(
            frame_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "frames should keep flowing after a Recreate (pipeline change)"
        );

        shutdown.store(true, Ordering::Relaxed);
        let result = handle.join();
        assert!(result.is_ok(), "Capture thread should exit cleanly on shutdown");

        env::remove_var("POUNCELOT_MOCK");
    }

    #[test]
    fn test_capture_thread_idle_batch_switch_and_apply() {
        // An idle thread receiving [Switch(5), ApplySources{1 device,
        // active Some(0)}] in one batch must honour the apply (switch 5 is
        // out of range for the new 1-device list) and start delivering frames.
        env::set_var("POUNCELOT_MOCK", "1");

        let (handle, cmd_tx, frame_rx, shutdown) = spawn_mock_capture_thread(vec![], 0);

        // No frames while idle.
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            frame_rx.try_recv().is_err(),
            "idle capture thread must not send frames"
        );

        // Send a batch: Switch(5) then ApplySources with 1 device. The switch
        // is out of range for the new list, so the apply's active (Some(0))
        // wins. The thread must leave the idle state and start delivering.
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::Switch { feed: 5, seq: 1 })
            .unwrap();
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::ApplySources {
                epoch: 1,
                devices: vec![device_manager::ConfigDevice::with_defaults(
                    "Mock",
                    "/dev/v4l/by-id/mock-0",
                )],
                active: Some(0),
            })
            .unwrap();

        assert!(
            frame_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "capture thread must produce frames after idle batch with Switch + ApplySources"
        );

        shutdown.store(true, Ordering::Relaxed);
        let result = handle.join();
        assert!(result.is_ok(), "Capture thread should exit cleanly on shutdown");

        env::remove_var("POUNCELOT_MOCK");
    }

    /// Receive frames until one carries at least `seq`, or give up after a
    /// few seconds. The number only ever moves up, so a frame at or above
    /// the target is the proof the switch was carried out.
    fn recv_until_switch_seq(
        frame_rx: &crossbeam::channel::Receiver<windowing::IncomingFrame>,
        seq: u64,
    ) -> windowing::IncomingFrame {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "no frame with switch_seq {seq} arrived within the deadline"
            );
            match frame_rx.recv_timeout(remaining.min(Duration::from_millis(100))) {
                Ok(frame) if frame.switch_seq >= seq => return frame,
                Ok(_) => {}
                Err(crossbeam::channel::RecvTimeoutError::Disconnected) => {
                    panic!("the capture thread disconnected before a frame with switch_seq {seq} arrived");
                }
                Err(crossbeam::channel::RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// Plan T12b task C: frames carry the newest carried-out switch number.
    /// A switch to another source moves it up; picking the source already
    /// running again (the no-op) moves it up too; switching back moves it
    /// up again.
    #[test]
    fn test_frames_carry_the_switch_number() {
        env::set_var("POUNCELOT_MOCK", "1");

        let devices = vec![
            device_manager::ConfigDevice::with_defaults("Mock A", "/dev/v4l/by-id/mock-a"),
            device_manager::ConfigDevice::with_defaults("Mock B", "/dev/v4l/by-id/mock-b"),
        ];
        let (handle, cmd_tx, frame_rx, shutdown) = spawn_mock_capture_thread(devices, 0);

        // Drain what is in flight, then switch to feed 1: the frames from
        // now on carry the switch's seq.
        while frame_rx.try_recv().is_ok() {}
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::Switch { feed: 1, seq: 7 })
            .unwrap();
        recv_until_switch_seq(&frame_rx, 7);

        // Pick the source already running again (feed 1, live mock session):
        // a no-op, but the picture is of the source the switch asked for.
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::Switch { feed: 1, seq: 9 })
            .unwrap();
        recv_until_switch_seq(&frame_rx, 9);

        // Switch back to feed 0: the number moves up again.
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::Switch { feed: 0, seq: 11 })
            .unwrap();
        recv_until_switch_seq(&frame_rx, 11);

        shutdown.store(true, Ordering::Relaxed);
        let result = handle.join();
        assert!(result.is_ok(), "Capture thread should exit cleanly on shutdown");

        env::remove_var("POUNCELOT_MOCK");
    }

    /// The number of a switch also lands on the frames when the switch comes
    /// right after a new source list (plan T12b task C).
    #[test]
    fn test_switch_number_survives_an_apply_beside_it() {
        env::set_var("POUNCELOT_MOCK", "1");

        let devices = vec![
            device_manager::ConfigDevice::with_defaults("Mock A", "/dev/v4l/by-id/mock-a"),
            device_manager::ConfigDevice::with_defaults("Mock B", "/dev/v4l/by-id/mock-b"),
        ];
        let (handle, cmd_tx, frame_rx, shutdown) = spawn_mock_capture_thread(devices.clone(), 0);

        cmd_tx
            .send(windowing::live_apply::CaptureCommand::ApplySources {
                epoch: 1,
                devices,
                active: Some(0),
            })
            .unwrap();
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::Switch { feed: 1, seq: 15 })
            .unwrap();
        recv_until_switch_seq(&frame_rx, 15);

        shutdown.store(true, Ordering::Relaxed);
        assert!(handle.join().is_ok());
        env::remove_var("POUNCELOT_MOCK");
    }

    // ---------------------------------------------------------------------------
    // Ticket 10: device claims. A source path already claimed by another copy
    // (simulated with a second fd in this process — flock is per open file
    // description) must block the open with the Busy text before any V4L2 open
    // happens, so these tests never touch real hardware.
    // ---------------------------------------------------------------------------

    // Linux only: elsewhere the lock would land in the real settings folder.
    #[cfg(target_os = "linux")]
    #[test]
    fn test_pre_held_claim_makes_startup_busy() {
        let claimed_path =
            format!("/dev/v4l/by-id/usb-claim-test-startup-{}", std::process::id());
        let held = device_manager::claims::try_claim(&claimed_path).expect("hold the test claim");

        let mut config = device_manager::AppConfig::default();
        config.devices.push(device_manager::ConfigDevice::with_defaults("Claimed card", &claimed_path));

        let mut current = None;
        let result = test_support::with_shared(&test_support::no_window(), &InputRegistry::new(), |shared| {
            create_capture_for_feed(&config, 0, &mut current, &Default::default(), shared)
        });
        drop(held);

        // The startup Err path turns this into idle + the overlay problem line;
        // the exact text is the contract with the overlay.
        match result {
            Err(err) => {
                assert!(err.in_use, "the claim's Busy error says the card is in use");
                assert_eq!(err.text, "Claimed card is in use in another Pouncelot window");
            }
            Ok(_) => panic!("a claimed source must never open"),
        }
    }

    // Linux only: elsewhere the lock would land in the real settings folder.
    #[cfg(target_os = "linux")]
    #[test]
    fn test_switch_to_claimed_feed_keeps_old_feed() {
        let claimed_path =
            format!("/dev/v4l/by-id/usb-claim-test-switch-{}", std::process::id());
        let held = device_manager::claims::try_claim(&claimed_path).expect("hold the test claim");

        let mut config = device_manager::AppConfig::default();
        config.devices.push(device_manager::ConfigDevice::with_defaults(
            "Old card",
            "/dev/v4l/by-id/usb-claim-test-old",
        ));
        config.devices.push(device_manager::ConfigDevice::with_defaults("Claimed card", &claimed_path));

        // The old feed is a mock capture; switching to the claimed feed must
        // fail and leave the old capture, its claim slot and the feed index
        // untouched.
        let mut current = Current::new(
            0,
            Opened {
                claimed: ClaimedCapture { capture: VideoCapture::new_mock(10000), claim: None },
                driver: None,
                live: false,
                streaming_shown: false,
                parks: false,
                node: None,
            },
        );
        let window = test_support::no_window();
        #[cfg(feature = "audio")]
        let audio_pipeline = Arc::new(Mutex::new(core_pipeline::audio::AudioPipeline::new(
            core_pipeline::audio::AudioConfig::default(),
        )));
        #[cfg(feature = "audio")]
        let mut sound_retry = test_support::test_sound_retry();
        #[cfg(feature = "audio")]
        let mut pending_sound: Option<PendingSound> = None;
        let result = test_support::with_shared(&window, &InputRegistry::new(), |shared| {
            switch_capture_for_feed(
                &config,
                1,
                42, // switch_seq
                7,  // capture_epoch
                &mut current,
                &Default::default(),
                shared,
                #[cfg(feature = "audio")]
                &audio_pipeline,
                #[cfg(feature = "audio")]
                &mut sound_retry,
                #[cfg(feature = "audio")]
                &mut pending_sound,
            )
        });
        drop(held);

        let rej = result.unwrap_err();
        assert_eq!(rej.reason, "Claimed card is in use in another Pouncelot window");
        // The rejection carries the seq and epoch of the FAILED switch and the
        // feed the capture is still on, so the window can ignore superseded
        // rejections (review fix).
        assert_eq!(rej.seq, 42);
        assert_eq!(rej.epoch, 7);
        assert_eq!(rej.active, 0);
        // The old feed's status (a missing password, say) was left alone.
        assert!(!sent_to(&window).iter().any(|sent| matches!(sent, Sent::Status(_))));
        // The old feed keeps playing: same index, no claim taken, and the mock
        // capture was never replaced or stopped. (The SwitchRejected event the
        // failure path sends back to the window is a no-op with this None proxy;
        // the window-side restore is covered by the windowing crate's
        // switch_rejected_* tests.)
        assert_eq!(current.feed, 0);
        assert!(current.source.claimed.claim.is_none());
        assert!(matches!(current.source.claimed.capture.next_frame(), Ok(Some(_))));
    }

    // Plan T8c rows L and M: the loose-cable limit counts the automatic
    // returns that worked. The instants are made up (`base + Duration`), so
    // the type never reads the clock and the tests never wait for a second.

    /// Two returns that worked are not the limit.
    #[cfg(target_os = "linux")]
    #[test]
    fn return_limit_two_returns_are_not_enough() {
        let base = Instant::now();
        let mut history = ReturnHistory::default();
        history.record(base);
        history.record(base + Duration::from_secs(1));
        assert!(!history.reached(base + Duration::from_secs(2)));
    }

    /// Three returns within the window are the limit.
    #[cfg(target_os = "linux")]
    #[test]
    fn return_limit_three_returns_within_the_window_are_enough() {
        let base = Instant::now();
        let mut history = ReturnHistory::default();
        history.record(base);
        history.record(base + Duration::from_secs(1));
        history.record(base + Duration::from_secs(2));
        assert!(history.reached(base + Duration::from_secs(3)));
    }

    /// Once the returns are older than the window, the limit is not reached
    /// any more — the counting starts over.
    #[cfg(target_os = "linux")]
    #[test]
    fn return_limit_returns_older_than_the_window_do_not_count() {
        let base = Instant::now();
        let mut history = ReturnHistory::default();
        history.record(base);
        history.record(base + Duration::from_secs(1));
        history.record(base + Duration::from_secs(2));
        // Inside the window: the limit holds.
        assert!(history.reached(base + Duration::from_secs(3)));
        // Well past the window: all three are older than it, none counts.
        let after = base + CARD_RETURN_WINDOW + Duration::from_secs(10);
        assert!(!history.reached(after));
    }

    /// `clear()` resets the counting, so a choice by hand starts over.
    #[cfg(target_os = "linux")]
    #[test]
    fn return_limit_clear_resets() {
        let base = Instant::now();
        let mut history = ReturnHistory::default();
        history.record(base);
        history.record(base + Duration::from_secs(1));
        history.record(base + Duration::from_secs(2));
        assert!(history.reached(base + Duration::from_secs(3)));
        history.clear();
        assert!(!history.reached(base + Duration::from_secs(3)));
    }

    // Plan T9 rows N8–N12: the sound-retry schedule. The instants are made
    // up (`base + Duration`), so the type never reads the clock and the tests
    // never wait for a second.

    /// The production setup carries the four waits of `SOUND_RETRY_WAITS`.
    #[cfg(feature = "audio")]
    #[test]
    fn sound_retry_production_has_the_four_waits() {
        let retry = SoundRetry::production();
        assert_eq!(retry.waits, SOUND_RETRY_WAITS.to_vec());
    }

    /// After the first try fails, the next try is due after the first wait —
    /// not one millisecond earlier.
    #[cfg(feature = "audio")]
    #[test]
    fn pending_sound_first_wait_is_not_due_one_millisecond_early() {
        let base = Instant::now();
        let waits = SOUND_RETRY_WAITS;
        let pending = PendingSound::start(&waits, base).expect("a first try that failed starts a retry");
        assert!(!pending.is_due(base + Duration::from_millis(500 - 1)));
        assert!(pending.is_due(base + Duration::from_millis(500)));
    }

    /// Every further wait is counted from the try before it: 0.5 s, 1 s, 2 s,
    /// 4 s; the fourth failure uses the last wait and the fifth gives up.
    #[cfg(feature = "audio")]
    #[test]
    fn pending_sound_waits_are_counted_from_the_try_before_and_then_give_up() {
        let base = Instant::now();
        let waits = SOUND_RETRY_WAITS;
        let pending = PendingSound::start(&waits, base).expect("start");
        // Try 2 is due at +0.5 s; after it fails, try 3 at +1 s.
        let after = base + Duration::from_millis(500);
        let pending = pending.failed(&waits, after).expect("not given up yet");
        assert!(!pending.is_due(after + Duration::from_secs(1) - Duration::from_millis(1)));
        assert!(pending.is_due(after + Duration::from_secs(1)));
        // Try 3 fails: try 4 at +2 s; try 4 fails: try 5 at +4 s.
        let after = after + Duration::from_secs(1);
        let pending = pending.failed(&waits, after).expect("not given up yet");
        let after = after + Duration::from_secs(2);
        let pending = pending.failed(&waits, after).expect("not given up yet");
        let after = after + Duration::from_secs(4);
        assert!(pending.is_due(after));
        // The fifth try fails: every wait is used — give up, no further tries.
        assert!(pending.failed(&waits, after).is_none());
    }

    /// An empty list of waits gives up at once: no try is ever scheduled.
    #[cfg(feature = "audio")]
    #[test]
    fn pending_sound_empty_waits_gives_up_at_once() {
        let base = Instant::now();
        assert!(PendingSound::start(&[], base).is_none());
    }
}
