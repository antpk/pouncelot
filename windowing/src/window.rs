/// Window management using winit + wgpu.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam::channel::Receiver;
use crossbeam_channel::Sender as ChannelSender;
use gamestream_client::input::{map_to_video_rect, video_draw_rect};
use log::{debug, error, info, warn};
use winit::{
    application::ApplicationHandler,
    event::{StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    keyboard::{Key, PhysicalKey},
    window::{CursorGrabMode, WindowId},
};

use crate::app_menu::{AppMenuItem, AppMenuState};
use crate::feed_menu::{
    self, Availability, FeedInfo, FeedKind, FeedStatusEvent, FeedTable, ListAction, ListClick,
    ListKind, ListMenu, ListSection, MenuKeys, Pick,
};
use crate::config::{Edge, InputConfig as AppConfig, WindowConfig};
use crate::clipboard::{
    classify_clipboard_chord, system_backend_factory, ClipboardChord, ClipboardReply, ClipboardText,
    ClipboardToken, ClipboardWorker,
};
use crate::cursor_dot::CursorDot;
use crate::network_status::NetworkFeedStatus;
use crate::input::{InputEvent, InputManager, ParsedKey};
use crate::input_sink::{key_text, Ch9329Sink, InputSink, KeyText, SinkError};
use crate::kvm_gesture::{sanitize_hold_seconds, CtrlGestureDetector, Held, HoldGesture, KvmState, LetGo, QuitKey};
use crate::kvm_manager::KvmManager;
use crate::overlay::{BarHits, ErrorState, HoldAction, HoldProgress, Overlay};
use crate::renderer::Renderer;
use crate::settings_panel::{self, ConfirmChoice, PanelAction, PanelKey, Section, SettingsPanel};
use crate::shortcut_inhibit::ShortcutInhibit;
use crate::telemetry::{Stage, TelemetryRecorder};
use crate::trigger_latency::TriggerLatencyTracker;
use crate::window_surface::Acquired;
use crate::DeviceStateRequest;
use pouncelot_config::KvmGesture;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeviceStatus {
    #[default] Active,
    Recovering,
    Lost,
}

impl std::fmt::Display for DeviceStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeviceStatus::Active => write!(f, "Active"),
            DeviceStatus::Recovering => write!(f, "Recovering"),
            DeviceStatus::Lost => write!(f, "Lost"),
        }
    }
}

/// A frame received from the capture thread via the crossbeam channel.
/// For YUYV sources, carries separate Y and UV planes for GPU-side conversion.
/// For non-YUYV sources (mock/ffmpeg), `uv_plane` is empty and `y_plane` contains RGBA data.
#[derive(Clone)]
pub struct IncomingFrame {
    pub width: u32,
    pub height: u32,
    pub y_plane: Vec<u8>,
    pub uv_plane: Vec<u8>,
}

pub enum WindowCommand {
    Frame(IncomingFrame),
    SetDeviceStatus(DeviceStatus),
    /// Network feed status line for the overlay (story 5.1), pushed by the
    /// capture thread. `None` clears it (V4L2 / mock feeds).
    SetNetworkStatus(Option<NetworkFeedStatus>),
    /// App list for the overlay menu (story 5.2), pushed by the capture
    /// thread after a GameStream feed starts. `active: false` (non-GameStream
    /// feed or feed error) clears the cached list and closes the menu.
    SetAppList {
        active: bool,
        apps: Vec<AppMenuItem>,
        current: Option<String>,
    },
    /// Capture-problem line for the overlay (ticket 10), pushed by the
    /// capture thread: why the active source could not start ("… is in use
    /// in another Pouncelot window", "Can't open …: …"). `Some(text)` shows
    /// it centred on the video area; `None` clears it.
    SetCaptureProblem(Option<String>),
    /// The config file changed on disk and the watcher loaded it cleanly
    /// (ticket 12), pushed by the config-watch thread: apply it like a
    /// successful own save and tell the user.
    ConfigChangedOnDisk(Box<pouncelot_config::AppConfig>, device_manager::ConfigFingerprint),
    SwitchFeed(usize),
    /// The capture thread rejected a feed switch (Busy / open failure) and
    /// is still streaming `active` (device index, 0-based), pushed by the
    /// capture thread (ticket 10 review): the window restores its feed state
    /// to that feed instead of leaving it desynced from the running feed.
    /// `seq` is the sequence number the failed switch carried and `epoch`
    /// the source-list epoch the capture thread had applied; a rejection
    /// that is no longer the window's latest switch (or predates the
    /// current epoch) is stale and ignored.
    SwitchRejected { active: usize, seq: u64, epoch: u64 },
    Hide,
    Show,
    RedrawRequested,
    Shutdown,
    /// Take a screenshot of the current frame and save as PNG
    Screenshot(String),
}

/// Capacity of the pending button-mask ring in `WindowManager`: button
/// reports that cannot be sent immediately (channel Full) are queued here
/// in FIFO order instead of collapsing into one. Fixed size — no heap
/// allocation on the winit hot path.
const PENDING_BUTTON_MASK_CAPACITY: usize = 8;

pub struct WindowManager {
    config: WindowConfig,
    window: Option<Arc<winit::window::Window>>,
    renderer: Option<Renderer>,
    overlay: Option<Overlay>,
    input_manager: InputManager,
    latency_tracker: TriggerLatencyTracker,
    device_status: DeviceStatus,
    yuv_color_range: device_manager::YuvColorRange,
    brightness_offset: f32,
    contrast: f32,
    active_feed: usize,
    /// Persists the active feed index to `state.yaml` on every confirmed switch.
    state_saver: Option<crate::state_saver::StateSaver>,
    visible: bool,
    event_loop_proxy: Option<EventLoopProxy<WindowCommand>>,
    /// Receiver for frames from the capture thread.
    frame_receiver: Option<Receiver<IncomingFrame>>,
    device_state_receiver: Option<std::sync::mpsc::Receiver<DeviceStateRequest>>,
    /// Last rendered frame data - persisted so render() can re-draw it when no new frame arrives.
    /// Tuple: (width, height, y_plane, uv_plane). Empty uv_plane signals RGBA fallback path.
    last_frame: Option<(u32, u32, Vec<u8>, Vec<u8>)>,
    /// Atomic counter for frame drops from capture thread - read by render loop to show
    /// instability indicator (yellow border) when drop rate is high.
    drop_counter: Option<Arc<std::sync::atomic::AtomicU64>>,
    /// Sender for feed switch commands to the capture thread.
    feed_switch_tx: Option<crossbeam::channel::Sender<crate::live_apply::CaptureCommand>>,
    /// Monotonic epoch stamped on every `CaptureCommand::ApplySources`; the
    /// capture thread keeps the highest epoch it has seen.
    capture_epoch: u64,
    /// Monotonic counter stamped on every `CaptureCommand::Switch` the
    /// window sends, and advanced on every `ApplySources` too (an apply
    /// supersedes any in-flight switch). A `SwitchRejected` is only
    /// honoured while its `seq` still equals this counter (review fix: a
    /// late rejection must not revert a newer switch).
    switch_seq: u64,
    /// An `ApplySources` command a full capture channel refused. Retried from
    /// `about_to_wait`; `switch_feed` folds its target into this command
    /// instead of overtaking it.
    pending_capture_apply: Option<crate::live_apply::CaptureCommand>,
    /// Number of configured capture devices (for cycling bounds).
    device_count: usize,
    /// Whether the cursor is currently visible.
    cursor_visible: bool,
    /// The see-through pointer shown while controlling a source.
    #[cfg(windows)]
    blank_cursor: Option<winit::window::CustomCursor>,
    /// Time when the cursor was last in an edge zone.
    last_edge_time: Option<Instant>,
    /// Cursor hide timeout - cursor hides after this duration without edge proximity.
    cursor_hide_timeout_ms: u64,
    /// Last known mouse position (for egui event forwarding).
    last_mouse_pos: Option<(f32, f32)>,
    /// Fading dot painted at the pointer position while the system cursor is
    /// hidden (config `input.cursor_dot`), so the pointer stays visible over
    /// the video picture.
    cursor_dot: CursorDot,
    /// Current device/capture card name (shown in OSD info bar).
    device_name: String,
    /// All configured device names indexed by feed number.
    device_names: Vec<String>,
    /// Per-device YUV color matrices — index matches device_names.
    device_matrices: Vec<device_manager::YuvColorMatrix>,
    /// Per-device YUV color ranges — index matches device_names (for range detection comparison).
    device_ranges: Vec<device_manager::YuvColorRange>,
    /// Optional telemetry recorder callback - set by main.rs when telemetry is enabled.
    /// Called before surface_texture.present() to record PipelineEnd timestamps.
    telemetry_recorder: Option<TelemetryRecorder>,
    /// Per-target KVM connection manager (Story F.1).
    /// Manages one CH9329 worker per configured target, keyed by feed index.
    kvm_manager: Option<KvmManager>,
    /// KVM input forwarding support (Story C.1). Legacy: used with single kvm_sender.
    /// Now deprecated — use kvm_manager.active_kvm_state() instead.
    /// KVM forwarding active flag — legacy backing field.
    #[allow(deprecated)]
    kvm_active: bool,
    /// Legacy single input sink, wired by `set_kvm_sender`.
    /// None means KVM forwarding is not wired (backward compatible, deprecated).
    #[allow(deprecated)]
    kvm_sender: Option<Box<dyn InputSink>>,
    /// Last known mouse position in pixels — used to calculate delta for relative movement.
    kvm_last_mouse_pos: Option<(i32, i32)>,
    /// Current tracked mouse button state bitmask (bit 0=left, bit 1=right, bit 2=middle).
    kvm_mouse_buttons: u8,
    /// Button mask the TARGET last accepted, updated on every accepted mouse
    /// report. While a button report is pending retry, motion reports must
    /// carry this OLD delivered mask — not the newer `kvm_mouse_buttons` —
    /// so the target never sees motion with a state it has not accepted yet.
    kvm_delivered_buttons: u8,
    /// Accumulated mouse delta waiting to be sent (coalescing).
    /// Flushed in clamped i8 steps by flush_kvm_mouse while the channel
    /// has headroom for must-deliver commands; remainders carry over.
    kvm_pending_mouse_dx: i32,
    kvm_pending_mouse_dy: i32,
    /// Reused scratch buffer for device state requests drained in about_to_wait.
    /// Avoids a per-tick Vec allocation on the event-loop hot path.
    device_request_scratch: Vec<DeviceStateRequest>,
    /// Must-deliver pending flags for critical commands that must not be dropped.
    /// Set when try_send returns Full; retried on next event or AboutToWait.
    pending_release_all: bool,
    pending_key_release: bool,
    /// Latest ToggleForward value that could not be sent (try_send Full).
    /// Retried first in about_to_wait; latest value wins.
    pending_toggle_forward: Option<bool>,
    /// Fixed-size FIFO of button masks that could not be sent immediately
    /// (try_send Full, or another report still queued): every distinct
    /// button-state change keeps its own report, so a quick press→release
    /// over a saturated channel is never collapsed into one report.
    /// Retried in order in about_to_wait, one entry per successful try_send.
    /// Queue non-empty replaces the old pending_mouse_buttons flag.
    pending_button_masks: [u8; PENDING_BUTTON_MASK_CAPACITY],
    /// Head (oldest entry) index into pending_button_masks.
    pending_button_head: usize,
    /// Number of queued button masks (FIFO length).
    pending_button_len: usize,
    /// Pre-click motion snapshot: when a button report is latched pending
    /// (try_send Full), the coalesced motion that existed at that moment is
    /// moved here. The retry loop delivers this snapshot (with the OLD
    /// delivered mask) BEFORE retrying the button report, so pre-click
    /// motion is never starved by post-click motion accumulating in the
    /// normal bucket. Invariant: non-zero only while a button report is
    /// queued; cleared together with the pending button queue on delivery,
    /// disconnect or reset. Fixed-size — no allocation on the hot path.
    pre_click_motion: (i32, i32),
    /// Scroll-wheel clicks deferred while a mouse button report is pending:
    /// a wheel report sent now would overtake the button report on the
    /// wire. Accumulated (saturating) here and delivered after the button
    /// report goes out. Fixed-size — no allocation on the hot path.
    pending_wheel: i8,
    /// Fractional wheel lines not yet sent as whole lines — touchpad and
    /// fine-wheel smoothing for VNC and SPICE (driver) targets only.
    /// Reset on KVM state change and feed switch.
    wheel_steps: WheelSteps,
    /// ReleaseAll commands that could not be flushed to an OLD target during
    /// a feed switch (its channel was Full). Each entry is that old target's
    /// sender; retried every tick until delivered or the channel disconnects,
    /// so a held key is never left stuck on the old target. Independent of the
    /// current target's pending flags and of kvm_target_unavailable.
    pending_old_target_releases: Vec<Box<dyn InputSink>>,
    /// Set to true when the KVM target is disconnected; stops retrying pending commands.
    kvm_target_unavailable: bool,
    /// Current KVM toggle state (passive ↔ active). Set by the configured
    /// KVM gesture (a hold or the triple-Ctrl press).
    /// Legacy: deprecated, use kvm_manager for per-target state tracking.
    /// KVM toggle state — legacy backing field.
    #[allow(deprecated)]
    kvm_state: KvmState,
    /// Triple-Ctrl gesture detector for toggling KVM state (the
    /// TripleRightCtrl gesture only).
    gesture_detector: CtrlGestureDetector,
    /// Hold-gesture detector (hold Right Ctrl / hold both mouse buttons),
    /// configured from `input.kvm_gesture` and `input.kvm_hold_seconds`.
    /// Polled from the event loop's ~16 ms wake-up.
    hold_gesture: HoldGesture,
    /// Whether the Pouncelot window currently has focus.
    /// The toggle gesture only fires when this is true.
    focused: bool,
    /// Compositor shortcut inhibitor, held while KVM is Active and the window
    /// is focused. Synced on state changes only, never per tick.
    shortcut_inhibit: ShortcutInhibit,
    /// App list of the active GameStream feed (story 5.2), updated by
    /// SetAppList commands from the capture thread.
    app_menu: AppMenuState,
    /// Sender for app-switch requests (app title) to the capture thread.
    app_switch_tx: Option<crossbeam::channel::Sender<String>>,
    /// Configured feeds and their presence/reachability (story 5.5).
    feed_table: FeedTable,
    /// Stop sender of the claims worker (ticket 10) that marks capture feeds
    /// another Pouncelot copy holds while the feeds list is open. Dropping
    /// it ends the worker; the window holds it only while the list is open.
    claims_stop_tx: Option<crossbeam::channel::Sender<()>>,
    /// Which drop-down list is open, if any (story 5.5).
    list_menu: ListMenu,
    /// Cached rows of the open list. Rebuilt only when
    /// `list_sections_dirty` is set by an input change, so steady-state
    /// frames (every video frame is dirty) never re-allocate the rows.
    list_sections_cache: Vec<ListSection>,
    /// Set when something the open list's rows depend on changed: the app
    /// list, the feed table (feeds, presence, reachability), the active
    /// feed, the live network status, or the list opening.
    list_sections_dirty: bool,
    /// Parsed list hotkeys from the input config (defaults F2 and F3).
    menu_keys: MenuKeys,
    /// Configured hotkey names, shown as hints in the top bar.
    feed_menu_key_hint: String,
    app_menu_key_hint: String,
    settings_key_hint: String,
    /// Control gesture and the hold time really used, in seconds, for the
    /// overlay's texts.
    control_gesture: (pouncelot_config::KvmGesture, f64),
    /// Where the last render drew the top bar and its list buttons (points).
    bar_hits: BarHits,
    /// Input events queued for egui (pointer buttons, list scrolling);
    /// drained into raw_input at render, so the Vec's capacity is reused.
    pending_egui_events: Vec<egui::Event>,
    /// Clipboard worker (plan task 4): owns the worker thread so no `arboard`
    /// call ever runs on the winit thread. Kept for the whole run, so a copy
    /// outlives the panel that started it.
    clipboard: ClipboardWorker,
    /// Bumped every time a modal (settings panel or welcome page) opens or
    /// closes; a late clipboard reply from a closed modal is dropped.
    modal_session: u64,
    /// K2/L2: the physical keys whose presses were consumed as clipboard
    /// chords; each one's repeats and its release are swallowed whatever the
    /// modifiers are by then, and several chords may be held at once
    /// (Ctrl+V and Ctrl+C). Cleared on modal close and on window focus loss.
    consumed_chord_keys: Vec<winit::keyboard::KeyCode>,
    /// The egui widget focused after the last `run_ui`; part of the clipboard
    /// paste token, so a paste only lands in the field that asked for it.
    focused_egui_id: Option<egui::Id>,
    /// Full app config, cloned at startup; seeds the settings panel's
    /// working copy. Nothing on the render path reads it.
    full_config: pouncelot_config::AppConfig,
    /// What the process is actually running: `full_config` as loaded, with
    /// each save's live-applied fields merged in but restart-only fields left
    /// at their startup values. Baseline of `live_apply::plan` so restart
    /// reasons stay accurate across several saves.
    running_config: pouncelot_config::AppConfig,
    /// The in-app settings panel (epic 8).
    settings_panel: SettingsPanel,
    /// Config file the panel saves to, and its fingerprint as of the last
    /// load/save (for the "changed on disk" warning). The fingerprint is
    /// shared with the config watcher thread (ticket 12) so it can tell this
    /// window's own saves apart from another window's changes.
    config_path: Option<std::path::PathBuf>,
    config_snapshot: crate::config_watch::KnownFingerprint,
    /// Watcher for config changes made in another window (ticket 12); started
    /// in `run()` once the event-loop proxy exists, stopped on exit.
    config_watcher: Option<crate::config_watch::ConfigWatcher>,
    /// Outcome channel of the running save worker, polled once per tick.
    save_rx: Option<std::sync::mpsc::Receiver<crate::config_save::SaveOutcome>>,
    /// First-run welcome screen (no config file yet).
    welcome: crate::welcome::WelcomeScreen,
    /// By-id of each running source in feed order (fixed at startup).
    running_by_ids: Vec<String>,
    /// Save worker started by the welcome screen's "Save and start".
    welcome_save_rx: Option<std::sync::mpsc::Receiver<crate::config_save::SaveOutcome>>,
    /// Parsed `input.settings_key` (`None` disables the hotkey).
    settings_key: Option<ParsedKey>,
    /// Parsed `input.fullscreen_key`; `None` when an older binding owns it.
    fullscreen_key: Option<ParsedKey>,
    /// Its name for the top bar; empty when there is no key.
    fullscreen_key_hint: String,
    /// A left press on an empty part of the bar, which may become a window drag.
    bar_press: BarPress,
    /// Which of [`EGUI_BUTTONS`] egui was told are down.
    egui_buttons_down: [bool; EGUI_BUTTONS.len()],
    /// Until when a left press is the second click of a double click on the
    /// bar's "Control" (see [`Self::swallow_second_click`]).
    swallow_press_until: Option<Instant>,
    /// Where that click was (physical pixels).
    swallow_press_at: Option<(f32, f32)>,
    /// The next left release belongs to a press the source never got.
    swallow_release: bool,
    /// KVM forwarding was Active when the panel opened and must be restored
    /// when it closes.
    panel_resume_kvm: bool,
    /// Ticket 11: replaces actually spawning a new window when set (tests).
    new_window_spawner: Option<Box<dyn Fn(&str)>>,
}

impl WindowManager {
    pub fn new(config: WindowConfig, input_config: AppConfig, yuv_color_range: device_manager::YuvColorRange, brightness_offset: f32, contrast: f32, device_count: usize) -> Self {
        Self::new_with_toggle_window(config, input_config, yuv_color_range, brightness_offset, contrast, device_count, Duration::from_secs_f64(1.0))
    }

    pub fn new_with_toggle_window(config: WindowConfig, input_config: AppConfig, yuv_color_range: device_manager::YuvColorRange, brightness_offset: f32, contrast: f32, device_count: usize, toggle_window: Duration) -> Self {
        debug!("Creating WindowManager with config: {:?}, input_config: {:?}, yuv_color_range: {:?}, brightness: {}, contrast: {}", config, input_config, yuv_color_range, brightness_offset, contrast);
        // Parse before input_config is moved into the InputManager.
        let menu_keys = MenuKeys::from_names(&input_config.feed_menu_key, &input_config.app_menu_key);
        let settings_key = crate::input::parse_key_name(&input_config.settings_key);
        if settings_key.is_none() {
            warn!("Unrecognized key name '{}' for input.settings_key — hotkey disabled", input_config.settings_key);
        }
        let settings_key_hint = input_config.settings_key.clone();
        let (fullscreen_key, fullscreen_key_hint) = fullscreen_key_and_hint(&input_config);
        let feed_menu_key_hint = input_config.feed_menu_key.clone();
        let app_menu_key_hint = input_config.app_menu_key.clone();
        let control_gesture = (input_config.kvm_gesture, sanitize_hold_seconds(input_config.kvm_hold_seconds));
        let cursor_dot_enabled = input_config.cursor_dot;
        let cursor_dot_in_kvm = input_config.cursor_dot_in_kvm;
        let kvm_gesture = input_config.kvm_gesture;
        let kvm_hold_seconds = input_config.kvm_hold_seconds;
        Self {
            config,
            window: None,
            renderer: None,
            overlay: None,
            input_manager: InputManager::new(crate::input::InputConfig::from_app(input_config)),
            latency_tracker: TriggerLatencyTracker::default(),
            device_status: DeviceStatus::Active,
            yuv_color_range,
            brightness_offset,
            contrast,
            active_feed: 0,
            state_saver: None,
            visible: false,
            event_loop_proxy: None,
            frame_receiver: None,
            device_state_receiver: None,
            device_matrices: Vec::new(),
            device_ranges: Vec::new(),
            last_frame: None,
            drop_counter: None,
            feed_switch_tx: None,
            capture_epoch: 0,
            switch_seq: 0,
            pending_capture_apply: None,
            device_count,
            cursor_visible: true,
            #[cfg(windows)]
            blank_cursor: None,
            last_edge_time: None,
            cursor_hide_timeout_ms: 500,
            last_mouse_pos: None,
            cursor_dot: CursorDot::new(cursor_dot_enabled, cursor_dot_in_kvm),
            device_name: String::new(),
            device_names: Vec::new(),
            telemetry_recorder: None,
            kvm_manager: None,
            kvm_active: false,
            kvm_sender: None,
            kvm_last_mouse_pos: None,
            kvm_mouse_buttons: 0,
            kvm_delivered_buttons: 0,
            kvm_pending_mouse_dx: 0,
            kvm_pending_mouse_dy: 0,
            device_request_scratch: Vec::new(),
            pending_release_all: false,
            pending_key_release: false,
            pending_toggle_forward: None,
            pending_button_masks: [0; PENDING_BUTTON_MASK_CAPACITY],
            pending_button_head: 0,
            pending_button_len: 0,
            pre_click_motion: (0, 0),
            pending_wheel: 0,
            wheel_steps: WheelSteps::default(),
            pending_old_target_releases: Vec::new(),
            kvm_target_unavailable: false,
            kvm_state: KvmState::Passive,
            gesture_detector: CtrlGestureDetector::new(toggle_window),
            hold_gesture: HoldGesture::new(kvm_gesture, kvm_hold_seconds),
            focused: false,
            shortcut_inhibit: ShortcutInhibit::default(),
            app_menu: AppMenuState::default(),
            app_switch_tx: None,
            new_window_spawner: None,
            feed_table: FeedTable::default(),
            claims_stop_tx: None,
            list_menu: ListMenu::default(),
            list_sections_cache: Vec::new(),
            list_sections_dirty: false,
            menu_keys,
            feed_menu_key_hint,
            app_menu_key_hint,
            settings_key_hint,
            control_gesture,
            bar_hits: BarHits::default(),
            pending_egui_events: Vec::new(),
            clipboard: ClipboardWorker::new(system_backend_factory()),
            modal_session: 0,
            consumed_chord_keys: Vec::new(),
            focused_egui_id: None,
            full_config: pouncelot_config::AppConfig::default(),
            running_config: pouncelot_config::AppConfig::default(),
            settings_panel: SettingsPanel::default(),
            config_path: None,
            config_snapshot: std::sync::Arc::new(std::sync::Mutex::new(None)),
            config_watcher: None,
            save_rx: None,
            welcome: crate::welcome::WelcomeScreen::default(),
            running_by_ids: Vec::new(),
            welcome_save_rx: None,
            settings_key,
            fullscreen_key,
            fullscreen_key_hint,
            bar_press: BarPress::None,
            egui_buttons_down: [false; EGUI_BUTTONS.len()],
            swallow_press_until: None,
            swallow_press_at: None,
            swallow_release: false,
            panel_resume_kvm: false,
        }
    }

    /// Give the window the full app config, used to seed the settings
    /// panel's working copy each time it opens.
    pub fn set_app_config(&mut self, config: pouncelot_config::AppConfig) {
        // By-id of each running (enabled) source, in feed order, as started.
        self.running_by_ids = config
            .devices
            .iter()
            .filter(|d| d.enabled)
            .map(|d| d.by_id.clone())
            .collect();
        self.running_config = config.clone();
        self.full_config = config;
    }

    /// Re-read the input settings that apply without a restart: list and
    /// settings hotkeys (and their top-bar hints), numeric/cycling keys, edge
    /// sensitivity, the KVM hold gesture and the cursor dot. Everything is
    /// read at use, so this only replaces state; modifier and debounce state
    /// are kept.
    pub fn apply_input_config(&mut self, input: &pouncelot_config::InputConfig) {
        self.menu_keys = MenuKeys::from_names(&input.feed_menu_key, &input.app_menu_key);
        self.settings_key = crate::input::parse_key_name(&input.settings_key);
        if self.settings_key.is_none() {
            warn!("Unrecognized key name '{}' for input.settings_key — hotkey disabled", input.settings_key);
        }
        self.feed_menu_key_hint = input.feed_menu_key.clone();
        self.app_menu_key_hint = input.app_menu_key.clone();
        self.settings_key_hint = input.settings_key.clone();
        self.control_gesture = (input.kvm_gesture, sanitize_hold_seconds(input.kvm_hold_seconds));
        (self.fullscreen_key, self.fullscreen_key_hint) = fullscreen_key_and_hint(input);
        self.input_manager.set_config(crate::input::InputConfig::from_app(input.clone()));
        self.cursor_dot.enabled = input.cursor_dot;
        self.cursor_dot.enabled_in_kvm = input.cursor_dot_in_kvm;
        // The hold gesture only reconfigures when one of its two values
        // changed, so saving anything else does not cancel a running hold.
        if !self.hold_gesture.matches(input.kvm_gesture, input.kvm_hold_seconds) {
            self.hold_gesture.configure(input.kvm_gesture, input.kvm_hold_seconds);
        }
        self.list_sections_dirty = true;
    }

    /// Rebuild the per-source colour matrix/range tables from `config`'s
    /// runtime (enabled) source list, which must be the list the window was
    /// started with. The next frame picks the active source's values up; the
    /// renderer is also updated now so a paused picture re-renders correctly.
    pub fn apply_color_settings(&mut self, config: &pouncelot_config::AppConfig) {
        let overrides: Vec<_> = crate::live_apply::runtime_devices(config)
            .into_iter()
            .map(crate::live_apply::feed_color_override)
            .collect();
        self.device_matrices = overrides.iter().map(|(m, _)| *m).collect();
        self.device_ranges = overrides.iter().map(|(_, r)| *r).collect();
        if let (Some(renderer), Some(matrix), Some(range)) = (
            self.renderer.as_mut(),
            self.device_matrices.get(self.active_feed).copied(),
            self.device_ranges.get(self.active_feed).copied(),
        ) {
            renderer.set_active_settings(matrix, range);
        }
    }

    /// Apply what `saved` changes compared with what is running, without a
    /// restart where that is safe, and report the rest. Runs on the winit
    /// thread after a successful save; nothing here blocks or touches disk.
    /// Source list changes apply live when [`crate::live_apply::sources_apply_live`]
    /// allows it ([`Self::apply_sources`]); anything else shows up as a restart
    /// reason.
    pub fn apply_saved_config(&mut self, saved: &pouncelot_config::AppConfig) -> crate::live_apply::ApplyReport {
        use crate::live_apply::LiveChange;
        let plan = crate::live_apply::plan(&self.running_config, saved);
        let merged = crate::live_apply::merge_live(&self.running_config, saved);
        let mut input_applied = false;
        for change in &plan.live {
            match change {
                LiveChange::Hotkeys | LiveChange::InputRouting | LiveChange::CursorDot => {
                    if !input_applied {
                        input_applied = true;
                        self.apply_input_config(&merged.input);
                    }
                }
                LiveChange::ScreenshotDir => {
                    self.config.screenshot_directory = merged.window.screenshot_directory.clone();
                }
                LiveChange::ToggleWindow(secs) => match Duration::try_from_secs_f64(*secs) {
                    Ok(d) => self.set_toggle_window(d),
                    Err(e) => warn!("Ignoring invalid KVM toggle_window {secs}: {e}"),
                },
                LiveChange::ColorSettings => self.apply_color_settings(&merged),
                LiveChange::Sources => {
                    // Snapshot the runtime lists BEFORE the merged baseline
                    // replaces `self.running_config`; cloning into owned Vecs
                    // keeps the borrows of `self` and `merged` disjoint.
                    let old_rt: Vec<pouncelot_config::ConfigDevice> =
                        crate::live_apply::runtime_devices(&self.running_config)
                            .into_iter()
                            .cloned()
                            .collect();
                    let new_rt: Vec<pouncelot_config::ConfigDevice> =
                        crate::live_apply::runtime_devices(&merged)
                            .into_iter()
                            .cloned()
                            .collect();
                    self.apply_sources(&old_rt, &new_rt);
                }
            }
        }
        self.running_config = merged;
        let report = crate::live_apply::ApplyReport {
            applied: plan.live.iter().map(|c| c.label().to_string()).collect(),
            restart: plan.restart_reasons,
        };
        if report.applied.is_empty() && report.restart.is_empty() {
            debug!("Settings saved: nothing to apply");
        } else {
            info!("Settings applied live: [{}]; restart needed for: [{}]", report.applied.join(", "), report.restart.join(", "));
        }
        report
    }

    /// The config file changed on disk and the watcher loaded it cleanly
    /// (ticket 12). Runs on the winit thread via
    /// [`WindowCommand::ConfigChangedOnDisk`]; all disk work happened on the
    /// watcher thread. Apply exactly like a successful own save, then tell
    /// the user.
    fn on_config_changed_on_disk(
        &mut self,
        config: pouncelot_config::AppConfig,
        fp: device_manager::ConfigFingerprint,
    ) {
        // First run: the watcher cannot tell the welcome screen's own save
        // (known fingerprint = the missing file) from another window's edit,
        // and the welcome flow reports its own outcome — apply and record
        // nothing while the welcome screen is open.
        if self.welcome_open() {
            info!("Config changed on disk while the welcome screen is open; ignoring");
            return;
        }
        // Ticket 12 review: own-save race. The save worker records the new
        // fingerprint in the shared slot on its own thread, but this event
        // may already be in flight. An event whose fingerprint equals the
        // snapshot this window already knows is our own save (or a duplicate
        // event), not an external change.
        if self.current_snapshot().as_ref() == Some(&fp) {
            debug!("Config change event matches the known fingerprint; ignoring");
            return;
        }
        info!("Config changed on disk: applying");
        // From now on this window knows the new file: the watcher ignores
        // events for it, and the panel's save-conflict check passes.
        self.set_snapshot(fp);
        // Apply before `full_config` takes the new config (same order as a
        // successful own save in `poll_save_result`).
        let report = self.apply_saved_config(&config);
        if self.settings_panel.is_open() {
            if self.settings_panel.is_dirty() {
                // Keep the user's edits; the panel footer asks Reload /
                // Keep editing. After "Keep editing", a save goes through
                // the normal path — the snapshot matches the file, so it
                // succeeds without the Overwrite prompt.
                self.settings_panel.on_external_change(&config);
            } else {
                self.settings_panel.reload_working(&config);
            }
        }
        self.full_config = config;
        // The welcome screen already returned above, so the notice always
        // shows here.
        let mut notice = "Settings updated from another window".to_string();
        if !report.restart.is_empty() {
            notice.push_str(&format!(" · {}", crate::settings_panel::restart_summary(&report.restart)));
        }
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.show_notice(&notice);
        }
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    /// Where the settings panel saves, and the fingerprint of that file taken
    /// when the config was loaded (so a hand edit made since is detected).
    pub fn set_config_path(
        &mut self,
        path: std::path::PathBuf,
        snapshot: Option<device_manager::ConfigFingerprint>,
    ) {
        self.settings_panel.set_config_path(Some(path.clone()));
        self.config_path = Some(path);
        *self.config_snapshot.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
    }

    /// Fingerprint of the config file as this window last saw it (startup
    /// load, own save, or applied external change).
    fn current_snapshot(&self) -> Option<device_manager::ConfigFingerprint> {
        self.config_snapshot.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Record a new fingerprint (own save or applied external change).
    fn set_snapshot(&self, fp: device_manager::ConfigFingerprint) {
        *self.config_snapshot.lock().unwrap_or_else(|e| e.into_inner()) = Some(fp);
    }

    /// Whether the settings panel is open.
    pub fn settings_panel_open(&self) -> bool {
        self.settings_panel.is_open()
    }

    /// How the settings panel reads a capture card's supported modes (the
    /// app injects the V4L2 query; runs on the panel's worker thread).
    pub fn set_mode_query(&mut self, query: Option<crate::card_modes::ModeQuery>) {
        self.settings_panel.set_mode_query(query);
    }

    /// Show the first-run welcome screen (started without a config file).
    pub fn show_welcome(&mut self) {
        self.welcome.open();
        // A modal opening invalidates any in-flight clipboard reply (D5).
        self.modal_session += 1;
        // K4: pre-warm the copy worker (see open_settings_panel).
        self.clipboard.prewarm_copy();
    }

    /// Whether the first-run welcome screen is showing.
    pub fn welcome_open(&self) -> bool {
        self.welcome.is_open()
    }

    /// Whether a modal screen (settings panel or welcome) owns keys and clicks.
    pub fn modal_open(&self) -> bool {
        self.settings_panel.is_open() || self.welcome.is_open()
    }

    /// Act on the welcome screen's button press from the frame just drawn.
    pub fn apply_welcome_action(&mut self, action: crate::welcome::WelcomeAction) {
        match action {
            crate::welcome::WelcomeAction::None => {}
            // Not while the first config is being written: its result
            // (restart or error) must still be handled by the open screen.
            crate::welcome::WelcomeAction::Skip if self.welcome_save_rx.is_some() => {}
            crate::welcome::WelcomeAction::Skip => {
                info!("Welcome screen skipped; running without a config file");
                self.welcome.close();
                // A modal closing invalidates any in-flight clipboard reply.
                self.modal_session += 1;
                // K2: the chord memory does not outlive the modal.
                self.consumed_chord_keys.clear();
            }
            crate::welcome::WelcomeAction::Start => self.begin_welcome_save(),
        }
    }

    /// Write the welcome screen's choices as the first config.yaml on a
    /// worker thread; a successful save restarts into the new config.
    fn begin_welcome_save(&mut self) {
        if self.welcome_save_rx.is_some() || !self.welcome.can_start() {
            return;
        }
        let Some(path) = self.config_path.clone() else {
            self.welcome.on_save_result(Err("no config file path known".to_string()));
            return;
        };
        let config = self.welcome.build_config(&self.full_config);
        let errors = config.validate_all();
        if let Some(first) = errors.first() {
            self.welcome.on_save_result(Err(format!("{}: {}", first.path, first.message)));
            return;
        }
        let job = crate::config_save::SaveJob {
            path,
            config,
            // Fingerprint of the missing file: a config.yaml created in the
            // meantime (by hand) is a conflict, never silently overwritten.
            snapshot: self.current_snapshot(),
            overwrite: false,
            old_enabled: Vec::new(),
            active_feed: 0,
            // Same shared-fingerprint and state.yaml rules as begin_save.
            known: self.config_snapshot.clone(),
            write_state: self.state_saver.is_some(),
        };
        self.welcome.set_saving();
        self.welcome_save_rx = Some(crate::config_save::spawn_save(job));
        // K3: the save started — a paste in flight must not land while the
        // screen switches into its saving state.
        self.modal_session += 1;
        info!("Welcome screen: writing the first config");
    }

    /// Picker refresh and save result of the welcome screen. try_recv only;
    /// called every tick.
    /// Returns true when the screen needs redrawing.
    fn poll_welcome(&mut self) -> bool {
        if !self.welcome.is_open() {
            return false;
        }
        let was_loading = self.welcome.is_loading();
        self.welcome.poll();
        let mut redraw = was_loading && !self.welcome.is_loading();
        if let Some(rx) = &self.welcome_save_rx {
            let outcome = match rx.try_recv() {
                Ok(outcome) => Some(outcome),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(
                    crate::config_save::SaveOutcome::Failed("save worker stopped unexpectedly".to_string()),
                ),
            };
            if let Some(outcome) = outcome {
                self.welcome_save_rx = None;
                redraw = true;
                match outcome {
                    crate::config_save::SaveOutcome::Saved { .. } => {
                        info!("Welcome screen: config written; restarting into it");
                        self.welcome.on_save_result(Ok(()));
                        // K3: the app restarts into the new config —
                        // invalidate any paste still in flight.
                        self.modal_session += 1;
                        self.restart_now();
                    }
                    crate::config_save::SaveOutcome::Conflict => {
                        self.welcome.on_save_result(Err(
                            "a config.yaml appeared on disk meanwhile; restart Pouncelot to use it".to_string(),
                        ));
                    }
                    crate::config_save::SaveOutcome::Failed(message) => {
                        warn!("Welcome screen: save failed: {}", message);
                        self.welcome.on_save_result(Err(message));
                    }
                }
            }
        }
        if redraw {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
        redraw
    }

    /// Open the settings panel on `section`. Pauses KVM forwarding first
    /// (releases flushed to the target exactly like a feed switch / toggle to
    /// Passive does), and remembers whether to resume it on close.
    pub fn open_settings_panel(&mut self, section: Section) {
        if self.settings_panel.is_open() {
            self.settings_panel.select_section(section);
            return;
        }
        // A list may be open: the panel replaces it.
        if self.list_menu.is_open() {
            self.close_list();
        }
        self.panel_resume_kvm = self.kvm_active_state();
        if self.panel_resume_kvm {
            // Passive transition: ToggleForward(false) + ReleaseAll to the
            // target, mouse state reset, cursor released.
            self.set_kvm_state(KvmState::Passive);
        } else {
            // Not forwarding, but a late release may still be owed.
            self.reset_kvm_mouse_state();
        }
        self.settings_panel.open(&self.full_config, section);
        // A modal opening invalidates any in-flight clipboard reply (D5).
        self.modal_session += 1;
        // K4: pre-warm the copy worker so a cut finds an opened clipboard
        // when the user presses Ctrl+X. The open runs inside the worker
        // thread (INV-1); a failed open is only re-probed on the next modal
        // open, so arboard's warnings do not repeat per key press.
        self.clipboard.prewarm_copy();
        // Plan E4: while a VNC feed waits for a password, the panel opens
        // with that source selected — the user came to enter the password,
        // not to browse. `open` resets the selection to the first row, so
        // this runs after it; an already open panel keeps its selection
        // (the early return above). Not found in the config: the first
        // row, as today.
        if section == Section::Sources && self.overlay_waiting_for_password() {
            if let Some(row) = self.active_source_row() {
                self.settings_panel.select_source(row);
            }
        }
        self.refresh_panel_presence();
        self.cursor_visible = true;
        self.apply_cursor_visibility();
        info!("Settings panel opened on {:?} (resume KVM on close: {})", section, self.panel_resume_kvm);
    }

    /// Whether the overlay shows the "waiting for a password" state
    /// (plan E1/E2): the active VNC feed parked because the host wants a
    /// password this source has none of.
    fn overlay_waiting_for_password(&self) -> bool {
        self.overlay
            .as_ref()
            .is_some_and(|overlay| overlay.waiting_for_password())
    }

    /// The `full_config.devices` row of the active source, for the panel's
    /// selection (plan E4). The active feed indexes the runtime (enabled)
    /// list; the panel lists every source, disabled ones included, so the
    /// active device is looked up there. Two passes (review R4): by id when
    /// the active source carries one; only then by name, an enabled row
    /// first. `None` when the runtime list is empty or the active device is
    /// not in the config. (`saved_source_is_current` is deliberately not
    /// used: it refuses a source without an id.)
    fn active_source_row(&self) -> Option<usize> {
        let runtime = crate::live_apply::runtime_devices(&self.running_config);
        let active = runtime.get(self.active_feed)?;
        // R4, first pass: when the active source carries an id, match by
        // id. The old single pass fell through to the name match for any
        // row without one, so a disabled namesake listed earlier won the
        // selection over the id match behind it.
        if let Some(running_id) = active.id.as_deref() {
            if let Some(row) = self.full_config.devices.iter().position(|device| {
                device.id.as_deref() == Some(running_id)
            }) {
                return Some(row);
            }
        }
        // Second pass: by name, an enabled row first — a disabled namesake
        // must not take the selection over the row the feed actually runs.
        // With no enabled namesake, the old behaviour stands: the first row
        // with the name, disabled or not.
        let enabled_row = self
            .full_config
            .devices
            .iter()
            .position(|device| device.name == active.name && device.enabled);
        enabled_row.or_else(|| {
            self.full_config
                .devices
                .iter()
                .position(|device| device.name == active.name)
        })
    }

    /// React to what the panel returned. `Closed` restores the KVM state
    /// opening paused.
    fn apply_panel_action(&mut self, action: PanelAction) {
        match action {
            PanelAction::None => {}
            PanelAction::SaveRequested => self.begin_save(false),
            PanelAction::SaveOverwriteRequested => self.begin_save(true),
            PanelAction::RestartRequested => self.restart_now(),
            PanelAction::Closed => {
                self.last_edge_time = Some(Instant::now());
                if self.panel_resume_kvm {
                    self.panel_resume_kvm = false;
                    self.set_kvm_state(KvmState::Active);
                }
                // A modal closing invalidates any in-flight clipboard reply.
                self.modal_session += 1;
                // K2: the chord memory does not outlive the modal.
                self.consumed_chord_keys.clear();
                info!("Settings panel closed");
            }
        }
    }

    /// Which sources the runtime reports as present, for the Sources dots.
    fn refresh_panel_presence(&mut self) {
        if !self.settings_panel.is_open() {
            return;
        }
        let presence = self
            .feed_table
            .feeds()
            .iter()
            .zip(self.feed_table.status())
            .map(|(feed, status)| (feed.name.clone(), *status == Availability::Up))
            .collect();
        self.settings_panel.set_presence(presence);
        // Only the active feed streams; its card must not be opened for modes.
        let streaming = self
            .running_by_ids
            .get(self.active_feed)
            .filter(|by_id| !by_id.is_empty())
            .cloned();
        self.settings_panel.set_streaming_card(streaming);
    }

    /// Validate, then save the panel's working copy on a worker thread.
    fn begin_save(&mut self, overwrite: bool) {
        if self.save_rx.is_some() {
            return;
        }
        self.settings_panel.commit_name();
        // Recomputes the panel's inline errors from the working copy.
        self.settings_panel.mark_edited();
        let errors = self.settings_panel.errors().len();
        if errors > 0 {
            let action = self.settings_panel.on_save_result(Err(format!(
                "{errors} problem{} - fix before saving",
                if errors == 1 { "" } else { "s" }
            )), Default::default());
            self.apply_panel_action(action);
            return;
        }
        let Some(path) = self.config_path.clone() else {
            let action = self.settings_panel.on_save_result(Err("no config file path known".to_string()), Default::default());
            self.apply_panel_action(action);
            return;
        };
        let job = crate::config_save::SaveJob {
            path,
            config: self.settings_panel.working().clone(),
            snapshot: self.current_snapshot(),
            overwrite,
            // The runtime list `active_feed` indexes (fixed at startup), not the
            // config as last saved: a second save before restart must still
            // remap relative to what is actually running.
            old_enabled: self.device_names.clone(),
            active_feed: self.active_feed,
            // Ticket 12 review: the worker updates the shared fingerprint
            // itself, so the watcher never sees our own save as external.
            known: self.config_snapshot.clone(),
            // Ticket 11 review: a --source copy has no StateSaver — its save
            // must not remap the state.yaml the spawning copy remembers.
            write_state: self.state_saver.is_some(),
        };
        self.settings_panel.set_saving();
        self.save_rx = Some(crate::config_save::spawn_save(job));
        info!("Settings panel: saving config (overwrite={})", overwrite);
    }

    /// Pick up the save worker's result. try_recv only; called every tick.
    /// Returns true when an outcome was handled (the caller marks the frame
    /// dirty: the footer and live-applied settings must redraw even when no
    /// video frame arrives).
    fn poll_save_result(&mut self) -> bool {
        let Some(rx) = &self.save_rx else {
            return false;
        };
        let outcome = match rx.try_recv() {
            Ok(outcome) => outcome,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                crate::config_save::SaveOutcome::Failed("save worker stopped unexpectedly".to_string())
            }
        };
        self.save_rx = None;
        let action = match outcome {
            crate::config_save::SaveOutcome::Saved { fingerprint, config } => {
                info!("Settings panel: config saved");
                self.set_snapshot(fingerprint);
                // Apply before `full_config` takes the new config.
                let report = self.apply_saved_config(&config);
                self.full_config = *config;
                self.settings_panel.on_save_result(Ok(()), report)
            }
            crate::config_save::SaveOutcome::Conflict => {
                warn!("Settings panel: config changed on disk since it was loaded");
                self.settings_panel.on_save_conflict();
                PanelAction::None
            }
            crate::config_save::SaveOutcome::Failed(message) => {
                warn!("Settings panel: save failed: {}", message);
                self.settings_panel.on_save_result(Err(message), Default::default())
            }
        };
        self.apply_panel_action(action);
        if let Some(window) = &self.window {
            window.request_redraw();
        }
        true
    }

    /// Story 9.2 review P: relay the VNC password-save results to the
    /// capture thread. A save that succeeded queues its source id (the
    /// panel drains the editor's worker results during `render`); when
    /// the saved source is the one the current feed shows, the capture
    /// thread must un-park that feed and retry it — a password save
    /// changes nothing in the runtime source list (the id is not
    /// pipeline-relevant), so no apply would ever reach it and a feed
    /// parked on the missing password would stay parked until the app
    /// restarts. Returns true when at least one signal was sent (the
    /// caller marks the frame dirty).
    fn poll_vnc_password_saved(&mut self) -> bool {
        let ids = self.settings_panel.take_password_saved();
        if ids.is_empty() {
            return false;
        }
        // The runtime list's view of the current feed, owned: sending the
        // signal below needs &mut self, which a borrow into running_config
        // would block. (ids may be unset: the runtime list learns them
        // only through a saved config.)
        let current = crate::live_apply::runtime_devices(&self.running_config)
            .get(self.active_feed)
            .map(|d| (*d).clone());
        let mut sent = false;
        for id in ids {
            // The saved source in the panel's working copy (it owns the id).
            let matches = self
                .settings_panel
                .working()
                .devices
                .iter()
                .find(|d| d.id.as_deref() == Some(id.as_str()))
                .is_some_and(|saved| {
                    crate::live_apply::saved_source_is_current(saved, current.as_ref())
                });
            let name = current.as_ref().map(|d| d.name.clone()).unwrap_or_default();
            if matches {
                info!(
                    "Password saved for the source feed {} shows — asking the capture thread to retry",
                    self.active_feed + 1
                );
                self.send_capture_command(crate::live_apply::CaptureCommand::RetrySource { id, name });
                sent = true;
            } else {
                debug!(
                    "Password saved for a source the current feed does not show — no retry signal"
                );
            }
        }
        sent
    }

    /// "Restart now": shut down the way quit does; the process re-launches
    /// itself once everything has stopped (see `config_save::restart_if_requested`).
    fn restart_now(&mut self) {
        info!("Settings panel: restart requested");
        crate::config_save::request_restart();
        match &self.event_loop_proxy {
            Some(proxy) => {
                let _ = proxy.send_event(WindowCommand::Shutdown);
            }
            None => warn!("Restart requested but no event loop proxy is available"),
        }
    }

    /// Route one key event while the panel is open. Everything is the
    /// panel's: Esc asks to close, Ctrl+S saves, the rest goes to egui as key
    /// and text events. Nothing reaches local shortcuts or the KVM sink.
    /// `logical` is winit's logical key (the character typed, layout-aware);
    /// the clipboard chords match C, V and X on it. Returns true when a
    /// redraw is needed.
    pub fn route_panel_key(
        &mut self,
        pressed: bool,
        repeat: bool,
        code: Option<winit::keyboard::KeyCode>,
        logical: Option<&winit::keyboard::Key>,
        text: Option<&str>,
    ) -> bool {
        if !self.settings_panel.is_open() && !self.welcome.is_open() {
            return false;
        }
        let welcome_only = !self.settings_panel.is_open();
        let mods = self.input_manager.modifiers();
        // An armed hotkey capture field owns every key: F-keys and Tab (which
        // egui never gets) become the binding, Esc cancels only the capture.
        if !welcome_only && self.settings_panel.is_capturing() {
            if pressed && !repeat {
                let bound = logical.map_or(code, |logical| hotkey_code(code, logical));
                if let Some(code) = bound {
                    self.settings_panel.capture_key(code, mods);
                }
            }
            return true;
        }
        if welcome_only {
            // The welcome screen has no Esc/Ctrl+S shortcuts: every key is
            // egui's (its buttons are clicked).
        } else if pressed && !repeat {
            match settings_panel::classify_panel_key(code, mods) {
                PanelKey::Close => {
                    let action = self.settings_panel.request_close();
                    self.apply_panel_action(action);
                    return true;
                }
                PanelKey::Save => {
                    let action = self.settings_panel.request_save();
                    self.apply_panel_action(action);
                    return true;
                }
                PanelKey::ToEgui => {}
            }
        } else if matches!(settings_panel::classify_panel_key(code, mods), PanelKey::Close | PanelKey::Save) {
            // Releases and repeats of Esc / Ctrl+S are ours too.
            return false;
        }
        // Clipboard chords (plan D1-D3, D7, K2): Ctrl+V / Shift+Insert
        // paste, Ctrl+C / Ctrl+Insert copy, Ctrl+X / Shift+Delete cut; Alt
        // disarms them. C, V and X match on the logical key (any case); the
        // physical key only when the logical key is not a Latin letter.
        //
        // A press consumed as a chord owns its repeats and its release,
        // whatever the modifiers are by then: egui never saw the press, so
        // it must not see a raw "v" or delete either. Only a fresh press can
        // start a chord (L2); a repeat or a release of a remembered key is
        // swallowed, and a release forgets the key. Every other repeat or
        // release falls through to egui as an ordinary key — a release whose
        // modifiers changed by then must not be mistaken for a chord. Several
        // keys can be remembered at once, so Ctrl+V held and then Ctrl+C
        // keeps both.
        if repeat || !pressed {
            if let Some(k) = code {
                if self.consumed_chord_keys.contains(&k) {
                    if !pressed {
                        // The release closes the chord cycle for this key.
                        self.consumed_chord_keys.retain(|other| *other != k);
                    }
                    return true;
                }
            }
        }
        if pressed && !repeat {
            if let Some(chord) = classify_clipboard_chord(logical, code, mods) {
                // Remember the physical key: its repeats and release are
                // ours even if the modifiers change before they arrive.
                if let Some(k) = code {
                    if !self.consumed_chord_keys.contains(&k) {
                        self.consumed_chord_keys.push(k);
                    }
                }
                match chord {
                    ClipboardChord::Paste => {
                        let token = self.clipboard_token();
                        self.clipboard.request_paste(token);
                    }
                    ClipboardChord::Copy => {
                        self.pending_egui_events.push(egui::Event::Copy);
                    }
                    ClipboardChord::Cut => {
                        // K4/L1b: egui deletes the selection before the
                        // text reaches the clipboard. A cut is only safe
                        // when the copy worker has opened and is idle
                        // (`cut_ready`); while the first open is still
                        // running — or after it failed — the chord is
                        // consumed without Event::Cut, so the field keeps
                        // its text. The next modal open re-probes
                        // (pre-warm).
                        if self.clipboard.cut_ready() {
                            self.pending_egui_events.push(egui::Event::Cut);
                        } else {
                            debug!("Clipboard: cut chord consumed — the clipboard is not ready for a cut");
                        }
                    }
                }
                return true;
            }
            // A fresh press that is not a chord: forget any earlier chord
            // memory for this key, so its release reaches egui.
            if let Some(k) = code {
                self.consumed_chord_keys.retain(|other| *other != k);
            }
        }
        let egui_mods = egui::Modifiers {
            alt: mods.alt_key(),
            ctrl: mods.control_key(),
            shift: mods.shift_key(),
            mac_cmd: false,
            command: mods.control_key(),
        };
        if let Some(key) = code.and_then(settings_panel::egui_key) {
            self.pending_egui_events.push(egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat,
                modifiers: egui_mods,
            });
        }
        // Printable text, but not control chords (Ctrl+A is a command).
        if pressed && !mods.control_key() && !mods.alt_key() {
            if let Some(text) = text {
                if !text.is_empty() && !text.chars().any(char::is_control) {
                    self.pending_egui_events.push(egui::Event::Text(text.to_string()));
                }
            }
        }
        true
    }

    /// The clipboard paste token for the current context (plan D5): modal
    /// session, open section, selected source and the focused widget. A reply
    /// whose token no longer matches is dropped.
    fn clipboard_token(&self) -> ClipboardToken {
        ClipboardToken {
            modal_session: self.modal_session,
            section: self.settings_panel.section(),
            source: self.settings_panel.selected_source(),
            focused: self.focused_egui_id,
            // K3: the panel's list/selection counter plus the welcome page's
            // card-rows counter — only one screen is ever open, so the sum
            // moves whenever either's rows move.
            generation: self.settings_panel.sources_generation() + self.welcome.rows_generation(),
        }
    }

    /// Hand the text egui wants copied (the Ctrl+C / Ctrl+X output) to the
    /// clipboard worker. K5: a small function taking egui's output commands
    /// so tests drive it without a window or a render pass. The token marks
    /// each request, so a Set reply that arrives after the context moved on
    /// still lands — a cut's text is already gone from the field.
    fn apply_copy_commands(&mut self, commands: &[egui::OutputCommand]) {
        for command in commands {
            if let egui::OutputCommand::CopyText(text) = command {
                let token = self.clipboard_token();
                self.clipboard.request_set_text(ClipboardText::new(text.clone()), token);
            }
        }
    }

    /// Pick up a clipboard worker reply without blocking (plan task 4). A
    /// paste whose token still matches pushes `Event::Paste` for the next
    /// frame; a stale token (modal closed/reopened, focus or selection moved)
    /// is dropped. Copy/Cut replies need no redraw. Returns true when a frame
    /// must be redrawn to deliver the paste.
    fn poll_clipboard(&mut self) -> bool {
        let Some(reply) = self.clipboard.poll_reply() else {
            return false;
        };
        match reply {
            ClipboardReply::Paste { token, result } => {
                if token != self.clipboard_token() {
                    debug!("Clipboard: dropped a paste reply whose context moved on");
                    return false;
                }
                match result {
                    Ok(text) => {
                        // D2: a trailing CR/LF from the source must not be
                        // pasted. D1: an empty clipboard does nothing.
                        let sanitized = ClipboardText::sanitize_paste(text.as_str());
                        if sanitized.is_empty() {
                            return false;
                        }
                        self.pending_egui_events.push(egui::Event::Paste(sanitized));
                        true
                    }
                    Err(e) => {
                        debug!("Clipboard paste failed: {e}");
                        false
                    }
                }
            }
            ClipboardReply::Set { result, .. } => {
                // A cut's text is already gone from the field, so it reaches
                // the clipboard even if the context moved on: no token check.
                if let Err(e) = result {
                    warn!("Clipboard copy/cut failed: {e}");
                }
                false
            }
            ClipboardReply::OpenFailed { slot, error } => {
                // K1: the worker could not open the clipboard. The warn-once
                // log lives in the worker (poll_reply); here the reply only
                // needs a trace. A cut stays consumed until the next
                // pre-warm opens a fresh worker (L1b).
                debug!("Clipboard: the {slot:?} worker could not open the clipboard: {error}");
                false
            }
        }
    }

    /// K2: drop the chord memory — keys whose presses were consumed as
    /// clipboard chords must not keep swallowing events across a focus loss.
    pub fn clear_chord_memory(&mut self) {
        self.consumed_chord_keys.clear();
    }

    /// Answer the panel's unsaved-changes prompt (also used by tests).
    pub fn confirm_settings_prompt(&mut self, choice: ConfirmChoice) {
        let action = self.settings_panel.confirm(choice);
        self.apply_panel_action(action);
    }

    /// Hold the compositor shortcut inhibitor iff KVM is Active and the
    /// window is focused. Call after anything that changes either input.
    fn sync_shortcut_inhibit(&mut self) {
        let kvm_active = self.kvm_active_state();
        self.shortcut_inhibit.sync(kvm_active, self.focused);
    }

    fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        if !focused {
            // Focus loss ends any hold gesture entirely, button flags too.
            self.hold_gesture.reset();
            // The release of a pressed button may go elsewhere: a later move
            // must not start a drag, and a later release is no click.
            if matches!(self.bar_press, BarPress::Down(_)) {
                self.bar_press = BarPress::None;
            }
            self.release_egui_buttons();
        }
        self.sync_shortcut_inhibit();
    }

    /// Set the feed switch sender for communicating with the capture thread.
    pub fn set_feed_switch_tx(&mut self, tx: crossbeam::channel::Sender<crate::live_apply::CaptureCommand>) {
        self.feed_switch_tx = Some(tx);
    }

    /// Set the app-switch sender for app selections to the capture thread
    /// (story 5.2).
    pub fn set_app_switch_tx(&mut self, tx: crossbeam::channel::Sender<String>) {
        self.app_switch_tx = Some(tx);
    }

    /// Apply a SetAppList update from the capture thread (story 5.2).
    pub fn set_app_list(&mut self, active: bool, apps: Vec<AppMenuItem>, current: Option<String>) {
        self.app_menu.set_list(active, apps, current);
        self.list_sections_dirty = true;
        if !active && self.list_menu.open_kind() == Some(ListKind::Apps) {
            self.close_list();
        }
    }

    /// Hand the window the configured feeds (names and kinds, in config
    /// order) and the channel on which presence and reachability arrive
    /// (story 5.5). Starts one reachability probe worker per network feed;
    /// they report on `status_tx` and idle until the feeds list opens.
    pub fn set_feeds(
        &mut self,
        feeds: Vec<FeedInfo>,
        status_tx: crossbeam::channel::Sender<FeedStatusEvent>,
        status_rx: crossbeam::channel::Receiver<FeedStatusEvent>,
    ) {
        self.feed_table = FeedTable::new(feeds, status_tx, status_rx);
        // The old table's receiver is gone with it: stop any claims worker
        // reporting into it. The next list open starts a fresh one.
        self.claims_stop_tx = None;
        self.list_sections_dirty = true;
    }

    /// Whether the feeds or the apps list is currently open.
    pub fn list_open(&self) -> bool {
        self.list_menu.is_open() || self.modal_open()
    }

    /// Rows of list `kind` as they should be drawn right now.
    fn list_sections(&self, kind: ListKind) -> Vec<ListSection> {
        match kind {
            ListKind::Feeds => {
                // The running session knows more about the active network
                // feed than a probe does.
                let live = match self.overlay.as_ref().and_then(|o| o.network_feed_status()) {
                    Some(NetworkFeedStatus::Streaming) => Some(Availability::Up),
                    Some(NetworkFeedStatus::HostUnreachable) => Some(Availability::Down),
                    _ => None,
                };
                let mut sections = feed_menu::feed_sections(
                    self.feed_table.feeds(),
                    self.feed_table.status(),
                    self.feed_table.claimed(),
                    self.active_feed,
                    live,
                );
                // Last row: opens the settings panel on Sources.
                sections.push(feed_menu::settings_section());
                sections
            }
            ListKind::Apps => feed_menu::app_sections(&self.app_menu),
        }
    }

    /// Apply queued feed presence/reachability events and invalidate the
    /// list rows cache when any of them changed. Called every tick.
    fn apply_feed_status_updates(&mut self) {
        if self.feed_table.drain() {
            // A status changed: the open feeds list may need new rows.
            self.list_sections_dirty = true;
            self.refresh_panel_presence();
        }
    }

    /// Rebuild [`Self::list_sections_cache`] only when something the rows
    /// depend on changed. A no-op when the flag is clear: no allocation on
    /// steady-state frames.
    fn refresh_list_sections(&mut self) {
        if !self.list_sections_dirty {
            return;
        }
        if let Some(kind) = self.list_menu.open_kind() {
            self.list_sections_cache = self.list_sections(kind);
        }
        self.list_sections_dirty = false;
    }

    fn close_list(&mut self) {
        self.list_menu.close();
        // Ticket 10: the claims worker only runs while the feeds list is
        // open. Dropping the sender ends it (it checks at once, then every
        // 2 s; a dropped sender returns it within microseconds).
        self.claims_stop_tx = None;
        // Let the cursor auto-hide again after the usual timeout.
        self.last_edge_time = Some(Instant::now());
    }

    /// Start (or restart) the claims worker for the open feeds list
    /// (ticket 10): it checks which capture devices another Pouncelot copy
    /// holds, immediately and every 2 s while the list stays open, reporting
    /// [`FeedStatusEvent::Claim`] on the table's status channel. Claim paths
    /// come from the running source list (by-id per feed); feeds without one
    /// cannot be claimed and are skipped. The window stops the worker by
    /// dropping [`Self::claims_stop_tx`] (list close, shutdown).
    fn start_claims_worker(&mut self) {
        let targets: Vec<(String, String)> = self
            .feed_table
            .feeds()
            .iter()
            .zip(self.running_by_ids.iter())
            .filter(|(feed, _)| feed.kind == FeedKind::Capture)
            .filter(|(_, by_id)| !by_id.is_empty())
            .map(|(feed, by_id)| (feed.name.clone(), by_id.clone()))
            .collect();
        let Some(status_tx) = self.feed_table.status_tx() else {
            return;
        };
        self.claims_stop_tx = feed_menu::spawn_claims_worker(targets, status_tx);
    }

    /// Apply what [`feed_menu::route_key`] decided. Returns false when the
    /// event is not for the lists and must continue down the input path.
    fn apply_list_action(&mut self, action: ListAction) -> bool {
        match action {
            ListAction::NotHandled => return false,
            ListAction::Swallow => {}
            ListAction::Close => self.close_list(),
            ListAction::Open(kind) => {
                if kind == ListKind::Feeds {
                    // Non-blocking: wakes the probe workers.
                    self.feed_table.request_probes();
                    // Ticket 10: mark capture feeds another copy holds.
                    self.start_claims_worker();
                }
                self.list_sections_cache = self.list_sections(kind);
                self.list_sections_dirty = false;
                self.list_menu.open(kind, &self.list_sections_cache);
                self.cursor_visible = true;
                self.apply_cursor_visibility();
            }
            ListAction::Move(delta) => {
                if self.list_menu.open_kind().is_some() {
                    self.refresh_list_sections();
                    self.list_menu.move_selection(delta, &self.list_sections_cache);
                }
            }
            ListAction::Pick => {
                let selected = self.list_menu.selected();
                self.pick_list_row(selected);
            }
            ListAction::PickNewWindow => {
                let selected = self.list_menu.selected();
                self.pick_new_window_row(selected);
            }
        }
        true
    }

    /// Activate row `index` of the open list and close the list. An empty
    /// list stays open: there is nothing to pick.
    fn pick_list_row(&mut self, index: usize) {
        let Some(kind) = self.list_menu.open_kind() else {
            return;
        };
        // Act on the rows that are actually on screen.
        self.refresh_list_sections();
        if self.list_sections_cache.is_empty() {
            return;
        }
        let pick = feed_menu::resolve_pick(kind, &self.list_sections_cache, index);
        self.close_list();
        match pick {
            Some(Pick::Feed(number)) => {
                // Same path as the number keys.
                match &self.event_loop_proxy {
                    Some(proxy) => {
                        if let Err(e) = proxy.send_event(WindowCommand::SwitchFeed(number)) {
                            warn!("Feeds list: could not send feed switch: {}", e);
                        }
                    }
                    None => warn!("Feeds list: no event loop proxy — feed {} not selected", number),
                }
            }
            Some(Pick::App(title)) => {
                // Nothing is "current" while the switch is in flight: a
                // successful switch republishes the new app; a failed one
                // must leave every app pickable, including the old one.
                self.app_menu.current = None;
                // The capture thread does the /cancel + /launch off this thread.
                if let Some(tx) = &self.app_switch_tx {
                    if let Err(e) = tx.send(title) {
                        warn!("Apps list: could not send app switch to capture thread: {}", e);
                    }
                }
            }
            Some(Pick::OpenSettings) => self.open_settings_panel(Section::Sources),
            Some(Pick::NewWindow(_)) => {}
            None => {}
        }
    }

    /// Open the source of row `index` of the open list in a new Pouncelot
    /// window (ticket 11) and close the list. Rows that do not offer it —
    /// this copy's active feed, a card another copy holds, apps, the
    /// add-sources row — do nothing and leave the list open.
    fn pick_new_window_row(&mut self, index: usize) {
        let Some(kind) = self.list_menu.open_kind() else {
            return;
        };
        // Act on the rows that are actually on screen.
        self.refresh_list_sections();
        if self.list_sections_cache.is_empty() {
            return;
        }
        let pick = feed_menu::resolve_new_window_pick(kind, &self.list_sections_cache, index);
        let Some(Pick::NewWindow(number)) = pick else {
            // Not offered on this row (active / claimed / not a source).
            return;
        };
        let name = match self.feed_table.feeds().get(number.wrapping_sub(1)) {
            Some(feed) => feed.name.clone(),
            None => {
                warn!("Feeds list: no feed #{number} to open in a new window");
                return;
            }
        };
        self.close_list();
        // The spawn (and the child's reaping) happens on a short-lived
        // thread: the event loop must not block.
        match &self.new_window_spawner {
            Some(spawn) => spawn(&name),
            None => crate::new_window::spawn_new_window(&name),
        }
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.show_notice(&format!("Opening {name} in a new window"));
        }
    }

    /// Push the state the top bar shows into the overlay. Called before each
    /// render; every setter compares first, so nothing allocates unless
    /// something changed.
    fn sync_top_bar(&mut self) {
        // Computed before the overlay borrow below: `modal_open` reads
        // `self`, and `overlay` borrows `self.overlay` mutably.
        let modal_open = self.modal_open();
        let can_control = self.can_control();
        let kvm_active = self.kvm_active_state();
        let hold_progress = self.hold_progress();
        let Some(overlay) = self.overlay.as_mut() else {
            return;
        };
        let codec = match self.feed_table.feeds().get(self.active_feed).map(|f| &f.kind) {
            Some(FeedKind::Network { codec, .. }) => codec.as_deref(),
            _ => None,
        };
        overlay.set_feed(&self.device_name, codec);
        overlay.set_app_info(self.app_menu.feed_active, self.app_menu.current.as_deref());
        overlay.set_key_hints(&self.feed_menu_key_hint, &self.app_menu_key_hint);
        overlay.set_settings_key_hint(&self.settings_key_hint);
        overlay.set_fullscreen_key_hint(&self.fullscreen_key_hint);
        let (gesture, hold_seconds) = self.control_gesture;
        overlay.set_control(can_control, gesture, hold_seconds);
        // The welcome page paints over the overlay, so its "No sources" hint
        // would be hidden anyway; keep it off while the page is open and
        // switch it back on once the page is skipped or dismissed.
        overlay.set_no_sources(self.device_count == 0 && !self.welcome.is_open());
        // R3: the centred password request must not shine through the
        // translucent settings panel or welcome page — the overlay learns
        // it here, the same way it learns the welcome state for no_sources.
        overlay.set_modal_open(modal_open);
        overlay.set_bar_pinned(self.list_menu.is_open());
        overlay.set_hold_progress(hold_progress);
        // Last: it looks at the states pushed above.
        overlay.update_source_notice(kvm_active, Instant::now());
    }

    pub fn set_event_loop_proxy(&mut self, proxy: EventLoopProxy<WindowCommand>) {
        self.event_loop_proxy = Some(proxy);
    }

    /// Set the KVM input forwarder sender.
    ///
    /// # Deprecated
    /// This is replaced by `set_kvm_manager` which supports per-target KVM connections.
    /// The single-sender approach doesn't scale to multiple targets.
    pub fn set_kvm_sender(&mut self, tx: ChannelSender<input_forwarder::CH9329Message>) {
        #[allow(deprecated)]
        {
            self.kvm_sender = Some(Box::new(Ch9329Sink::new(tx)));
        }
        info!("KVM input forwarder wired (legacy single-sender, deprecated)");
    }

    /// Set the per-target KVM manager.
    ///
    /// This replaces the legacy single-sender approach with per-target
    /// CH9329 workers, one for each KVM-enabled target device.
    pub fn set_kvm_manager(&mut self, kvm_manager: KvmManager) {
        self.kvm_manager = Some(kvm_manager);
        info!("KVM manager installed — multi-target support enabled");
    }

    /// Get the current KVM state from the active target, falling back
    /// to the legacy single-sender approach if KvmManager is not set.
    fn kvm_active_state(&self) -> bool {
        if let Some(ref manager) = self.kvm_manager {
            manager.active_kvm_state() == KvmState::Active
        } else {
            // Legacy: check the single sender + state
            #[allow(deprecated)]
            self.kvm_active
        }
    }

    /// Get the KVM state enum, checking both kvm_manager and legacy fields.
    fn get_kvm_state(&self) -> KvmState {
        if let Some(ref manager) = self.kvm_manager {
            manager.active_kvm_state()
        } else {
            #[allow(deprecated)]
            self.kvm_state
        }
    }

    /// Get the sink for input forwarding, preferring kvm_manager but falling
    /// back to the legacy single-sender.
    fn get_kvm_sink(&self) -> Option<&dyn InputSink> {
        // Prefer kvm_manager's active target sink
        if let Some(ref manager) = self.kvm_manager {
            if let Some(sink) = manager.active_sender() {
                return Some(sink);
            }
        }
        // Fall back to legacy single-sender
        #[allow(deprecated)]
        self.kvm_sender.as_deref()
    }

    /// Mutable variant of `get_kvm_sink`, for sending. Same target selection.
    fn get_kvm_sink_mut(&mut self) -> Option<&mut (dyn InputSink + 'static)> {
        if let Some(ref mut manager) = self.kvm_manager {
            if let Some(sink) = manager.active_sender_mut() {
                return Some(sink);
            }
        }
        #[allow(deprecated)]
        self.kvm_sender.as_deref_mut()
    }

    /// Enable or disable KVM forwarding.
    pub fn set_kvm_active(&mut self, active: bool) {
        // Multi-target: update the kvm_manager's active target state.
        if let Some(ref mut manager) = self.kvm_manager {
            let current = manager.active_kvm_state() == KvmState::Active;
            if current != active {
                manager.set_active_kvm_state(if active { KvmState::Active } else { KvmState::Passive });
                debug!("KVM forwarding {}", if active { "enabled" } else { "disabled" });
                if active {
                    // Re-activating clears a previous disconnect latch —
                    // one stale failure must not disable KVM forever.
                    self.kvm_target_unavailable = false;
                }
            }
        } else {
            // Fallback: legacy single-target path.
            if self.kvm_active != active {
                debug!("KVM forwarding {}", if active { "enabled" } else { "disabled" });
                self.kvm_active = active;
                if active {
                    self.kvm_target_unavailable = false;
                }
            }
        }
        self.sync_shortcut_inhibit();
    }

    /// Whether KVM forwarding is currently active.
    /// This reflects the KVM toggle state: Active → true, Passive → false.
    pub fn kvm_active(&self) -> bool {
        self.kvm_active_state()
    }

    /// Get the current KVM toggle state.
    pub fn kvm_state(&self) -> KvmState {
        self.get_kvm_state()
    }

    /// Set the KVM toggle state (used by gesture detection).
    ///
    /// Triggers transition actions:
    /// - Passive → Active: enable forwarding, send ToggleForward(true), green overlay pulse.
    /// - Active → Passive: disable forwarding, send ToggleForward(false) + ReleaseAll, amber overlay pulse.
    pub fn set_kvm_state(&mut self, new_state: KvmState) {
        // Capture the current state BEFORE updating — needed for the transition match.
        let old_state = self.get_kvm_state();

        // Skip if nothing changed
        if old_state == new_state {
            return;
        }

        // A leftover wheel fraction belongs to the previous session: it
        // must never bleed into the new one.
        self.wheel_steps = WheelSteps::default();

        // Update kvm_manager first (per-target state)
        if let Some(ref mut manager) = self.kvm_manager {
            manager.set_kvm_state_for_active(new_state);
        }

        // Also update legacy fields for backward compatibility
        #[allow(deprecated)]
        {
            debug!("KVM toggle: {:?} → {:?}", self.kvm_state, new_state);
            self.kvm_state = new_state;
            self.kvm_active = matches!(new_state, KvmState::Active);
        }

        // Dispatch the appropriate transition action based on old→new
        match (old_state, new_state) {
            (KvmState::Passive, KvmState::Active) => self.toggle_to_active(),
            (KvmState::Active, KvmState::Passive) => self.toggle_to_passive(),
            _ => {}
        }
        self.sync_shortcut_inhibit();
    }

    fn is_fullscreen(&self) -> bool {
        self.window.as_ref().is_some_and(|w| w.fullscreen().is_some())
    }

    /// Switch full screen (borderless, on the monitor the window is on) on or
    /// off. winit and the window system keep the old size and place and give
    /// them back; nothing is stored for the next start.
    fn toggle_fullscreen(&self) {
        let Some(window) = &self.window else { return };
        let target = if self.is_fullscreen() {
            None
        } else {
            Some(winit::window::Fullscreen::Borderless(window.current_monitor()))
        };
        info!("Full screen: {}", if target.is_some() { "on" } else { "off" });
        window.set_fullscreen(target);
    }

    /// Whether a drag of the bar may move the window right now.
    fn bar_drag_allowed(&self) -> bool {
        !self.kvm_active_state() && !self.list_open() && !self.is_fullscreen()
    }

    /// Follow a mouse button for dragging the window by the bar; `pos` in
    /// points.
    fn track_bar_press(&mut self, left: bool, pressed: bool, pos: egui::Pos2) {
        if !left {
            // A second button (the hold-both-buttons gesture) is no drag.
            if pressed && matches!(self.bar_press, BarPress::Down(_)) {
                self.bar_press = BarPress::None;
            }
            return;
        }
        let drags = pressed
            && !self.hold_gesture.right_button_down()
            && self.bar_hits.is_empty_part(pos)
            && self.bar_drag_allowed();
        self.bar_press = if drags { BarPress::Down(pos) } else { BarPress::None };
    }

    /// Queue a mouse button for egui; `pos` in points. A release without its
    /// press is dropped: the press went to the source, or egui was already
    /// told of the release, and it could count as a click. Returns whether
    /// the event was queued.
    fn push_egui_button(&mut self, button: egui::PointerButton, pressed: bool, pos: egui::Pos2) -> bool {
        let down = &mut self.egui_buttons_down[button as usize];
        if !pressed && !*down {
            return false;
        }
        *down = pressed;
        self.pending_egui_events.push(egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::default(),
        });
        true
    }

    /// Tell egui that every button it holds down was released far away, so no
    /// click comes of it: the real releases go elsewhere or never arrive.
    fn release_egui_buttons(&mut self) {
        if !self.egui_buttons_down.contains(&true) {
            return;
        }
        // The move first: egui decides from it that this was no click.
        self.pending_egui_events.push(egui::Event::PointerMoved(FAR_AWAY));
        for button in EGUI_BUTTONS {
            self.push_egui_button(button, false, FAR_AWAY);
        }
    }

    /// Whether this mouse button event belongs to a double click on the bar's
    /// "Control": its second click came when control was already on, and must
    /// not reach the source.
    fn swallow_second_click(&mut self, left: bool, pressed: bool, now: Instant) -> bool {
        if !left {
            return false;
        }
        if pressed {
            // Only during control, and only where the first click was.
            let near = match (self.swallow_press_at, self.last_mouse_pos) {
                (Some((ax, ay)), Some((x, y))) => (x - ax).hypot(y - ay) <= SECOND_CLICK_DISTANCE,
                (at, pos) => at == pos,
            };
            let soon = self.swallow_press_until.take().is_some_and(|until| now < until);
            self.swallow_release = soon && near && self.kvm_active_state();
            return self.swallow_release;
        }
        std::mem::take(&mut self.swallow_release)
    }

    /// Whether the pointer at `pos` (points) has just turned a press on the
    /// bar into a window drag. The window system then owns the pointer and
    /// the release may never arrive, so egui gets one here, far away: no
    /// click comes of it and the next click works.
    fn bar_drag_starts(&mut self, pos: egui::Pos2) -> bool {
        let BarPress::Down(origin) = self.bar_press else {
            return false;
        };
        if !self.bar_drag_allowed() {
            self.bar_press = BarPress::None;
            return false;
        }
        if origin.distance(pos) <= BAR_DRAG_THRESHOLD {
            return false;
        }
        self.bar_press = BarPress::Dragging;
        self.release_egui_buttons();
        // The detector may never see the release either.
        self.hold_gesture.reset();
        true
    }

    /// Let the window system move the window once the bar is being dragged.
    fn drag_window_by_bar(&mut self) {
        if self.bar_press == BarPress::None {
            return;
        }
        let (Some(window), Some((x, y))) = (self.window.clone(), self.last_mouse_pos) else {
            return;
        };
        let scale = window.scale_factor() as f32;
        if self.bar_drag_starts(egui::pos2(x / scale, y / scale)) {
            if let Err(e) = window.drag_window() {
                warn!("Cannot move the window by the top bar: {e}");
            }
        }
    }

    /// The target's channel is gone: send it nothing more until control starts
    /// again or it reconnects. Says so once per loss, and only while control
    /// is on.
    fn mark_target_unavailable(&mut self) {
        if self.kvm_target_unavailable {
            return;
        }
        self.kvm_target_unavailable = true;
        if self.kvm_active_state() {
            if let Some(overlay) = self.overlay.as_mut() {
                overlay.show_control_lost(&self.device_name);
            }
        }
    }

    /// Transition to Active: enable forwarding and notify the input forwarder.
    fn toggle_to_active(&mut self) {
        // The release of a held button now goes to the source.
        self.bar_press = BarPress::None;
        self.release_egui_buttons();
        // Re-activating KVM clears the disconnect latch: one stale failure
        // must not disable KVM forever.
        self.kvm_target_unavailable = false;
        // Pending must-deliver releases belong to the PREVIOUS Active
        // session: toggle_to_passive already sent (or latched for retry) a
        // ReleaseAll for it. Carrying them into the new session could
        // release keys the user is holding right after re-activating — but
        // only for a sink whose presses replace state (CH9329). A VNC press
        // does not replace state (RFB KeyEvents accumulate; the server holds
        // the key until released), so a release that was refused there is
        // still owed and must survive the toggle (story 9.3 review C7).
        if self.get_kvm_sink().map_or(true, |sink| sink.press_replaces_state()) {
            self.pending_release_all = false;
            self.pending_key_release = false;
        }
        self.clear_pending_button_queue();
        self.pre_click_motion = (0, 0);
        self.pending_wheel = 0;
        // A fresh Active session starts with clean button masks: the local
        // mask and the delivered mask both reset, so the first motion report
        // of the new session cannot carry a stale press.
        self.kvm_mouse_buttons = 0;
        self.kvm_delivered_buttons = 0;
        let has_manager = self.kvm_manager.is_some();
        let feed_idx = self.active_feed;
        info!("KVM: entering ACTIVE — forwarding enabled (has_manager={}, active_feed={:?})", has_manager, feed_idx);
        // Capture cursor to window during KVM Active so mouse input reaches target.
        if let Some(ref window) = self.window {
            // winit pins a hidden confined pointer to the middle of the window
            // on Windows, so there it only gets a see-through picture.
            #[cfg(windows)]
            {
                window.set_cursor_visible(true);
                if let Some(cursor) = &self.blank_cursor {
                    window.set_cursor(cursor.clone());
                }
            }
            let _ = window.set_cursor_grab(CursorGrabMode::Confined);
            #[cfg(not(windows))]
            window.set_cursor_visible(false);
        }
        // Send ToggleForward(true) to the CH9329 worker thread (from active target).
        // If the channel is full, remember the value for retry in about_to_wait;
        // dropping it would leave the target with forwarding disabled.
        if let Some(sink) = self.get_kvm_sink_mut() {
            info!("KVM: sent ToggleForward(true) via sender");
            match sink.set_forwarding(true) {
                Ok(_) => {
                    self.pending_toggle_forward = None;
                }
                Err(SinkError::Full) => {
                    debug!("KVM: ToggleForward(true) channel FULL — will retry");
                    self.pending_toggle_forward = Some(true);
                }
                Err(SinkError::Disconnected) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.pending_toggle_forward = None;
                    self.mark_target_unavailable();
                }
            }
        } else {
            warn!("KVM: no sender available for ToggleForward(true) — forwarding cannot be enabled");
        }
        // Green pulse overlay to confirm active state, unless the target
        // turned out to be gone: then the red notice stays.
        if !self.kvm_target_unavailable {
            if let Some(ref mut overlay) = self.overlay {
                overlay.show_pulse(crate::overlay::FeedbackColor::Green);
                overlay.show_toggle_indicator(true);
            }
        }
        self.update_kvm_connection_status();
    }

    /// Transition to Passive: disable forwarding, send ReleaseAll (safety net), and notify the input forwarder.
    fn toggle_to_passive(&mut self) {
        info!("KVM: entering PASSIVE — forwarding disabled, releasing keys");
        // Clear accumulated mouse state: while Passive, cursor moves are not
        // tracked, so the last position, any pending delta and the tracked
        // button mask are stale.
        self.reset_kvm_mouse_state();
        // Release cursor capture — mouse returns to host OS control.
        if let Some(ref window) = self.window {
            let _ = window.set_cursor_grab(CursorGrabMode::None);
            #[cfg(windows)]
            window.set_cursor(winit::window::CursorIcon::Default);
            window.set_cursor_visible(true);
        }
        // Send ToggleForward(false) to stop relaying input to target.
        // If the channel is full, remember the value for retry in about_to_wait.
        if let Some(result) = self.get_kvm_sink_mut().map(|sink| sink.set_forwarding(false)) {
            match result {
                Ok(_) => {
                    self.pending_toggle_forward = None;
                }
                Err(SinkError::Full) => {
                    debug!("KVM: ToggleForward(false) channel FULL — will retry");
                    self.pending_toggle_forward = Some(false);
                }
                Err(SinkError::Disconnected) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.pending_toggle_forward = None;
                    self.mark_target_unavailable();
                }
            }
        }
        // Send ReleaseAll to clear any stuck keys on the target (safety net).
        // This is a must-deliver command: if Full, set pending flag for retry.
        if let Some(result) = self.get_kvm_sink_mut().map(|sink| sink.release_all()) {
            match result {
                Ok(_) => {
                    debug!("KVM: ReleaseAll sent on toggle to passive");
                }
                Err(SinkError::Full) => {
                    debug!("KVM: ReleaseAll channel FULL — will retry");
                    self.pending_release_all = true;
                }
                Err(SinkError::Disconnected) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.mark_target_unavailable();
                }
            }
        }
        // Forwarding is going away: drop all tracked mouse state so nothing
        // stale (button mask, deltas, position) leaks into the next session.
        self.reset_kvm_mouse_state();
        // Amber/yellow pulse overlay to confirm passive state.
        if let Some(ref mut overlay) = self.overlay {
            overlay.show_pulse(crate::overlay::FeedbackColor::Yellow);
            overlay.show_toggle_indicator(false);
        }
        self.update_kvm_connection_status();
    }

    /// Flush accumulated mouse deltas to the KVM target in clamped i8 steps.
    ///
    /// Called from CursorMoved (after accumulating) and from AboutToWait (to
    /// drain remainders and motion deferred while the channel was full).
    /// Sends only when the channel has headroom for must-deliver commands
    /// (key releases, ReleaseAll) — mouse motion is best-effort and must
    /// never crowd out critical input.
    ///
    /// With `force = true` the headroom gate is bypassed — used before a
    /// mouse button report so the target sees motion in the right order.
    ///
    /// While button reports are queued (pending button queue non-empty),
    /// no motion is sent here at all: post-click motion must not overtake
    /// the queued reports. It accumulates in the normal bucket until the
    /// retry drains the queue; pre-click motion is delivered separately
    /// from the `pre_click_motion` snapshot (see `flush_pre_click_motion`).
    ///
    /// - Ok: pending is replaced by the clamped remainders. The report
    ///   carries the LAST DELIVERED button mask.
    /// - Full: pending is left UNCHANGED (full original totals), retried later.
    /// - Disconnected: the target is marked unavailable and pending is cleared.
    fn flush_kvm_mouse(&mut self, force: bool) {
        if !self.kvm_active_state() {
            return;
        }
        // Target is gone: stop trying to push motion at a dead channel.
        if self.kvm_target_unavailable {
            return;
        }
        // A ReleaseAll is pending (e.g. after a feed switch onto a shared
        // channel, until about_to_wait delivers it): motion must not precede
        // it — it accumulates in the bucket and the retry flushes it once
        // the ReleaseAll is out.
        if self.pending_release_all {
            return;
        }
        // While button reports are queued for retry, normal motion must
        // not overtake them: the target would read post-click motion as a
        // drag with the button state not yet accepted. Pre-click motion is
        // delivered from the pre_click_motion snapshot instead (see
        // flush_pre_click_motion); post-click motion accumulates in the
        // normal bucket until the queued reports are delivered.
        if self.pending_button_len > 0 {
            return;
        }
        let pending_dx = self.kvm_pending_mouse_dx;
        let pending_dy = self.kvm_pending_mouse_dy;
        if pending_dx == 0 && pending_dy == 0 {
            return;
        }
        // Motion must carry the mask the TARGET already holds: if a button
        // report is pending retry, the newer kvm_mouse_buttons has not been
        // accepted yet and must not ride along on motion (the target would
        // see a drag with a press it has not registered).
        let buttons = self.kvm_delivered_buttons;
        let Some(sink) = self.get_kvm_sink_mut() else {
            return;
        };
        // Keep headroom for must-deliver commands (key releases, ReleaseAll):
        // only send while the channel is less than half full — unless forced.
        if let Some((len, capacity)) = sink.queue_load() {
            if !force && !mouse_send_allowed(len, capacity) {
                debug!("KVM mouse channel {} nearly full — deferring mouse flush", len);
                return;
            }
        }
        let Some((dx, dy, remainder_dx, remainder_dy)) = next_mouse_report(pending_dx, pending_dy) else {
            return;
        };
        let send_result = sink.send_mouse_report(buttons, dx, dy, 0);
        // Apply the outcome after the sink borrow ends.
        match send_result {
            Ok(_) => {
                debug!("KVM mouse sent");
                self.kvm_pending_mouse_dx = remainder_dx;
                self.kvm_pending_mouse_dy = remainder_dy;
                // NOTE: the report carried the last-delivered mask, so a
                // pending button report is still undelivered and stays armed;
                // the about_to_wait retry is its only delivery path.
            }
            Err(SinkError::Full) => {
                // Channel filled between the headroom check and the send:
                // leave pending untouched so nothing is lost; retried later.
                debug!("KVM mouse channel FULL — will retry");
            }
            Err(SinkError::Disconnected) => {
                warn!("KVM mouse channel DISCONNECTED — target unavailable");
                self.mark_target_unavailable();
                self.kvm_pending_mouse_dx = 0;
                self.kvm_pending_mouse_dy = 0;
            }
        }
    }

    /// Drain the pre-click motion snapshot: the coalesced motion that
    /// existed when a button report was latched pending. Unlike
    /// flush_kvm_mouse this has NO headroom gate and is NOT gated by the
    /// pending button queue — the retry loop calls it to deliver pre-click
    /// motion (with the OLD delivered mask) right before retrying the
    /// button report. Steps the ±127 clamp; remainders stay in the
    /// snapshot. Fixed-size — no allocation.
    fn flush_pre_click_motion(&mut self) {
        let (dx, dy) = self.pre_click_motion;
        if dx == 0 && dy == 0 {
            return;
        }
        if !self.kvm_active_state() || self.kvm_target_unavailable {
            return;
        }
        let buttons = self.kvm_delivered_buttons;
        let Some(sink) = self.get_kvm_sink_mut() else {
            return;
        };
        let Some((dx_rep, dy_rep, remainder_dx, remainder_dy)) = next_mouse_report(dx, dy) else {
            return;
        };
        let send_result = sink.send_mouse_report(buttons, dx_rep, dy_rep, 0);
        // The sink borrow ends with the send; the match arms may mutate self.
        match send_result {
            Ok(_) => {
                debug!("KVM: pre-click motion sent");
                self.pre_click_motion = (remainder_dx, remainder_dy);
            }
            Err(SinkError::Full) => {
                debug!("KVM: pre-click motion channel FULL — will retry");
            }
            Err(SinkError::Disconnected) => {
                warn!("KVM: pre-click motion channel DISCONNECTED — target unavailable");
                self.mark_target_unavailable();
                self.pre_click_motion = (0, 0);
            }
        }
    }

    /// Reset all tracked KVM mouse state. Called when forwarding goes away
    /// (toggle to passive, focus loss) so no stale button mask or delta
    /// leaks into the next active session.
    fn reset_kvm_mouse_state(&mut self) {
        self.kvm_mouse_buttons = 0;
        self.kvm_delivered_buttons = 0;
        self.kvm_pending_mouse_dx = 0;
        self.kvm_pending_mouse_dy = 0;
        self.kvm_last_mouse_pos = None;
        self.clear_pending_button_queue();
        self.pre_click_motion = (0, 0);
        self.pending_wheel = 0;
        self.wheel_steps = WheelSteps::default();
    }

    /// Force-flush ALL pending coalesced mouse motion (past the headroom
    /// gate), stepping the ±127 clamp until nothing is pending or the
    /// channel refuses. Used before a mouse button report so the target sees
    /// the motion that preceded the click with the OLD button mask, in the
    /// right order — press first, then the drag would teleport the cursor.
    fn force_flush_kvm_mouse(&mut self) {
        loop {
            if self.kvm_pending_mouse_dx == 0 && self.kvm_pending_mouse_dy == 0 {
                return;
            }
            if !self.kvm_active_state() || self.kvm_target_unavailable {
                return;
            }
            let before = (self.kvm_pending_mouse_dx, self.kvm_pending_mouse_dy);
            self.flush_kvm_mouse(true);
            let after = (self.kvm_pending_mouse_dx, self.kvm_pending_mouse_dy);
            if before == after {
                // Channel refused (Full) or no sender: nothing more this pass.
                return;
            }
        }
    }

    /// Forward the cursor's absolute position to the KVM target.
    ///
    /// GameStream sinks map the window point through the last frame's
    /// letterboxed video rect and send an absolute position event; CH9329
    /// sinks ignore it (their `mouse_move_absolute` is a no-op), so this
    /// adds semantic routing with zero behaviour change for serial targets.
    /// Best-effort: outside the video rect or on delivery failure the move
    /// is skipped/logged, never retried.
    fn forward_absolute_mouse(&mut self, x: f64, y: f64) {
        if !self.kvm_active_state()
            || self.kvm_target_unavailable
            || self.pending_release_all
        {
            return;
        }
        let (video_w, video_h) = match self.last_frame {
            Some((w, h, _, _)) => (w, h),
            None => return,
        };
        let win_size = match self.window {
            Some(ref window) => window.inner_size(),
            None => return,
        };
        // Points outside the letterboxed video rect map to None and are
        // skipped — the host must not receive coords beyond the frame.
        let Some((vx, vy, rw, rh)) =
            map_to_video_rect(win_size.width, win_size.height, video_w, video_h, x, y)
        else {
            return;
        };
        let Some(sink) = self.get_kvm_sink_mut() else {
            return;
        };
        if let Err(err) = sink.mouse_move_absolute(vx as u16, vy as u16, rw as u16, rh as u16) {
            debug!("Absolute mouse move to KVM target failed: {:?}", err);
        }
    }

    /// Wheel value for the KVM branch of a MouseWheel event. A driver
    /// target (VNC or SPICE) turns every 4 wheel units into a guest
    /// notch, so touchpad pixel deltas are accumulated into whole wheel
    /// lines first; capture cards and GameStream keep the legacy
    /// per-event scaling. `scale` is the window scale factor for turning
    /// physical pixels into logical ones.
    fn kvm_wheel_value(&mut self, delta: &winit::event::MouseScrollDelta, scale: f64) -> i8 {
        let lines = match delta {
            winit::event::MouseScrollDelta::LineDelta(_, dy) => *dy as f64,
            winit::event::MouseScrollDelta::PixelDelta(pos) => pos.y / scale / PIXELS_PER_LINE,
        };
        let is_driver = self
            .kvm_manager
            .as_ref()
            .is_some_and(|manager| manager.active_target_is_driver());
        if is_driver {
            return self.wheel_steps.units(lines);
        }
        match delta {
            winit::event::MouseScrollDelta::LineDelta(_, dy) => {
                // Scale line delta to CH9329 mouse report units
                (*dy as i32 * 4).max(-127_i32).min(127) as i8
            }
            winit::event::MouseScrollDelta::PixelDelta(pos) => {
                // Pixel delta: scale by factor to approximate scroll magnitude
                (pos.y as i32 * 4).max(-127_i32).min(127) as i8
            }
        }
    }

    /// Send a KVM scroll-wheel report. While a mouse button report is
    /// pending, the wheel is deferred into `pending_wheel` instead: a wheel
    /// report sent now would overtake the button report on the wire. The
    /// deferred value is delivered by retry_pending_kvm_must_deliver once
    /// the button report is out. Otherwise flushes coalesced motion first
    /// (same order as forward_mouse_button) so the target sees the motion
    /// that preceded the scroll, then delivers the accumulated wheel with
    /// the delivered button mask (what the target actually holds), not the
    /// newer local mask which may be ahead on a pending button retry.
    fn send_kvm_wheel(&mut self, wheel_val: i8) {
        if wheel_val == 0 || !self.kvm_active_state() {
            return;
        }
        // Target is gone: drop the wheel instead of accumulating it in a
        // queue that will never be delivered.
        if self.kvm_target_unavailable {
            return;
        }
        if self.pending_button_len > 0 || self.pending_release_all {
            // A queued button report — or a pending ReleaseAll (e.g. after a
            // feed switch onto a shared channel) — must not be overtaken:
            // defer the wheel until the queue drains / the ReleaseAll is
            // delivered (the retry loop flushes it afterwards).
            self.pending_wheel = self.pending_wheel.saturating_add(wheel_val);
            return;
        }
        self.force_flush_kvm_mouse();
        // The force flush may have found the channel Disconnected; don't
        // park a wheel value against a target that is gone.
        if self.kvm_target_unavailable {
            return;
        }
        self.pending_wheel = self.pending_wheel.saturating_add(wheel_val);
        self.flush_pending_kvm_wheel();
    }

    /// Deliver the wheel accumulated in `pending_wheel` (see send_kvm_wheel).
    /// Best-effort: a full channel or a still-pending button report / a
    /// pending ReleaseAll (a SendMouse report carries the button mask and
    /// must never precede the release that clears it) keeps the value armed
    /// for a later tick; a disconnected channel clears it and marks the
    /// target unavailable, like every other KVM send.
    fn flush_pending_kvm_wheel(&mut self) {
        if self.pending_wheel == 0 || self.pending_button_len > 0 {
            return;
        }
        if self.pending_release_all || !self.kvm_active_state() || self.kvm_target_unavailable {
            return;
        }
        let (buttons, wheel) = (self.kvm_delivered_buttons, self.pending_wheel);
        let Some(sink) = self.get_kvm_sink_mut() else {
            return;
        };
        let send_result = sink.send_mouse_report(buttons, 0, 0, wheel);
        // The sink borrow ends with the send; the match arms may mutate self.
        match send_result {
            Ok(_) => {
                debug!("KVM: deferred wheel delivered");
                self.pending_wheel = 0;
            }
            Err(SinkError::Full) => {
                debug!("KVM: deferred wheel channel FULL — will retry");
            }
            Err(SinkError::Disconnected) => {
                warn!("KVM: deferred wheel channel DISCONNECTED — target unavailable");
                self.mark_target_unavailable();
                self.pending_wheel = 0;
            }
        }
    }

    /// Forward a mouse button press/release to the target, in the correct
    /// order: (a) update the tracked mask, (b) force-flush ALL pending
    /// motion with the OLD (delivered) button mask, (c) send the
    /// zero-motion button report with the NEW mask. A report that cannot be
    /// sent now (channel Full, or another report still queued) is enqueued in
    /// the pending button queue for retry in about_to_wait — every distinct
    /// state change keeps its own report, so a quick press→release over a
    /// saturated channel is never collapsed into one report. The first
    /// failure also snapshots the coalesced motion into pre_click_motion so
    /// the retry delivers it BEFORE the queued button reports.
    fn forward_mouse_button(&mut self, bit: u8, pressed: bool) {
        if pressed {
            self.kvm_mouse_buttons |= bit;
        } else {
            self.kvm_mouse_buttons &= !bit;
        }
        // Target gone (disconnected / unavailable): track the local state
        // only — nothing is queued or sent against a dead channel. Leaving
        // the unavailable state goes through toggle_to_active or a feed
        // switch, and both reset the local and delivered button masks.
        if self.kvm_target_unavailable {
            return;
        }
        // Reports are already queued (channel Full, an earlier report still
        // waiting) or a ReleaseAll is pending (it must go out first, e.g.
        // after a feed switch onto a shared channel): enqueue this state
        // change instead of trying to send it — sending now would overtake
        // the queued reports and break press/release order. The enqueue skips consecutive
        // duplicates and, when the ring is full, overwrites the newest
        // entry (the oldest press is never dropped before its release).
        // The pre-click snapshot taken when the first report failed is
        // preserved. (The KeyDown supersede path can enqueue without a
        // snapshot; snapshot (0,0) then just means the retry re-sends the
        // queued button reports.)
        if self.pending_button_len > 0 || self.pending_release_all || self.pre_click_motion != (0, 0) {
            debug!("KVM: button report queued — mask 0x{:02X} enqueued behind the pending queue", self.kvm_mouse_buttons);
            self.enqueue_pending_button_mask();
            return;
        }
        // Flush pending motion with the OLD delivered mask first so the
        // target sees motion-then-press, never press-then-drag.
        self.force_flush_kvm_mouse();
        // The force flush can stop early when the channel is Full, leaving
        // leftover motion in the bucket. If we tried the button now and the
        // worker had freed a slot in the meantime, the button would OVERTAKE
        // that leftover pre-click motion (the target would register the
        // press before the drag that caused it). Snapshot the leftover and
        // enqueue the button instead: the retry path delivers the snapshot
        // (old mask) BEFORE the queued masks, preserving motion-then-press.
        if self.kvm_pending_mouse_dx != 0 || self.kvm_pending_mouse_dy != 0 {
            debug!("KVM: force flush stopped early (channel full) — snapshotting leftover motion, queueing button 0x{:02X}", self.kvm_mouse_buttons);
            self.pre_click_motion = (self.kvm_pending_mouse_dx, self.kvm_pending_mouse_dy);
            self.kvm_pending_mouse_dx = 0;
            self.kvm_pending_mouse_dy = 0;
            self.enqueue_pending_button_mask();
            return;
        }
        let buttons = self.kvm_mouse_buttons;
        if let Some(result) = self
            .get_kvm_sink_mut()
            .map(|sink| sink.send_mouse_report(buttons, 0, 0, 0))
        {
            match result {
                Ok(_) => {
                    // The target now holds this mask. (The queue was empty
                    // on this path — the guard above enqueued instead.)
                    self.kvm_delivered_buttons = buttons;
                }
                Err(SinkError::Full) => {
                    debug!("KVM: mouse button report channel FULL — will retry");
                    self.enqueue_pending_button_mask();
                    // Snapshot the pre-click motion: the retry delivers it
                    // (OLD mask) BEFORE the queued button reports, so it
                    // cannot be starved by post-click motion accumulating
                    // in the normal bucket. Motion that arrives after the
                    // click stays in the normal bucket, held by the queue
                    // gate in flush_kvm_mouse.
                    self.pre_click_motion = (self.kvm_pending_mouse_dx, self.kvm_pending_mouse_dy);
                    self.kvm_pending_mouse_dx = 0;
                    self.kvm_pending_mouse_dy = 0;
                }
                Err(SinkError::Disconnected) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.clear_pending_button_queue();
                    self.pre_click_motion = (0, 0);
                    self.mark_target_unavailable();
                }
            }
        }
    }

    /// Enqueue the current button mask as a pending report (channel Full or
    /// another report still queued). Consecutive duplicates are skipped:
    /// the queued tail already carries this exact state. When the ring is
    /// full, the NEWEST entry is overwritten with the latest mask — the
    /// oldest (press) entry survives, so a press is never dropped before
    /// its release; intermediate states collapse but the final state is
    /// kept. Fixed-size ring — no heap allocation on the hot path.
    fn enqueue_pending_button_mask(&mut self) {
        let mask = self.kvm_mouse_buttons;
        // First report into an empty queue: any motion still in the bucket
        // happened BEFORE this button change, so move it into the pre-click
        // snapshot — the retry path sends the snapshot (old delivered mask)
        // ahead of the queued masks. Without this, enqueueing behind a
        // pending ReleaseAll (or from the KeyDown supersede path) let the
        // press land before the motion that preceded it, which the target
        // reads as a drag. Later enqueues leave the bucket alone: motion
        // after the first queued change is post-click motion.
        if self.pending_button_len == 0
            && (self.kvm_pending_mouse_dx != 0 || self.kvm_pending_mouse_dy != 0)
        {
            self.pre_click_motion.0 = self.pre_click_motion.0.saturating_add(self.kvm_pending_mouse_dx);
            self.pre_click_motion.1 = self.pre_click_motion.1.saturating_add(self.kvm_pending_mouse_dy);
            self.kvm_pending_mouse_dx = 0;
            self.kvm_pending_mouse_dy = 0;
        }
        if self.pending_button_len > 0 {
            let last = (self.pending_button_head + self.pending_button_len - 1) % PENDING_BUTTON_MASK_CAPACITY;
            if self.pending_button_masks[last] == mask {
                // Consecutive duplicate: the queued tail already carries it.
                return;
            }
        }
        if self.pending_button_len == PENDING_BUTTON_MASK_CAPACITY {
            let last = (self.pending_button_head + PENDING_BUTTON_MASK_CAPACITY - 1) % PENDING_BUTTON_MASK_CAPACITY;
            self.pending_button_masks[last] = mask;
            debug!("KVM: pending button queue full — newest entry overwritten with mask 0x{:02X}", mask);
            return;
        }
        let idx = (self.pending_button_head + self.pending_button_len) % PENDING_BUTTON_MASK_CAPACITY;
        self.pending_button_masks[idx] = mask;
        self.pending_button_len += 1;
    }

    /// Pop the OLDEST queued button mask (FIFO order). Callers must check
    /// `pending_button_len > 0` first.
    fn dequeue_pending_button_mask(&mut self) -> u8 {
        let mask = self.pending_button_masks[self.pending_button_head];
        self.pending_button_head = (self.pending_button_head + 1) % PENDING_BUTTON_MASK_CAPACITY;
        self.pending_button_len -= 1;
        mask
    }

    /// Drop every queued button mask (reset, feed switch, disconnect).
    fn clear_pending_button_queue(&mut self) {
        self.pending_button_head = 0;
        self.pending_button_len = 0;
    }

    /// Retry ReleaseAll commands that could not be flushed to an OLD target
    /// during a feed switch (its channel was Full). Each pending sender gets
    /// one non-blocking try_send per tick; delivered or disconnected senders
    /// are removed. Independent of the current target, so it runs before the
    /// kvm_target_unavailable gate in retry_pending_kvm_must_deliver.
    fn retry_old_target_releases(&mut self) {
        if self.pending_old_target_releases.is_empty() {
            return;
        }
        // retain() filters in place: no per-tick allocation while a release
        // is pending (this runs every about_to_wait).
        self.pending_old_target_releases.retain_mut(|sink| {
            match sink.release_all() {
                Ok(_) => {
                    debug!("KVM: old-target ReleaseAll retry succeeded");
                    false
                }
                // Still full — keep it pending and retry next tick.
                Err(SinkError::Full) => true,
                Err(SinkError::Disconnected) => {
                    warn!("KVM: old-target channel DISCONNECTED — pending release dropped");
                    false
                }
            }
        });
    }

    /// Retry pending must-deliver KVM commands and leftover coalesced mouse
    /// motion. These are critical and must not be dropped; retry until
    /// successful or disconnected. Called from `about_to_wait` each tick.
    ///
    /// Ordering matters: a queued mouse button report must not overtake
    /// coalesced motion that precedes the click (the target would see a drag
    /// with the button already held), nor jump ahead of a still-pending
    /// ReleaseAll. The button retry therefore first drains the pre-click
    /// motion snapshot (pre_click_motion, OLD delivered mask), then sends
    /// the queued button reports IN ORDER, one per successful try_send.
    /// Post-click motion stays in the normal bucket — the pending button
    /// queue gate in flush_kvm_mouse holds it until the queue drains. A
    /// still-pending ReleaseAll, a disconnect mid-retry, or a snapshot the
    /// channel refuses to accept defers the whole button retry to the next
    /// tick.
    fn retry_pending_kvm_must_deliver(&mut self) {
        // Old-target releases from feed switches are independent of the
        // current target, so retry them before the availability gate.
        self.retry_old_target_releases();

        if self.kvm_target_unavailable {
            return;
        }
        // Copy pending flags to avoid borrow conflicts
        let mut pending_toggle = self.pending_toggle_forward;
        let mut should_retry_release_all = self.pending_release_all;
        let mut should_retry_key_release = self.pending_key_release;
        let mut got_disconnected = false;
        // The sink is re-borrowed for each send rather than held or cloned:
        // flush_pre_click_motion needs &mut self between sends, and cloning a
        // boxed sink would allocate on every tick.

        // Retry the pending ToggleForward FIRST: the forwarding state
        // gates every other command, so it must not wait behind them.
        if let Some(value) = pending_toggle {
            if let Some(result) = self.get_kvm_sink_mut().map(|sink| sink.set_forwarding(value)) {
                match result {
                    Ok(_) => {
                        debug!("KVM: retry ToggleForward({}) succeeded", value);
                        pending_toggle = None;
                    }
                    Err(SinkError::Full) => {
                        // Still full, will retry next cycle
                    }
                    Err(SinkError::Disconnected) => {
                        warn!("KVM: channel DISCONNECTED — target unavailable, giving up on ToggleForward retry");
                        got_disconnected = true;
                        pending_toggle = None;
                    }
                }
            }
        }

        if should_retry_release_all || should_retry_key_release || self.pending_button_len > 0 {
            if self.get_kvm_sink().is_some() {
                // Retry pending ReleaseAll (highest priority)
                if should_retry_release_all {
                    match self.get_kvm_sink_mut().map(|sink| sink.release_all()) {
                        None => {}
                        Some(Ok(_)) => {
                            debug!("KVM: retry ReleaseAll succeeded");
                            should_retry_release_all = false;
                        }
                        Some(Err(SinkError::Full)) => {
                            // Still full, will retry next cycle
                        }
                        Some(Err(SinkError::Disconnected)) => {
                            warn!("KVM: channel DISCONNECTED — target unavailable, giving up on pending commands");
                            got_disconnected = true;
                            should_retry_release_all = false;
                            should_retry_key_release = false;
                            self.clear_pending_button_queue();
                        }
                    }
                }

                // Retry pending key release
                if should_retry_key_release && !should_retry_release_all {
                    match self.get_kvm_sink_mut().map(|sink| sink.release_keys()) {
                        None => {}
                        Some(Ok(_)) => {
                            debug!("KVM: retry ReleaseKeys succeeded");
                            should_retry_key_release = false;
                        }
                        Some(Err(SinkError::Full)) => {
                            // Still full, will retry next cycle
                        }
                        Some(Err(SinkError::Disconnected)) => {
                            warn!("KVM: channel DISCONNECTED — target unavailable, giving up on pending commands");
                            got_disconnected = true;
                            should_retry_release_all = false;
                            should_retry_key_release = false;
                            self.clear_pending_button_queue();
                        }
                    }
                }

                // Retry queued button reports: first drain the pre-click
                // motion snapshot (OLD delivered mask), then the queued
                // button reports IN ORDER. Pre-click motion must reach the
                // target BEFORE the buttons (otherwise the target sees the
                // press land before the drag that preceded it), and
                // post-click motion stays in the normal bucket — the
                // pending button queue gate in flush_kvm_mouse holds it
                // until the queue drains. A ReleaseAll still pending, a
                // disconnect mid-retry, or a snapshot the channel refuses
                // to accept defers the whole button retry to the next tick.
                if self.pending_button_len > 0 && !should_retry_release_all && !got_disconnected {
                    let mut snapshot_stuck = false;
                    loop {
                        if self.pre_click_motion == (0, 0) {
                            break;
                        }
                        let before = self.pre_click_motion;
                        self.flush_pre_click_motion();
                        if self.pre_click_motion == before {
                            // Channel refused (Full) or no sender: stop
                            // draining this tick and retry the snapshot
                            // (then the button) on the next tick.
                            snapshot_stuck = true;
                            break;
                        }
                    }
                    if !snapshot_stuck && !self.kvm_target_unavailable {
                        // Send the queued masks in order, one per
                        // successful try_send; stop on Full and continue
                        // from the same entry next tick. Each delivered
                        // mask becomes the mask the target holds, so a
                        // press queued before its release reaches the
                        // target as press-then-release.
                        while self.pending_button_len > 0 {
                            let mask = self.pending_button_masks[self.pending_button_head];
                            debug!("KVM: retrying mouse button report (buttons=0x{:02X})", mask);
                            match self.get_kvm_sink_mut().map(|sink| sink.send_mouse_report(mask, 0, 0, 0)) {
                                None => break,
                                Some(Ok(_)) => {
                                    debug!("KVM: retry mouse button report succeeded");
                                    self.dequeue_pending_button_mask();
                                    // The target now holds this mask.
                                    self.kvm_delivered_buttons = mask;
                                }
                                Some(Err(SinkError::Full)) => {
                                    // Still full: keep the rest queued and
                                    // continue from the same entry next tick.
                                    break;
                                }
                                Some(Err(SinkError::Disconnected)) => {
                                    warn!("KVM: channel DISCONNECTED — target unavailable, giving up on pending commands");
                                    got_disconnected = true;
                                    self.clear_pending_button_queue();
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        // Update flags after borrow is released
        if got_disconnected || self.kvm_target_unavailable {
            self.mark_target_unavailable();
            // The target is gone: clear every pending mouse item so the
            // "nothing is pending when the target is unavailable" invariant
            // holds — a later re-activation starts from a clean slate.
            // (Covers disconnects noticed mid-tick by the snapshot flush
            // too, which sets kvm_target_unavailable without got_disconnected.)
            self.clear_pending_button_queue();
            self.pre_click_motion = (0, 0);
            self.pending_wheel = 0;
        }
        self.pending_toggle_forward = pending_toggle;
        self.pending_release_all = should_retry_release_all;
        self.pending_key_release = should_retry_key_release;

        // A wheel deferred while a button report was pending (send_kvm_wheel)
        // goes out now. The helper self-gates (still-pending button, pending
        // ReleaseAll, disconnect, inactive) and runs every tick, so a wheel
        // whose button was delivered elsewhere is picked up here too.
        self.flush_pending_kvm_wheel();

        // Flush leftover coalesced mouse motion every tick: a >127 clamp
        // remainder and motion held back by the channel-headroom gate ONLY
        // drain here, so gating this on a button retry left the remote
        // cursor short of where the user stopped until the next mouse event.
        // Two guards stay: never overtake a still-pending ReleaseAll, and
        // stop on a disconnect. flush_kvm_mouse itself holds motion while a
        // button report is pending (pre-click motion goes via the snapshot).
        if !self.pending_release_all && !got_disconnected {
            self.flush_kvm_mouse(false);
        }
    }

    /// Best-effort flush of pending ReleaseAll/ReleaseKeys — called before a
    /// new key press is forwarded so the pending release for the PREVIOUS
    /// key state reaches the target before the new press replaces its state
    /// (an accepted SendKeys report REPLACES the chip's latched keyboard
    /// state, so a release that arrives after a newer press would release
    /// the key the user is now holding).
    ///
    /// Never blocks: try_send only. On `Full` the flags stay set and
    /// `about_to_wait` keeps retrying; the press-side supersede rule (see
    /// `apply_key_press_supersede`) then handles the case where the retry
    /// would arrive too late. On `Disconnected` the target is latched
    /// unavailable and both flags clear.
    fn flush_pending_key_releases(&mut self) {
        if !self.kvm_active_state() || self.kvm_target_unavailable {
            return;
        }
        if !self.pending_release_all && !self.pending_key_release {
            return;
        }
        if self.pending_release_all {
            match self.get_kvm_sink_mut().map(|sink| sink.release_all()) {
                None => return,
                Some(Ok(_)) => {
                    debug!("KVM: pending ReleaseAll flushed before key press");
                    self.pending_release_all = false;
                }
                Some(Err(SinkError::Full)) => {
                    debug!("KVM: pending ReleaseAll still FULL — leaving for about_to_wait retry");
                }
                Some(Err(SinkError::Disconnected)) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.mark_target_unavailable();
                    self.pending_release_all = false;
                    self.pending_key_release = false;
                }
            }
        }
        if self.pending_key_release {
            match self.get_kvm_sink_mut().map(|sink| sink.release_keys()) {
                None => {}
                Some(Ok(_)) => {
                    debug!("KVM: pending ReleaseKeys flushed before key press");
                    self.pending_key_release = false;
                }
                Some(Err(SinkError::Full)) => {
                    debug!("KVM: pending ReleaseKeys still FULL — leaving for about_to_wait retry");
                }
                Some(Err(SinkError::Disconnected)) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.mark_target_unavailable();
                    self.pending_release_all = false;
                    self.pending_key_release = false;
                }
            }
        }
    }

    /// Forward a key press to the target. The caller has already checked that
    /// KVM is Active and the window is focused. `key_text` is what winit
    /// reported for the press (built with [`key_text`]); the VNC sink turns it
    /// into a keysym, position-based sinks ignore it.
    fn forward_kvm_key_press(&mut self, code: winit::keyboard::KeyCode, key_text: KeyText) {
        // Ordering fix: a pending ReleaseAll/ReleaseKeys refers to
        // the PREVIOUS key state. Flush it to the target BEFORE
        // the new press goes out, so the target sees
        // release-then-press and a late retry in about_to_wait
        // can never release the key the user is now holding.
        self.flush_pending_key_releases();
        let mod_byte = self.input_manager.modifiers().to_mod_byte();
        // A refused press is never retried, so only acceptance matters
        // here — but E09-REQ-13 (story 9.3) makes `Disconnected` latch
        // the target unavailable: the sink contract says that error means
        // the worker died or the connection is gone. Full and the bare
        // `false` do not latch.
        let press_accepted = match self.get_kvm_sink_mut().map(|sink| sink.key_down_with_key_text(code, mod_byte, key_text)) {
            Some(Ok(true)) => true,
            Some(Err(SinkError::Disconnected)) => {
                warn!("KVM: channel DISCONNECTED — target unavailable");
                self.mark_target_unavailable();
                false
            }
            _ => false,
        };
        // An ACCEPTED press report replaced the target's keyboard state —
        // but only when the sink's presses replace state: a VNC press
        // does not (RFB KeyEvents accumulate; the server holds the key
        // until released), so a pending VNC release is not stale and must
        // survive. CH9329's SendKeys does replace state (plan P12).
        let replaces_state = self
            .get_kvm_sink()
            .map_or(true, |sink| sink.press_replaces_state());
        let (release_all, key_release, mouse_buttons) = apply_key_press_supersede(
            press_accepted && replaces_state,
            self.pending_release_all,
            self.pending_key_release,
        );
        self.pending_release_all = release_all;
        self.pending_key_release = key_release;
        if mouse_buttons {
            // The superseded ReleaseAll also owned the mouse-button
            // release: re-send the (now all-up) button mask so the
            // target's mouse buttons are not left stuck down.
            // Enqueued on the pending button queue — the retry
            // path in about_to_wait sends it in order.
            self.enqueue_pending_button_mask();
        }
    }

    /// Forward a key release to the target, clearing its latched key state.
    /// This is a must-deliver command: if Full, set pending flag for retry.
    fn forward_kvm_key_release(&mut self, code: winit::keyboard::KeyCode) {
        let mod_byte = self.input_manager.modifiers().to_mod_byte();
        if let Some(result) = self.get_kvm_sink_mut().map(|sink| sink.key_up(code, mod_byte)) {
            match result {
                Ok(_) => {
                    debug!("KVM: ReleaseKeys sent on key up");
                }
                Err(SinkError::Full) => {
                    debug!("KVM: ReleaseKeys channel FULL — will retry");
                    self.pending_key_release = true;
                }
                Err(SinkError::Disconnected) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.mark_target_unavailable();
                }
            }
        }
    }

    /// Update the triple-Ctrl gesture time window.
    pub fn set_toggle_window(&mut self, duration: Duration) {
        self.gesture_detector.set_window_duration(duration);
    }

    /// Get the current focus state.
    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// Whether control could be taken right now: with a KvmManager the
    /// active target must be enabled; the legacy single-target path always
    /// can. Split out so the hold-gesture tests drive the real gate.
    fn can_control(&self) -> bool {
        self.kvm_manager.as_ref().map_or(true, |m| m.active_target_enabled())
    }

    /// Whether a hold gesture may begin now: window focused, no list open,
    /// and control available — KVM already Active counts, a hold then takes
    /// control back. Split out so the tests drive the real gate.
    fn hold_may_start(&self) -> bool {
        self.focused && !self.list_open() && (self.kvm_active_state() || self.can_control())
    }

    /// Whether a quit key may be held now: window focused, control off, no
    /// list, panel or welcome page open, and no modifier held.
    fn quit_hold_may_start(&self) -> bool {
        self.focused
            && !self.list_open()
            && !self.kvm_active_state()
            && self.input_manager.modifiers() == crate::input::ModifiersState::default()
    }

    /// The hold in progress, for the overlay's countdown.
    fn hold_progress(&self) -> Option<HoldProgress> {
        let (held, started) = self.hold_gesture.running()?;
        let action = match held {
            Held::Quit(_) => HoldAction::Quit,
            Held::Control if self.kvm_active_state() => HoldAction::StopControl,
            Held::Control => HoldAction::StartControl,
        };
        Some(HoldProgress { action, started, hold: self.hold_gesture.hold_time() })
    }

    /// Close the app the clean way.
    fn request_shutdown(&self) {
        if let Some(proxy) = &self.event_loop_proxy {
            let _ = proxy.send_event(WindowCommand::Shutdown);
        }
    }

    /// Check the hold timer; called from `about_to_wait`, which the event
    /// loop runs on every ~16 ms wake-up. A completed control hold flips the
    /// KVM state; a quit key quits when it is let go. Returns whether the
    /// state flipped, and keeps the overlay's countdown current.
    fn poll_hold_gesture(&mut self, now: Instant) -> bool {
        let done = self.finish_hold(now);
        let progress = self.hold_progress();
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.set_hold_progress(progress);
        }
        done
    }

    fn finish_hold(&mut self, now: Instant) -> bool {
        if !self.focused || self.list_open() {
            // An open list cancels the hold (focus loss resets the detector
            // in set_focused); nothing toggles while either is the case.
            self.hold_gesture.cancel();
            return false;
        }
        if !self.hold_gesture.poll(now) {
            return false;
        }
        let new_state = match self.get_kvm_state() {
            KvmState::Passive => KvmState::Active,
            KvmState::Active => KvmState::Passive,
        };
        // The source may have become view only during the hold.
        if new_state == KvmState::Active && !self.can_control() {
            return false;
        }
        self.set_kvm_state(new_state);
        true
    }

    /// Set all configured device names (indexed by feed number).
    pub fn set_device_names(&mut self, names: Vec<String>) {
        self.device_names = names;
        // Update current device name if it matches an index
        if self.active_feed < self.device_names.len() {
            let name = &self.device_names[self.active_feed];
            if self.device_name != *name {
                debug!("Device name updated: '{}'", name);
                self.device_name = name.clone();
                if let Some(ref mut overlay) = self.overlay {
                    overlay.show_osd();
                }
            }
        }
    }

    /// Set per-device YUV color matrices (indexed by feed number).
    pub fn set_device_matrices(&mut self, matrices: Vec<device_manager::YuvColorMatrix>) {
        self.device_matrices = matrices;
    }

    /// Set per-device YUV color ranges (indexed by feed number).
    pub fn set_device_ranges(&mut self, ranges: Vec<device_manager::YuvColorRange>) {
        self.device_ranges = ranges;
    }

    /// Set the current device/capture card name for OSD display.
    pub fn set_device_name(&mut self, name: &str) {
        if self.device_name != name {
            debug!("Device name updated: '{}'", name);
            self.device_name = name.to_string();
            if let Some(ref mut overlay) = self.overlay {
                overlay.show_osd(); // briefly show OSD so user sees the new device
            }
        }
    }

    pub fn config(&self) -> &WindowConfig { &self.config }
    pub fn device_status(&self) -> DeviceStatus { self.device_status }

    pub fn set_device_status(&mut self, status: DeviceStatus) {
        if self.device_status != status {
            debug!("Device status: {:?} → {:?}", self.device_status, status);
            self.device_status = status;
            // Update overlay error state to match device status
            if let Some(ref mut overlay) = self.overlay {
                let error_state = match status {
                    DeviceStatus::Active => ErrorState::None,
                    DeviceStatus::Recovering => ErrorState::Reconnecting,
                    DeviceStatus::Lost => ErrorState::Disconnected,
                };
                overlay.set_error_state(error_state);
            }
        }
    }

    /// Update the network feed status line shown in the overlay
    /// (story 5.1). Pushed from the capture thread via
    /// `WindowCommand::SetNetworkStatus`; the overlay stores the latest
    /// value only — no I/O on the render path.
    pub fn set_network_status(&mut self, status: Option<NetworkFeedStatus>) {
        // E09-REQ-13 (story 9.3): a VNC or SPICE feed reporting Streaming
        // means its driver is live again — clear the input latch and the
        // per-connection mouse state so input flows on the new connection.
        // Only the ACTIVE target matters, and only the VNC or SPICE path:
        // the GameStream reconnect path has its own state machine and is
        // untouched (plan P7).
        let is_streaming = status == Some(NetworkFeedStatus::Streaming);
        if let Some(ref mut overlay) = self.overlay {
            overlay.set_network_status(status);
            // The live status overrides the active feed's dot in the feeds list.
            self.list_sections_dirty = true;
        }
        if is_streaming {
            let active_is_driver = self
                .kvm_manager
                .as_ref()
                .is_some_and(|manager| manager.active_target_is_driver());
            // Story 9.3 review C8: a SetNetworkStatus carries no source, so
            // a Streaming queued while VNC or SPICE feed A was active can
            // land after the user switched to feed B — while B is still
            // connecting. Only clear the latch when the ACTIVE VNC or SPICE
            // sink already has a live input channel (queue_load answers
            // Some); an offline sink means the Streaming is stale and B's
            // owed releases must survive.
            let active_sink_online = self
                .get_kvm_sink()
                .and_then(|sink| sink.queue_load())
                .is_some();
            if active_is_driver && active_sink_online {
                self.kvm_target_unavailable = false;
                self.pending_release_all = false;
                self.pending_key_release = false;
                // Includes kvm_last_mouse_pos, the pending button queue,
                // pre-click motion and the accumulated wheel.
                self.reset_kvm_mouse_state();
            }
        }
    }

    /// Capture-problem line for the overlay (ticket 10), pushed by the
    /// capture thread via [`WindowCommand::SetCaptureProblem`]: why the
    /// active source could not start. `Some(text)` shows it centred on the
    /// video area; `None` clears it. Stored on the overlay only — no I/O on
    /// the event-loop path.
    pub fn set_capture_problem(&mut self, problem: Option<String>) {
        if let Some(ref mut overlay) = self.overlay {
            overlay.set_capture_problem(problem);
        }
    }

    pub fn active_feed(&self) -> usize { self.active_feed }

    /// Start on `index` (a 0-based device index) instead of feed 0, e.g. the
    /// feed remembered from the last run. Out-of-range indexes are ignored.
    /// Call before `set_device_names` so the OSD name follows. Does not
    /// trigger a save.
    pub fn set_initial_feed(&mut self, index: usize) {
        if index < self.device_count {
            self.active_feed = index;
            self.list_sections_dirty = true;
        }
    }

    /// Install the saver that persists the active feed on every switch. It
    /// is stopped (and flushed) when the window manager is dropped.
    pub fn set_state_saver(&mut self, saver: crate::state_saver::StateSaver) {
        self.state_saver = Some(saver);
    }

    /// Flush the pending must-deliver KVM state to the CURRENT target before
    /// the target changes (feed switch, live source-list change). The pending
    /// flags (ReleaseAll / ReleaseKeys / mouse-button resend) belong to the
    /// OLD target, and any key/button still held was pressed on the OLD
    /// target.
    ///
    /// Ordering fix: best-effort flush a ReleaseAll to the current sink NOW —
    /// while `get_kvm_sink_mut()` still points at the old target. This used to
    /// be gated on the pending flags alone: a key or button held WITHOUT a
    /// pending flag stayed stuck down on the OLD target, and the tracked
    /// button mask leaked into the NEW target's first report. A retry after
    /// the switch would deliver a stale release to the NEW target, which never
    /// saw the key presses, so nothing is re-armed here.
    /// A pending old-target ReleaseAll on the channel the (new) active
    /// target also uses becomes the active target's own pending release, so
    /// it is ordered with that target's input instead of firing after a
    /// later key press and releasing a held key.
    fn reclaim_pending_release_for_active(&mut self) {
        if self.pending_old_target_releases.is_empty() {
            return;
        }
        if let Some(new_sink) = self.get_kvm_sink().map(|sink| sink.clone_sink()) {
            let before = self.pending_old_target_releases.len();
            self.pending_old_target_releases
                .retain(|p| !p.same_channel(new_sink.as_ref()));
            if self.pending_old_target_releases.len() != before {
                self.pending_release_all = true;
            }
        }
    }

    fn flush_release_before_target_change(&mut self) {
        let kvm_busy = self.kvm_active_state()
            || self.kvm_mouse_buttons != 0
            || self.pending_release_all
            || self.pending_key_release
            || self.pending_button_len > 0;
        if kvm_busy {
            if let Some(result) = self.get_kvm_sink_mut().map(|sink| sink.release_all()) {
                match result {
                    Ok(_) => {
                        debug!("KVM: target change — ReleaseAll flushed to old target");
                    }
                    Err(SinkError::Full) => {
                        // Do NOT drop it: a held key would stay stuck on
                        // the old target. Keep the release for the OLD
                        // target's sender and retry it every tick until
                        // it is delivered or that channel disconnects.
                        warn!("KVM: target change — channel FULL, old-target ReleaseAll kept pending for retry");
                        // One entry per channel: repeated switches away
                        // from a still-Full target must not stack copies.
                        if let Some(old_sink) = self.get_kvm_sink().map(|sink| sink.clone_sink()) {
                            if !self
                                .pending_old_target_releases
                                .iter()
                                .any(|p| p.same_channel(old_sink.as_ref()))
                            {
                                self.pending_old_target_releases.push(old_sink);
                            }
                        }
                    }
                    Err(SinkError::Disconnected) => {
                        warn!("KVM: target change — channel DISCONNECTED, old-target release dropped");
                    }
                }
            }
        }
        // Always drop every pending flag and reset tracked mouse state,
        // even when nothing was pending: a held key/button carries no
        // flag of its own, and the old target's masks must not survive
        // the change.
        self.pending_release_all = false;
        self.pending_key_release = false;
        self.clear_pending_button_queue();
        self.pending_toggle_forward = None;
        self.reset_kvm_mouse_state();
    }

    /// Window side of [`crate::live_apply::LiveChange::Sources`]: apply a new
    /// runtime source list without a restart. `old_rt` / `new_rt` are the
    /// enabled sources before and after, in order.
    ///
    /// Order of operations: flush the old target's pending KVM releases,
    /// follow the active source by name (a rename keeps the active source),
    /// reconcile the KVM targets (releasing every removed target's sink —
    /// never a CH9329 configuration command), rebuild the feed tables, names
    /// and running-by-id list, then tell the capture thread the new list.
    /// Never blocks: the capture command is try_sent and kept pending when
    /// the channel is full ([`Self::retry_pending_capture_apply`]).
    fn apply_sources(
        &mut self,
        old_rt: &[pouncelot_config::ConfigDevice],
        new_rt: &[pouncelot_config::ConfigDevice],
    ) {
        // The pending must-deliver flags belong to the OLD target: flush a
        // ReleaseAll while the sink still points at it, exactly as a feed
        // switch does before it changes the target.
        self.flush_release_before_target_change();

        let old_names: Vec<String> = old_rt.iter().map(|d| d.name.clone()).collect();
        let new_names: Vec<String> = new_rt.iter().map(|d| d.name.clone()).collect();
        let old_index = self.active_feed;
        let old_active_name = old_names.get(old_index).cloned().unwrap_or_default();

        // Follow the active source by name; a rename counts as the same
        // source under a new name, so it is kept and followed.
        let diff = crate::live_apply::diff_sources(old_rt, new_rt, None);
        let mut new_active = device_manager::remap_active_feed(&old_names, &new_names, Some(old_index));
        if new_active.is_none() {
            if let Some((_, to)) = diff.renamed.iter().find(|(from, _)| *from == old_active_name) {
                new_active = new_names.iter().position(|n| n == to);
            }
        }
        let new_active = new_active.unwrap_or(0);
        let new_active_name = new_names.get(new_active).cloned().unwrap_or_default();

        // A different source becomes active (or the list emptied): closing
        // the settings panel must not re-enable KVM on a different PC. The
        // same source under a new name is not a target change.
        let same_source = new_active_name == old_active_name
            || diff
                .renamed
                .iter()
                .any(|(from, to)| *from == old_active_name && *to == new_active_name);
        let active_changed = new_rt.is_empty() || !same_source;
        if active_changed {
            // The old feed's app menu belongs to a source that is gone; the
            // capture thread publishes the new feed's list once it connects.
            self.set_app_list(false, Vec::new(), None);
            self.panel_resume_kvm = false;
            self.hold_gesture.cancel();
        }

        // KVM: rebuild the target list around the new sources. A removed
        // target keeps its input path until released, so flush every removed
        // target's sink before dropping it (release_all only — the app never
        // writes CH9329 configuration).
        if let Some(manager) = self.kvm_manager.as_mut() {
            let removed = manager.reconcile(old_rt, new_rt, (!new_rt.is_empty()).then_some(new_active));
            for mut target in removed {
                match target.sink.release_all() {
                    Ok(_) => {
                        debug!("KVM: source list change — ReleaseAll flushed to removed target '{}'", target.name);
                    }
                    Err(SinkError::Full) => {
                        // Keep the release for the removed target's channel
                        // and retry until delivered or disconnected. One
                        // entry per channel, as in a feed switch.
                        warn!("KVM: source list change — channel FULL, removed target '{}' ReleaseAll kept pending", target.name);
                        let clone = target.sink.clone_sink();
                        if !self
                            .pending_old_target_releases
                            .iter()
                            .any(|p| p.same_channel(clone.as_ref()))
                        {
                            self.pending_old_target_releases.push(clone);
                        }
                    }
                    Err(SinkError::Disconnected) => {
                        warn!("KVM: source list change — channel DISCONNECTED, removed target '{}' release dropped", target.name);
                    }
                }
            }
            if !new_rt.is_empty() {
                if let Err(e) = manager.switch_target(new_active) {
                    warn!("KVM: source list change — target switch failed: {}", e);
                }
                manager.reset_mouse_state(new_active);
            }
        }
        // KVM state is per target: the new one may be Passive.
        self.sync_shortcut_inhibit();
        self.reclaim_pending_release_for_active();

        // The target changed: clear accumulated mouse state (the stale
        // position and pending deltas belong to the previous target) and
        // reset the disconnect latch so the new target can be used again.
        self.kvm_pending_mouse_dx = 0;
        self.kvm_pending_mouse_dy = 0;
        self.kvm_last_mouse_pos = None;
        self.kvm_target_unavailable = false;
        self.wheel_steps = WheelSteps::default();

        // Rebuild the window's view of the source list.
        self.device_count = new_rt.len();
        self.active_feed = new_active;
        let overrides: Vec<_> = new_rt.iter().map(crate::live_apply::feed_color_override).collect();
        self.set_device_matrices(overrides.iter().map(|(m, _)| *m).collect());
        self.set_device_ranges(overrides.iter().map(|(_, r)| *r).collect());
        self.feed_table.reconfigure(new_rt.iter().map(crate::live_apply::feed_info).collect());
        // By-id of each running source, in feed order, as `set_app_config`
        // builds it.
        self.running_by_ids = new_rt.iter().map(|d| d.by_id.clone()).collect();
        if self.claims_stop_tx.is_some() {
            // Ticket 10: the feeds list is open and the source list changed:
            // re-check claims against the new list (after `running_by_ids`
            // is rebuilt, so the worker sees the new paths).
            self.start_claims_worker();
        }
        self.set_device_names(new_names.clone());
        // The OSD name follows the active source; an empty list has none.
        self.set_device_name(new_names.get(new_active).map(String::as_str).unwrap_or(""));
        if new_rt.is_empty() {
            self.last_frame = None;
        }
        // The renderer's conversion follows the new active source.
        if let (Some(renderer), Some(matrix), Some(range)) = (
            self.renderer.as_mut(),
            self.device_matrices.get(new_active).copied(),
            self.device_ranges.get(new_active).copied(),
        ) {
            renderer.set_active_settings(matrix, range);
        }

        // The active source or its position changed: persist the new index.
        if new_active != old_index || active_changed {
            if let Some(saver) = &self.state_saver {
                saver.request_save(new_active);
            }
        }

        // The feeds list rows, presence and the "no sources" hint follow the
        // new list.
        self.list_sections_dirty = true;
        self.refresh_panel_presence();
        if let Some(ref mut overlay) = self.overlay {
            overlay.show_osd();
            if active_changed {
                overlay.show_source_notice();
            }
        }
        self.sync_top_bar();

        // Tell the capture thread the new list.
        self.send_capture_apply(
            crate::live_apply::CaptureCommand::ApplySources {
                epoch: self.capture_epoch + 1,
                devices: new_rt.to_vec(),
                active: (!new_rt.is_empty()).then_some(new_active),
            },
        );
    }

    /// Send an `ApplySources` command to the capture thread. Never blocks: a
    /// full channel keeps the command in [`Self::pending_capture_apply`],
    /// replacing any older one — the newest list wins and its epoch keeps the
    /// capture thread's view newest — until
    /// [`Self::retry_pending_capture_apply`] delivers it.
    fn send_capture_apply(&mut self, cmd: crate::live_apply::CaptureCommand) {
        self.capture_epoch += 1;
        // An apply supersedes any in-flight switch: a rejection of a switch
        // sent before it is stale from now on.
        self.switch_seq += 1;
        if let crate::live_apply::CaptureCommand::ApplySources { epoch, .. } = cmd {
            debug!("Capture: applying source list (epoch {})", epoch);
        }
        let Some(ref tx) = self.feed_switch_tx else {
            return;
        };
        match tx.try_send(cmd) {
            Ok(()) => {}
            Err(crossbeam_channel::TrySendError::Full(kept)) => {
                debug!("Capture channel full — ApplySources kept pending for retry");
                self.pending_capture_apply = Some(kept);
            }
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                warn!("Capture channel DISCONNECTED — ApplySources dropped");
            }
        }
    }

    /// Retry the pending [`crate::live_apply::CaptureCommand::ApplySources`]
    /// a full capture channel refused. Delivered or disconnected: dropped.
    /// Still full: kept for the next tick. Called from `about_to_wait` and
    /// before any other capture command is sent, so an apply is never
    /// overtaken.
    fn retry_pending_capture_apply(&mut self) {
        let Some(cmd) = self.pending_capture_apply.take() else {
            return;
        };
        let Some(ref tx) = self.feed_switch_tx else {
            self.pending_capture_apply = Some(cmd);
            return;
        };
        match tx.try_send(cmd) {
            Ok(()) => {
                debug!("Capture: pending ApplySources delivered");
            }
            Err(crossbeam_channel::TrySendError::Full(kept)) => {
                self.pending_capture_apply = Some(kept);
            }
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                warn!("Capture channel DISCONNECTED — pending ApplySources dropped");
            }
        }
    }

    /// Send a capture-thread command without blocking, never overtaking a
    /// pending [`crate::live_apply::CaptureCommand::ApplySources`]: flush it
    /// first; if the channel is still full, fold a `Switch` into the pending
    /// apply's `active` index instead of queueing it — the apply carries the
    /// new source list, so the switch's index refers to that list, and the
    /// capture thread honours the apply's `active` when it delivers it.
    fn send_capture_command(&mut self, mut cmd: crate::live_apply::CaptureCommand) {
        use crate::live_apply::CaptureCommand;
        // Every switch carries a fresh sequence number: a rejection is only
        // honoured while it is still the window's latest switch.
        if let CaptureCommand::Switch { seq, .. } = &mut cmd {
            self.switch_seq += 1;
            *seq = self.switch_seq;
        }
        if self.pending_capture_apply.is_some() {
            self.retry_pending_capture_apply();
            // Still pending: fold a Switch into the apply's active index.
            if let CaptureCommand::Switch { feed, .. } = &cmd {
                if let Some(CaptureCommand::ApplySources { active, .. }) = &mut self.pending_capture_apply {
                    debug!("Capture channel still full: folding feed switch {} into the pending ApplySources", feed);
                    *active = Some(*feed);
                    return;
                }
            }
            // Otherwise the pending apply was delivered (or the command is
            // not a Switch): fall through and send normally.
        }
        if let Some(ref tx) = self.feed_switch_tx {
            match tx.try_send(cmd) {
                Ok(()) => {}
                Err(crossbeam_channel::TrySendError::Full(_)) => {
                    // Only ApplySources is kept pending; a full Switch or
                    // RetrySource is dropped, as before (the next password
                    // save signals again).
                    debug!("Capture channel full — Switch/RetrySource dropped");
                }
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                    warn!("Capture channel DISCONNECTED — command dropped");
                }
            }
        }
    }

    pub fn switch_feed(&mut self, feed: usize) {
        // `feed` is a user-facing feed number (1-based). Convert to device index (0-based).
        let device_index = if feed >= 1 && feed <= self.device_count { feed - 1 } else { return };
        if device_index != self.active_feed {
            self.change_feed_state(device_index);
            // Flash feed ID in overlay (display as 1-based number) — only for
            // a user's switch: a rejected switch restores state via
            // [`Self::on_switch_rejected`] without the confirmation flash.
            if let Some(ref mut overlay) = self.overlay {
                overlay.flash_feed_id(feed);
                overlay.show_pulse(crate::overlay::FeedbackColor::Green);
                overlay.show_osd();
                overlay.show_source_notice();
            }
            // Send feed switch command to capture thread (non-blocking; a
            // pending ApplySources is never overtaken). The seq placeholder
            // is stamped by `send_capture_command`.
            self.send_capture_command(crate::live_apply::CaptureCommand::Switch {
                feed: device_index,
                seq: 0,
            });
        } else {
            // Re-selecting the active feed: forward it anyway. The capture
            // thread ignores it unless the feed is a GameStream feed whose
            // session has died, in which case it reconnects.
            self.send_capture_command(crate::live_apply::CaptureCommand::Switch {
                feed: device_index,
                seq: 0,
            });
        }
    }

    /// Move the window's feed-dependent state to `device_index` (0-based):
    /// active_feed, KVM target, device name, YUV color settings, state.yaml
    /// and the list caches. Shared by [`Self::switch_feed`] (a user switch —
    /// the caller then commands the capture thread) and the restoration
    /// after the capture thread rejected a switch
    /// ([`Self::on_switch_rejected`]), which only restores state and sends
    /// no capture command.
    fn change_feed_state(&mut self, device_index: usize) {
        let now = Instant::now();
        debug!("Switching feed: {} → {} (device index {})", self.active_feed + 1, device_index + 1, device_index);
        // A hold was meant for the source it began on.
        self.hold_gesture.cancel();

        // The pending must-deliver flags (ReleaseAll / ReleaseKeys /
        // mouse-button resend) belong to the OLD target: flush them to
        // the current sink while it still points there, then drop every
        // pending flag and reset the tracked mouse state.
        self.flush_release_before_target_change();
        // Switch KVM target (per-target CH9329 management — Story F.1).
        if let Some(ref mut manager) = self.kvm_manager {
            if let Err(e) = manager.switch_target(device_index) {
                warn!("KVM switch failed: {}", e);
            }
        }
        // KVM state is per target: the new one may be Passive.
        self.sync_shortcut_inhibit();

        // Reset mouse tracking for the new target.
        if let Some(ref mut manager) = self.kvm_manager {
            manager.reset_mouse_state(device_index);
        }

        // If the NEW target's channel still has an old-target release
        // pending (switched back to it, legacy single-sender mode, or two
        // feeds sharing one CH9329), that entry now belongs to the current
        // target. Leaving it in the old-target list would let it land
        // AFTER a fresh key press and release a key the user is holding.
        // Hand it to the current target's must-deliver ReleaseAll instead,
        // which key presses supersede.
        self.reclaim_pending_release_for_active();

        // Target changed: clear accumulated mouse state (the stale
        // position and pending deltas belong to the previous target) and
        // reset the disconnect latch so the new target can be used again.
        self.kvm_pending_mouse_dx = 0;
        self.kvm_pending_mouse_dy = 0;
        self.kvm_last_mouse_pos = None;
        self.kvm_target_unavailable = false;
        // The wheel fraction belongs to the previous target too.
        self.wheel_steps = WheelSteps::default();

        self.active_feed = device_index;
        if let Some(saver) = &self.state_saver {
            saver.request_save(device_index);
        }
        // The active row's dot and "active" mark in the feeds list moved.
        self.list_sections_dirty = true;
        // Update device name and YUV matrix for OSD if we have names configured
        if device_index < self.device_names.len() {
            let new_name = &self.device_names[device_index];
            if self.device_name != *new_name {
                debug!("Device name changed on feed switch: '{}'", new_name);
                self.device_name = new_name.clone();
            }
        }
        // Switch YUV color matrix AND range for the target feed (if renderer is ready)
        if device_index < self.device_matrices.len() && device_index < self.device_ranges.len() {
            if let Some(ref mut renderer) = self.renderer {
                renderer.set_active_settings(
                    self.device_matrices[device_index],
                    self.device_ranges[device_index],
                );
            }
        }
        self.latency_tracker.record_transition(now);
        // Update KVM connection status in overlay for the new target
        self.update_kvm_connection_status();
    }

    /// The capture thread rejected the pending switch (Busy / open failure)
    /// and is still streaming `active` (device index, 0-based) — ticket 10
    /// review. Restore the window's feed state to that feed through the same
    /// code path a normal switch uses, so the feeds list, OSD name, KVM
    /// target and color settings follow the feed that actually runs instead
    /// of the rejected target. Runs on the winit thread via
    /// [`WindowCommand::SwitchRejected`]. Sends NO capture command (the
    /// capture thread already keeps the old feed), does not flash the
    /// switch confirmation, and leaves the capture-problem notice visible.
    /// The capture thread publishes the kept feed's network status right
    /// after the rejection.
    ///
    /// `seq` is the sequence number the failed switch carried and `epoch`
    /// the source-list epoch the capture thread had applied. A rejection
    /// that is no longer the window's latest switch (a newer switch or an
    /// apply superseded it) or predates the current epoch is stale: the
    /// window already moved on, and restoring here would desync it from
    /// the running video. Returns whether the state was restored.
    pub fn on_switch_rejected(&mut self, active: usize, seq: u64, epoch: u64) -> bool {
        if seq != self.switch_seq {
            debug!(
                "Ignoring stale SwitchRejected (seq {} vs latest {})",
                seq, self.switch_seq
            );
            return false;
        }
        if epoch != self.capture_epoch {
            debug!(
                "Ignoring stale SwitchRejected (epoch {} vs current {})",
                epoch, self.capture_epoch
            );
            return false;
        }
        if active >= self.device_count || active == self.active_feed {
            debug!(
                "Switch rejected, but the window is already on feed {} (device index {})",
                self.active_feed + 1, active
            );
            return false;
        }
        info!(
            "Switch to feed {} rejected; staying on feed {} (device index {})",
            self.active_feed + 1, active + 1, active
        );
        self.change_feed_state(active);
        if let Some(ref mut overlay) = self.overlay {
            // Nothing was switched in the end.
            overlay.cancel_source_notice();
        }
        true
    }

    pub fn latency_tracker(&self) -> &TriggerLatencyTracker { &self.latency_tracker }
    pub fn input_manager(&self) -> &InputManager { &self.input_manager }
    pub fn input_manager_mut(&mut self) -> &mut InputManager { &mut self.input_manager }

    /// Set the drop counter shared with the capture thread.
    /// The capture thread increments this when frames are dropped due to channel overflow.
    pub fn set_drop_counter(&mut self, counter: Arc<AtomicU64>) {
        self.drop_counter = Some(counter);
    }

    /// Set the telemetry recorder callback for PipelineEnd timestamp recording.
    ///
    /// When set, this callback is called before each surface_texture.present()
    /// to record the PipelineEnd stage timestamp. The same LatencyLogger instance
    /// should be shared with capture threads via VideoCapture::set_logger()
    /// so that frame-level correlation works across threads.
    pub fn set_telemetry_recorder(&mut self, recorder: Option<TelemetryRecorder>) {
        self.telemetry_recorder = recorder;
    }

    /// Update overlay instability indicator based on recent frame drop rate.
    /// Shows a yellow border when drops exceed threshold within the last second.
    fn update_instability_indicator(&mut self) {
        if let (Some(counter), Some(ref mut overlay)) = (&self.drop_counter, &mut self.overlay) {
            // Read current drop count and reset for next measurement window
            let drops = counter.swap(0, Ordering::Relaxed);
            // Show yellow border when more than 5 frames dropped in the last second
            // (at 60fps, this means >8% frame loss - clearly unstable)
            if drops > 5 {
                overlay.set_instability(true);
            } else {
                overlay.set_instability(false);
            }
        }
    }

    pub fn show(&mut self) {
        if let Some(window) = &self.window { window.set_visible(true); self.visible = true; }
    }
    pub fn hide(&mut self) {
        if let Some(window) = &self.window { window.set_visible(false); self.visible = false; }
    }
    pub fn is_visible(&self) -> bool { self.visible }

    pub fn size(&self) -> (u32, u32) {
        if let Some(window) = &self.window {
            let size = window.inner_size();
            (size.width, size.height)
        } else {
            (self.config.width, self.config.height)
        }
    }

    /// Handle a window resize by updating the renderer's surface configuration.
    pub fn resize_renderer(&mut self, width: u32, height: u32) {
        if let Some(renderer) = &mut self.renderer {
            renderer.resize(width, height);
        }
        debug!("Window resized to {}x{}", width, height);
    }

    /// Store an incoming frame for rendering on the next render cycle.
    /// Replaces any previously stored frame.
    pub fn handle_frame(&mut self, frame: IncomingFrame) {
        debug!("Storing frame: {}x{} (Y={} bytes, UV={} bytes)", frame.width, frame.height, frame.y_plane.len(), frame.uv_plane.len());
        let is_yuyv = !frame.uv_plane.is_empty();
        if let Some(ref mut overlay) = self.overlay {
            overlay.update_osd_info(&self.device_name, frame.width, frame.height, is_yuyv);
            if self.last_frame.is_none() {
                overlay.show_source_notice(); // the first picture
            }
        }

        // Use config-specified YUV color range — no auto-detection.
        // Auto-detection was unreliable because FFmpeg's NV12 decode remaps
        // limited-range data to full-range bytes before we can analyze them,
        // causing false positive Full detections on standard HDMI content.
        if !frame.y_plane.is_empty() && frame.uv_plane.len() >= 2 {
            let idx = self.active_feed;
            let range = self.device_ranges.get(idx)
                .copied()
                .unwrap_or(self.yuv_color_range);
            let matrix = self.device_matrices.get(idx)
                .copied()
                .unwrap_or(device_manager::YuvColorMatrix::Bt709);

            // Log Y plane stats once for manual diagnostics if needed.
            // Look for: very narrow span (< 10) suggests corrupt/blank data;
            // typical desktop content should have span > 50.
            if !frame.y_plane.is_empty() && frame.y_plane.len() >= 64 {
                let mut min_y: u32 = 255;
                let mut max_y: u32 = 0;
                for i in (0..std::cmp::min(frame.y_plane.len(), 1024)).step_by(16) {
                    min_y = min_y.min(frame.y_plane[i] as u32);
                    max_y = max_y.max(frame.y_plane[i] as u32);
                }
                debug!(
                    "Y plane stats [feed {}, range={:?}]: Y=[{:?}, {:?}] span={}",
                    idx, range, min_y, max_y, max_y.saturating_sub(min_y)
                );
            }

            // Ensure renderer pipeline matches config.
            if let Some(ref mut renderer) = self.renderer {
                renderer.set_active_settings(matrix, range);
            }
        }

        self.last_frame = Some((frame.width, frame.height, frame.y_plane, frame.uv_plane));
    }

    /// Check if there is a stored frame to render.
    pub fn has_pending_frame(&self) -> bool {
        self.last_frame.is_some()
    }

    /// Run the winit event loop, processing frames from the capture thread
    /// and device state changes from the device monitor.
    ///
    /// Registers SIGINT/SIGTERM handlers that send `WindowCommand::Shutdown`
    /// via the event loop proxy, enabling graceful shutdown.
    ///
    /// # Arguments
    ///
    /// * `frame_receiver` - A `crossbeam::channel::Receiver<IncomingFrame>` for
    ///   receiving frames from the capture thread.
    /// * `device_state_receiver` - A `std::sync::mpsc::Receiver<DeviceStateRequest>`
    ///   for receiving device state changes from the device monitor.
    /// * `redraw_proxy_holder` - Shared holder for the EventLoopProxy, set before
    ///   the event loop starts so the capture thread can use it to wake the loop.
    pub fn run(
        mut self,
        frame_receiver: Receiver<IncomingFrame>,
        device_state_receiver: std::sync::mpsc::Receiver<DeviceStateRequest>,
        redraw_proxy_holder: std::sync::Arc<std::sync::Mutex<Option<winit::event_loop::EventLoopProxy<WindowCommand>>>>,
    ) -> Result<(), winit::error::EventLoopError> {
        info!("Starting winit event loop (WaitUntil mode - timeout-based idle)");
        self.frame_receiver = Some(frame_receiver);
        self.device_state_receiver = Some(device_state_receiver);
        // Propagate rather than .expect: without a usable display, build()
        // fails and panicking here gives the user no actionable message.
        let event_loop = EventLoop::with_user_event().build()?;
        // Use WaitUntil with a ~16ms timeout (one frame interval at 60fps).
        // This ensures the event loop sleeps when idle but wakes periodically
        // to check for pending frames. Combined with request_redraw() from
        // the capture thread, this gives responsive rendering without spinning.
        // See: https://github.com/rust-windowing/winit/issues/1610
        let proxy = event_loop.create_proxy();
        self.event_loop_proxy = Some(proxy.clone());
        // Make the proxy available to the capture thread via the shared holder.
        // Poison-safe: a poisoned lock still carries a valid proxy option.
        *redraw_proxy_holder.lock().unwrap_or_else(|e| e.into_inner()) = Some(proxy.clone());
        // Also expose to the global signal handler (for graceful `kill` shutdown).
        // Poison-safe: if a previous writer panicked, the stored proxy is
        // still usable — recover it instead of panicking the event-loop
        // setup path (no .unwrap() in production code).
        *super::SIGNAL_PROXY.lock().unwrap_or_else(|e| e.into_inner()) = Some(proxy.clone());
        #[cfg(target_os = "macos")]
        crate::mac_quit::install();
        // Config watcher (ticket 12): applies settings saved in another
        // window. Started here because it needs the event-loop proxy; the
        // config path was set before run(). A failed watch must not stop the
        // app: it simply runs without live config sync.
        if let Some(path) = self.config_path.clone() {
            let known = self.config_snapshot.clone();
            let proxy = proxy.clone();
            match crate::config_watch::start(path, known, move |config, fp| {
                if let Err(e) = proxy.send_event(WindowCommand::ConfigChangedOnDisk(config, fp)) {
                    warn!("Config watcher: event loop gone, cannot deliver change: {e}");
                }
            }) {
                Ok(watcher) => self.config_watcher = Some(watcher),
                Err(e) => warn!("Config watcher: not started: {e}"),
            }
        }

        let mut handler = WindowAppHandler::new(self);
        event_loop.run_app(&mut handler)?;
        info!("Event loop exited");
        Ok(())
    }
}

struct WindowAppHandler {
    wm: WindowManager,
    /// egui context for processing keyboard events (Tab cycling, number keys).
    egui_ctx: egui::Context,
    /// egui-wgpu renderer for painting the egui overlay output. Created lazily
    /// on the first frame (needs the actual surface format) and recreated only
    /// if the surface format changes (compositor switch).
    egui_renderer: Option<egui_wgpu::Renderer>,
    /// Surface texture format the cached `egui_renderer` was created for.
    egui_renderer_format: Option<wgpu::TextureFormat>,
    /// Monotonic process-start reference for egui's animation clock.
    egui_start: Instant,
    /// Whether a timed overlay element (OSD / feedback / KVM toggle flash) was
    /// live during the previous frame. Used to force one extra redraw on the
    /// live→not-live transition so the overlay gets cleared.
    overlay_was_live: bool,
    /// Whether the cursor dot was drawn in the previous frame. One extra
    /// redraw is forced on the visible→invisible transition so the dot gets
    /// cleared even when no video frames arrive.
    cursor_dot_was_live: bool,
    /// Track whether we have a new frame to render - skip render pass if nothing changed.
    frame_dirty: bool,
    /// When egui asked for another pass (a popup's sizing pass, a text
    /// cursor blink, an animation): the next frame is owed at this time.
    /// Without it a combo box opened on a no-video screen never appears,
    /// because nothing else marks the frame dirty.
    egui_repaint_at: Option<Instant>,
    /// The key that switched full screen and the time of its last event, until
    /// it is released (see [`Self::fullscreen_key_still_held`]).
    fullscreen_key_held: Option<(PhysicalKey, Instant)>,
    /// Set when a new capture frame was collected this tick; cleared by
    /// render() after the frame textures are uploaded. Re-renders that only
    /// repaint the overlay must NOT re-upload the (unchanged) frame textures.
    new_frame_pending: bool,
    /// Reference instant for the 16ms overlay-redraw throttle: the last time
    /// an overlay-driven redraw was requested.
    last_overlay_redraw: Instant,
    /// Overlay `state_generation` as of the last render. A change means some
    /// overlay state changed (error / instability / KVM status, or a timed
    /// element starting: OSD shown, feed flash, pulse, KVM toggle), which must
    /// trigger a repaint even without video frames.
    last_overlay_generation: u64,
    /// Bitmask of the active edge indicators at the last about_to_wait tick
    /// (bit 0 = Top, 1 = Bottom, 2 = Left, 3 = Right). A cheap edges-changed
    /// check without per-tick HashSet allocation.
    last_active_edges_mask: u8,
    /// Consecutive swapchain acquire timeouts; caps the immediate retry so a
    /// compositor stuck in Timeout does not get back-to-back blocking acquires;
    /// after the cap, about_to_wait's throttled `present_owed` retry takes over.
    acquire_timeouts: u8,
}

impl WindowAppHandler {
    fn new(wm: WindowManager) -> Self {
        let egui_ctx = egui::Context::default();
        // CRITICAL FIX (research 2026-07-04): Context::default() has zero fonts.
        // Registering system fonts enables all egui text rendering (overlay.rs).
        egui_ctx.set_fonts(egui::FontDefinitions::default());

        Self {
            wm,
            egui_ctx,
            egui_renderer: None,
            egui_renderer_format: None,
            egui_start: Instant::now(),
            overlay_was_live: false,
            cursor_dot_was_live: false,
            frame_dirty: false,
            egui_repaint_at: None,
            fullscreen_key_held: None,
            new_frame_pending: false,
            // Start "stale" so the first overlay-driven redraw is not delayed
            // by the throttle.
            // checked_sub: Instant subtraction panics if the monotonic clock is
            // younger than 10 s (autostart right after boot; panic = abort).
            last_overlay_redraw: Instant::now().checked_sub(Duration::from_secs(10)).unwrap_or_else(Instant::now),
            last_overlay_generation: 0,
            last_active_edges_mask: 0,
            acquire_timeouts: 0,
        }
    }

    fn init_renderer(
        &mut self,
        event_loop: &ActiveEventLoop,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        info!("Initializing renderer for {}x{} window", width, height);
        let window_attrs = self.wm.build_window_attrs();
        let window = event_loop
            .create_window(window_attrs)
            .map_err(|e| format!("Failed to create window: {}", e))?;
        info!("Window created successfully");

        // Explicitly show the cursor. On Wayland, decorationless windows often hide it by default.
        window.set_cursor_visible(true);
        #[cfg(windows)]
        {
            self.wm.blank_cursor = winit::window::CustomCursor::from_rgba(vec![0; 32 * 32 * 4], 32, 32, 0, 0)
                .map(|source| event_loop.create_custom_cursor(source))
                .map_err(|e| warn!("No see-through pointer, it stays visible while controlling: {e}"))
                .ok();
        }

        // Create instance - use env-based config (display handle tricky with Arc)
        let desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        let instance = wgpu::Instance::new(desc);
        let window = Arc::new(window);

        #[cfg(target_os = "macos")]
        if crate::mac_gl::metal_is_missing() {
            info!("This Mac has no Metal: drawing through OpenGL");
            let renderer = Renderer::with_open_gl(
                &window, width, height,
                self.wm.yuv_color_range, self.wm.brightness_offset, self.wm.contrast,
            )?;
            self.window_is_ready(window, renderer);
            return Ok(());
        }

        let surface = instance.create_surface(window.clone())
        .map_err(|e| format!("Failed to create wgpu surface: {}", e))?;

        let adapter = futures::executor::block_on(async {
            instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                ..Default::default()
            }).await
        }).map_err(|_| "Failed to request wgpu adapter")?;

        let (device, queue) = futures::executor::block_on(async {
            adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some("pouncelot-window"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::default(),
                    experimental_features: Default::default(),
                    memory_hints: Default::default(),
                    trace: wgpu::Trace::Off,
                })
                .await
        }).map_err(|e| format!("Failed to request wgpu device: {}", e))?;

        let caps = surface.get_capabilities(&adapter);
        // Use non-sRGB format to avoid double gamma correction -
        // YUV→RGB shader produces linear RGB, and OBS also renders
        // linear RGB without sRGB swapchain gamma.
        let format = caps.formats.iter()
            .find(|f| !f.is_srgb())
            .copied()
            .unwrap_or(caps.formats[0]);

        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            debug!("Using PresentMode::Mailbox for low-latency triple buffering without vsync blocking");
            wgpu::PresentMode::Mailbox
        } else if caps.present_modes.contains(&wgpu::PresentMode::Immediate) {
            debug!("Using PresentMode::Immediate for minimal latency");
            wgpu::PresentMode::Immediate
        } else {
            debug!("Falling back to PresentMode::Fifo");
            wgpu::PresentMode::Fifo
        };

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            present_mode,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,

            view_formats: vec![],
            desired_maximum_frame_latency: 1,
        };
        surface.configure(&device, &config);

        let renderer = Renderer::new_with_device_queue_and_yuv_range(
            instance, surface, device, queue, adapter, width, height, format,
            self.wm.yuv_color_range, self.wm.brightness_offset, self.wm.contrast,
        );
        self.window_is_ready(window, renderer);
        Ok(())
    }

    fn window_is_ready(&mut self, window: Arc<winit::window::Window>, renderer: Renderer) {
        // The egui-wgpu renderer is created lazily in render(), on the actual
        // surface texture format (see `egui_renderer` field docs).

        self.wm.shortcut_inhibit.attach(&window);
        self.wm.sync_shortcut_inhibit();
        self.wm.window = Some(window);
        self.wm.renderer = Some(renderer);
        self.wm.overlay = Some(crate::overlay::Overlay::default());
        self.wm.visible = true;

        info!("Renderer initialized successfully - window visible, surface configured");
    }

    fn render(&mut self) {
        // Module-level frame counter - incremented for metrics; actual logging done in callers.
        static FRAME_COUNTER: AtomicU64 = AtomicU64::new(0);
        let _ = FRAME_COUNTER.fetch_add(1, Ordering::Relaxed) + 1;

        // Everything that needs all of `self.wm` happens before the renderer
        // is borrowed below; clicks found while drawing are applied after it.
        if self.frame_dirty {
            self.wm.sync_top_bar();
        }
        // Rows of the open list: cached in the window manager and rebuilt
        // only when one of their inputs changed, so a dirty video frame
        // never re-allocates the rows.
        self.wm.refresh_list_sections();
        let mut clicked_row: Option<ListClick> = None;
        let mut click_pos: Option<egui::Pos2> = None;
        let mut double_click = false;
        let mut panel_action = PanelAction::None;
        let panel_was_open = self.wm.modal_open();
        let mut welcome_action = crate::welcome::WelcomeAction::None;

        // Cursor dot state at draw time (the system cursor is hidden
        // 500 ms after leaving an edge zone, so the dot stands in for
        // it; the KVM gate decides whether it shows while KVM is on).
        // Capture before the renderer is borrowed below.
        let kvm_active_at_draw = self.wm.kvm_active_state();
        let dot_in_kvm = kvm_active_at_draw && self.wm.cursor_dot.enabled_in_kvm;
        let dot_shown = !kvm_active_at_draw && !self.wm.cursor_visible || dot_in_kvm;
        let dot_alpha_at_draw =
            if dot_shown { self.wm.cursor_dot.alpha_at(Instant::now(), kvm_active_at_draw) } else { 0.0 };
        let dot_live_at_draw = dot_alpha_at_draw > 0.0;

        // K5: the copy/cut text egui emitted this frame. The worker call
        // happens after the renderer borrow below ends — a method on
        // `self.wm` would conflict with it.
        let mut copy_commands: Vec<egui::OutputCommand> = Vec::new();

        if let (Some(window), Some(renderer)) = (&self.wm.window, &mut self.wm.renderer) {
            let size = window.inner_size();
            if size.width == 0 || size.height == 0 { return; }

            // Nothing to draw: return BEFORE acquiring a swapchain texture.
            // Acquire-and-present without drawing shows stale or undefined
            // swapchain contents (e.g. ghosted expired overlays).
            if !self.frame_dirty {
                return;
            }

            // Update persistent frame texture(s) if new frame available.
            // YUV path: uv_plane non-empty → two-plane upload + GPU-side conversion.
            // RGBA fallback: uv_plane empty → existing single-texture upload.
            let use_yuv_path = if let Some((_, _, _, ref uv)) = self.wm.last_frame {
                !uv.is_empty()
            } else {
                false
            };

            // Phase 1: Texture upload timing. Only upload when a NEW frame
            // was actually received this tick; overlay-only re-renders reuse
            // the already uploaded frame textures.
            let t_upload = std::time::Instant::now();
            if self.new_frame_pending {
                self.new_frame_pending = false;
                if let Some((width, height, ref y_data, ref uv_data)) = self.wm.last_frame {
                    if use_yuv_path {
                        renderer.update_frame_yuv(width, height, y_data, uv_data);
                    } else {
                        renderer.update_frame_texture(width, height, y_data);
                    }
                }
            }
            let upload_elapsed = t_upload.elapsed();

            // Acquire surface texture ONCE per frame - must present before next acquire.
            // Every failure mode gets an explicit recovery path: a swallowed
            // Outdated/Lost used to freeze video until the user manually resized.
            // (wgpu 29 has no OutOfMemory variant; the closest recovery for a
            // surface in trouble is reconfigure + redraw below.)
            let mut reconfigure_after_present = false;
            let surface_texture = match renderer.surface.acquire() {
                Acquired::Success(t) => t,
                // Texture is usable, but surface config drifted (e.g. scale
                // change). Present this frame, then reconfigure.
                Acquired::Suboptimal(t) => {
                    reconfigure_after_present = true;
                    t
                }
                // Nothing to draw this frame; a new frame or unocclusion
                // will trigger another redraw.
                Acquired::Occluded => {
                    self.acquire_timeouts = 0;
                    return;
                }
                // Visible window, acquire timed out: frame_dirty stays set, so
                // ask again — the overlay scheduler may already have consumed
                // the one-shot trigger that led here (no video to retry for us).
                Acquired::Timeout => {
                    self.acquire_timeouts = self.acquire_timeouts.saturating_add(1);
                    if self.acquire_timeouts <= 3 {
                        window.request_redraw();
                    }
                    return;
                }
                // Surface config is stale (compositor reconfiguration). The old
                // code returned here, freezing video until a manual resize.
                Acquired::Outdated => {
                    warn!("Surface outdated — reconfiguring to {}x{}", size.width, size.height);
                    renderer.resize(size.width, size.height);
                    window.request_redraw();
                    return;
                }
                // Surface is gone (device reset, Wayland session change).
                // Reconfigure alone cannot fix a lost surface — recreate it.
                Acquired::Lost => {
                    warn!("Surface lost — recreating");
                    renderer.recreate_surface(window);
                    window.request_redraw();
                    return;
                }
                // Validation error was caught and reported via the error scope;
                // ask for another frame and hope the condition cleared.
                Acquired::Validation => {
                    error!("Surface validation error during acquire — requesting redraw");
                    window.request_redraw();
                    return;
                }
            };
            let output_view = surface_texture.texture().create_view(&wgpu::TextureViewDescriptor::default());

            // Check the surface format BEFORE run_ui: the surface texture was
            // acquired above, and if the format changed (compositor switch)
            // the egui renderer AND the egui context must be recreated
            // together. Keeping the old context would never re-upload the
            // font atlas into the fresh renderer (missing text, or a panic on
            // partial texture update). The fresh context with default fonts
            // mirrors WindowAppHandler::new so run_ui emits a full atlas
            // upload on the next frame.
            let surface_format = surface_texture.texture().format();
            if self.egui_renderer.is_none() || self.egui_renderer_format != Some(surface_format) {
                self.egui_renderer = Some(egui_wgpu::Renderer::new(
                    &renderer.device,
                    surface_format,
                    egui_wgpu::RendererOptions::default(),
                ));
                self.egui_renderer_format = Some(surface_format);
                self.egui_ctx = egui::Context::default();
                self.egui_ctx.set_fonts(egui::FontDefinitions::default());
            }

            {
                // Phase 2: Build egui input in logical points (divided by the
                // window scale factor) and run the overlay UI. The full output
                // is tessellated and painted via egui-wgpu after the video pass.
                let ppp = window.scale_factor() as f32;
                let viewport_points = egui::Vec2::new(size.width as f32 / ppp, size.height as f32 / ppp);
                let mut raw_input = egui::RawInput::default();
                raw_input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, viewport_points));
                raw_input.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(ppp);
                raw_input.time = Some(self.egui_start.elapsed().as_secs_f64());
                // Forward mouse position from winit (physical pixels) → egui
                // (logical points). egui's MouseMoved is a RELATIVE delta, so
                // feed the absolute position via PointerMoved instead.
                if let Some((mx, my)) = self.wm.last_mouse_pos {
                    raw_input.events.push(egui::Event::PointerMoved(egui::pos2(mx / ppp, my / ppp)));
                }
                // Pointer buttons (and list scrolling) queued since the last
                // frame are delivered to egui here; the Vec's capacity is
                // reused — no steady-state allocation.
                if !self.wm.pending_egui_events.is_empty() {
                    raw_input.events.append(&mut self.wm.pending_egui_events);
                }
                let active_edges = self.wm.input_manager.active_edges();
                // Capture overlay liveness/generation AT DRAW TIME: run_ui
                // evaluates the overlay's timers, so an element that was drawn
                // here but expires before the post-present bookkeeping runs
                // would otherwise never get its clear frame — the redraw
                // scheduler only requests one when it sees was_live=true.
                let overlay_live_at_draw = self
                    .wm
                    .overlay
                    .as_ref()
                    .map_or(false, |o| o.needs_repaint());
                let overlay_gen_at_draw = self
                    .wm
                    .overlay
                    .as_ref()
                    .map_or(self.last_overlay_generation, |o| o.state_generation());

                let mut bar_hits = BarHits::default();
                let full_output = self.egui_ctx.run_ui(raw_input, |ctx| {
                    if let Some(ref overlay) = self.wm.overlay {
                        bar_hits = overlay.render(ctx);
                        // Edge zone indicators (cyan lines) are drawn in the same
                        // run_ui pass so their shapes land in the same output.
                        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, viewport_points);
                        overlay.render_active_edges(ctx, viewport, active_edges);
                    }
                    // Story 5.5: the feeds or apps drop-down under the bar.
                    self.wm.list_menu.set_apps_right(bar_hits.apps.map(|r| r.right()));
                    clicked_row = self.wm.list_menu.render(ctx, &self.wm.list_sections_cache);
                    // Settings panel (epic 8): drawn above the lists.
                    panel_action = self.wm.settings_panel.render(ctx);
                    // First-run welcome screen: topmost, modal.
                    welcome_action = self.wm.welcome.render(ctx);
                    click_pos = ctx.input(|i| {
                        if i.pointer.primary_clicked() {
                            i.pointer.interact_pos()
                        } else {
                            None
                        }
                    });
                    double_click = ctx.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary));
                    // Fading dot at the pointer while the system cursor is
                    // hidden. Top layer so it draws above the overlay and any
                    // open list. Only when the dot should show — the real
                    // cursor is visible whenever a list is open or the pointer
                    // is over the top bar, and a dot there would double it.
                    // last_mouse_pos is physical pixels; convert to points like
                    // the PointerMoved forwarding above.
                    if dot_shown {
                        if let Some((mx, my)) = self.wm.last_mouse_pos {
                            let painter = ctx.layer_painter(egui::LayerId::new(
                                egui::Order::Tooltip,
                                egui::Id::new("cursor-dot"),
                            ));
                            self.wm.cursor_dot.paint(
                                &painter,
                                egui::pos2(mx / ppp, my / ppp),
                                ppp,
                                Instant::now(),
                                kvm_active_at_draw,
                            );
                        }
                    }
                });
                self.wm.bar_hits = bar_hits;

                // Plan task 4: remember which widget egui focused so the paste
                // token can tell "same field" from "focus moved"; then hand any
                // text egui wants copied (Ctrl+C / Ctrl+X) to the clipboard
                // worker instead of the platform clipboard.
                self.wm.focused_egui_id = self.egui_ctx.memory(|m| m.focused());
                // Plan task 4 / K5: collect the copy/cut text egui emitted;
                // it reaches the worker through apply_copy_commands after
                // this frame's renderer borrow ends.
                copy_commands.extend(
                    full_output
                        .platform_output
                        .commands
                        .iter()
                        .filter(|c| matches!(c, egui::OutputCommand::CopyText(_)))
                        .cloned(),
                );

                // Phase 3: Render encoding timing
                let t_encode = std::time::Instant::now();

                // Encode ALL work into a single command buffer:
                //   pass 1: video frame (YUV or RGBA)
                //   pass 2: egui overlay (if enabled)
                let mut encoders: Vec<wgpu::CommandBuffer> = Vec::new();

                {
                    let mut encoder = renderer.device.create_command_encoder(
                        &wgpu::CommandEncoderDescriptor { label: Some("frame-encoder") },
                    );

                    // The picture keeps its shape: black bars (the clear colour)
                    // fill the rest, as `forward_absolute_mouse` expects.
                    let (target_w, target_h) = renderer.dimensions();
                    let draw_rect = self
                        .wm
                        .last_frame
                        .as_ref()
                        .and_then(|(w, h, _, _)| video_draw_rect(target_w, target_h, *w, *h));

                    // Render video frame if available
                    let mut video_drawn = false;
                    if use_yuv_path {
                        if let Some(bg) = &renderer.yuv_bind_group {
                            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: Some("yuv-pass"),
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view: &output_view,
                                    resolve_target: None,
                                    ops: wgpu::Operations {
                                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                        store: wgpu::StoreOp::Store,
                                    },
                                    depth_slice: None,
                                })],
                                depth_stencil_attachment: None,
                                timestamp_writes: None,
                                occlusion_query_set: None,
                                multiview_mask: None,
                            });
                            if let Some((x, y, w, h)) = draw_rect {
                                render_pass.set_viewport(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0);
                            }
                            render_pass.set_pipeline(renderer.active_pipeline());
                            render_pass.set_bind_group(0, bg, &[]);
                            render_pass.set_vertex_buffer(0, renderer.vertex_buffer.slice(..));
                            render_pass.set_index_buffer(renderer.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
                            render_pass.draw_indexed(0..renderer.index_count as u32, 0, 0..1);
                            video_drawn = true;
                        }
                    } else if let Some(bg) = &renderer.video_bind_group {
                        let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("rgba-pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &output_view,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                    store: wgpu::StoreOp::Store,
                                },
                                depth_slice: None,
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        if let Some((x, y, w, h)) = draw_rect {
                            render_pass.set_viewport(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0);
                        }
                        render_pass.set_pipeline(&renderer.pipeline);
                        render_pass.set_bind_group(0, bg, &[]);
                        render_pass.set_vertex_buffer(0, renderer.vertex_buffer.slice(..));
                        render_pass.set_index_buffer(renderer.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
                        render_pass.draw_indexed(0..renderer.index_count as u32, 0, 0..1);
                        video_drawn = true;
                    }

                    // Paint the egui overlay output on top of the video via egui-wgpu,
                    // in the same encoder. The renderer is created once for the actual
                    // surface format and recreated only if the format changes
                    // (compositor switch). egui-wgpu renders to whatever output
                    // format it is given — there is no incompatible-format issue.
                    let screen_descriptor = egui_wgpu::ScreenDescriptor {
                        size_in_pixels: [size.width, size.height],
                        // egui's own idea of the output resolution/points ratio:
                        // full_output.pixels_per_point is what run_ui computed
                        // from native_pixels_per_point, so geometry and the
                        // tessellated output stay consistent.
                        pixels_per_point: full_output.pixels_per_point,
                    };
                    // egui's own repaint request (popup sizing pass, cursor
                    // blink, hover animation). Long delays mean "idle".
                    self.egui_repaint_at = full_output
                        .viewport_output
                        .get(&egui::ViewportId::ROOT)
                        .map(|v| v.repaint_delay)
                        .filter(|d| *d < Duration::from_secs(5))
                        .map(|d| Instant::now() + d);
                    let jobs = self.egui_ctx.tessellate(full_output.shapes, full_output.pixels_per_point);
                    if let Some(ref mut egui_renderer) = self.egui_renderer {
                        // Upload any new/changed font or image textures.
                        for (id, delta) in &full_output.textures_delta.set {
                            egui_renderer.update_texture(&renderer.device, &renderer.queue, *id, delta);
                        }
                        // Buffer/uniform updates produce command buffers that must be
                        // submitted BEFORE the main encoder (whose render pass below
                        // reads them), so they go into `encoders` first.
                        let buffer_updates = egui_renderer.update_buffers(
                            &renderer.device, &renderer.queue, &mut encoder, &jobs, &screen_descriptor,
                        );
                        encoders.extend(buffer_updates);
                        {
                            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: Some("egui-overlay-pass"),
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view: &output_view,
                                    resolve_target: None,
                                    ops: wgpu::Operations {
                                        // No video pass ran this frame (no frame
                                        // yet / no signal): the attachment holds
                                        // undefined swapchain contents, so clear
                                        // instead of loading them.
                                        load: if video_drawn {
                                            wgpu::LoadOp::Load
                                        } else {
                                            wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                                        },
                                        store: wgpu::StoreOp::Store,
                                    },
                                    depth_slice: None,
                                })],
                                depth_stencil_attachment: None,
                                timestamp_writes: None,
                                occlusion_query_set: None,
                                multiview_mask: None,
                            });
                            // egui-wgpu's render() wants a 'static pass; forgetting the
                            // lifetime is safe here — the pass is dropped before the
                            // encoder finishes and output_view outlives it.
                            let mut pass = pass.forget_lifetime();
                            egui_renderer.render(&mut pass, &jobs, &screen_descriptor);
                        }
                    }

                    encoders.push(encoder.finish());
                }

                // Phase 4: Submit + present timing
                let encode_elapsed = t_encode.elapsed();
                let t_submit = std::time::Instant::now();
                renderer.queue.submit(encoders.into_iter());

                // Release textures egui no longer needs AFTER the submit: the
                // command buffers referencing them may still be in flight.
                // Destroying them before submit invalidates those buffers
                // (egui-wgpu's own winit backend frees after submit for the
                // same reason).
                if let Some(ref mut egui_renderer) = self.egui_renderer {
                    for id in &full_output.textures_delta.free {
                        egui_renderer.free_texture(id);
                    }
                }

                renderer.surface.present(surface_texture);
                let submit_elapsed = t_submit.elapsed();

                // One place owns the overlay liveness/generation bookkeeping
                // used by the redraw scheduler (about_to_wait) and the
                // RedrawRequested handlers: record it after a successful draw.
                // Use the values captured right before run_ui, not fresh ones:
                // an overlay element that was drawn here and expired in the
                // interim still owes the screen its clear frame, which the
                // scheduler only requests when was_live is true.
                self.overlay_was_live = overlay_live_at_draw;
                self.last_overlay_generation = overlay_gen_at_draw;
                // The cursor dot owes its own clear frame like the overlay:
                // when it expires mid-fade the next present must erase it.
                self.cursor_dot_was_live = dot_live_at_draw || dot_alpha_at_draw > 0.0;
                // Any presented frame (video-driven or overlay-driven) already
                // repainted the overlay, so the overlay throttle counts from here
                // — avoids a second render per tick while video is flowing.
                self.last_overlay_redraw = Instant::now();
                self.acquire_timeouts = 0;

                // The frame was drawn and presented; the next redraw needs a
                // fresh reason (new frame, live overlay, state change).
                self.frame_dirty = false;

                // Periodic detailed timing log (every 30 frames)
                if FRAME_COUNTER.load(Ordering::Relaxed) % 30 == 0 {
                    debug!("RenderFrame: {:.2}ms total (upload={:.2}ms encode={:.2}ms submit+present={:.2}ms) {}x{} YUV={}",
                        (encode_elapsed + submit_elapsed).as_secs_f64() * 1000.0,
                        upload_elapsed.as_secs_f64() * 1000.0,
                        encode_elapsed.as_secs_f64() * 1000.0,
                        submit_elapsed.as_secs_f64() * 1000.0,
                        size.width, size.height,
                        if use_yuv_path { "YUV" } else { "RGBA" });
                }
            }

            // Suboptimal acquire: frame was presented, now realign the surface
            // config so the next acquire is clean.
            if reconfigure_after_present {
                renderer.resize(size.width, size.height);
                window.request_redraw();
            }

            // Record PipelineEnd telemetry with frame correlation ID (FR14).
            // The frame_id is shared from the capture thread via main.rs wiring;
            // here we use a local monotonically-increasing counter as the
            // cross-thread correlator. This matches the single-ID-per-frame
            // pattern used in core_pipeline.
            if let Some(ref recorder) = self.wm.telemetry_recorder {
                let frame_id = FRAME_COUNTER.load(Ordering::Relaxed);
                recorder(Stage::PipelineEnd, frame_id, std::time::Instant::now());
            }
        }

        // K5: the copy/cut text goes to the clipboard worker through the
        // small function tests drive directly.
        self.wm.apply_copy_commands(&copy_commands);

        if panel_was_open {
            // The panel is modal: this frame's click was its own.
            if welcome_action != crate::welcome::WelcomeAction::None {
                self.wm.apply_welcome_action(welcome_action);
                self.frame_dirty = true;
                if let Some(window) = &self.wm.window {
                    window.request_redraw();
                }
            }
            if panel_action != PanelAction::None {
                self.wm.apply_panel_action(panel_action);
                self.frame_dirty = true;
                if let Some(window) = &self.wm.window {
                    window.request_redraw();
                }
            }
        } else {
            self.handle_list_click(clicked_row, click_pos);
            if double_click {
                self.handle_bar_double_click(click_pos);
            }
        }
    }

    /// A double click on an empty part of the bar switches full screen.
    /// Returns whether it did.
    fn handle_bar_double_click(&mut self, pos: Option<egui::Pos2>) -> bool {
        let on_empty = pos.is_some_and(|pos| self.wm.bar_hits.is_empty_part(pos));
        if !on_empty || self.wm.kvm_active_state() || self.wm.list_open() {
            return false;
        }
        self.wm.toggle_fullscreen();
        true
    }

    /// The full screen hotkey leg of [`Self::handle_keyboard_input`]: only on
    /// a fresh press. Returns true when the press was used. Split out for
    /// tests like [`Self::settings_hotkey`].
    fn fullscreen_hotkey(&mut self, code: Option<winit::keyboard::KeyCode>, fresh_press: bool) -> bool {
        let blocked = !fresh_press
            || self.wm.kvm_active_state()
            || self.wm.list_open()
            || self.egui_ctx.egui_wants_keyboard_input();
        let fires = !blocked && exact_key_match(self.wm.fullscreen_key, code, self.wm.input_manager.modifiers());
        if fires {
            self.wm.toggle_fullscreen();
        }
        fires
    }

    /// The quit leg of [`Self::handle_keyboard_input`]: a press of Esc (the
    /// key) or Q (the typed letter) begins a hold that quits. Returns whether
    /// the press was used.
    fn quit_hotkey(&mut self, code: Option<winit::keyboard::KeyCode>, logical: &Key, now: Instant) -> bool {
        let key = match logical {
            _ if code == Some(winit::keyboard::KeyCode::Escape) => QuitKey::Esc,
            Key::Character(ch) if ch.eq_ignore_ascii_case("q") => QuitKey::Q,
            _ => return false,
        };
        if !self.wm.quit_hold_may_start() {
            return false;
        }
        self.wm.hold_gesture.start_quit(key, code, now);
        true
    }

    /// A quit key was let go: after the hold time that quits. Too early, Esc
    /// leaves full screen and anything else says how to quit.
    fn quit_key_let_go(&mut self, let_go: LetGo) {
        let key = match let_go {
            LetGo::Quit(key) => {
                info!("{} held - triggering graceful shutdown", key.name());
                self.wm.request_shutdown();
                return;
            }
            LetGo::Tapped(key) => key,
        };
        if tap_leaves_fullscreen(key, self.wm.is_fullscreen()) {
            self.wm.toggle_fullscreen();
        } else if let Some(overlay) = self.wm.overlay.as_mut() {
            overlay.show_quit_hint(key.name());
        }
        self.frame_dirty = true;
        if let Some(window) = &self.wm.window {
            window.request_redraw();
        }
    }

    /// Whether this event is the full screen key still held from the press
    /// that switched it. Focus moves during the change and winit may then
    /// send its repeats as fresh presses, so the key does nothing until its
    /// release, or until no event of it came for [`FULLSCREEN_KEY_QUIET`].
    fn fullscreen_key_still_held(&mut self, key: PhysicalKey, pressed: bool, now: Instant) -> bool {
        let Some((held, last)) = self.fullscreen_key_held else {
            return false;
        };
        if held != key {
            return false;
        }
        let quiet = now.saturating_duration_since(last) >= FULLSCREEN_KEY_QUIET;
        if !pressed || quiet || self.wm.kvm_active_state() {
            self.fullscreen_key_held = None;
            return false;
        }
        self.fullscreen_key_held = Some((held, now));
        true
    }

    /// Do what the bar button under a click does, if there is one and nothing
    /// is in the way. Returns whether the click was used.
    fn handle_bar_click(&mut self, pos: egui::Pos2) -> bool {
        if self.wm.kvm_active_state() || self.wm.list_open() {
            return false;
        }
        match bar_action_at(&self.wm.bar_hits, pos) {
            Some(BarAction::Control) => {
                if self.wm.can_control() {
                    // Pressed again before this frame: that release is not
                    // the source's.
                    let pressed_again = self.wm.egui_buttons_down[egui::PointerButton::Primary as usize];
                    self.wm.swallow_release = pressed_again;
                    self.wm.swallow_press_until =
                        (!pressed_again).then(|| Instant::now() + SECOND_CLICK_WINDOW);
                    self.wm.swallow_press_at = self.wm.last_mouse_pos;
                    self.wm.set_kvm_state(KvmState::Active);
                }
            }
            Some(BarAction::Fullscreen) => self.wm.toggle_fullscreen(),
            Some(BarAction::Quit) => {
                info!("Quit clicked in the top bar - triggering graceful shutdown");
                self.wm.request_shutdown();
            }
            None => return false,
        }
        self.frame_dirty = true;
        if let Some(window) = &self.wm.window {
            window.request_redraw();
        }
        true
    }

    /// Act on what was clicked in the frame just drawn: a list row picks it
    /// (or opens its source in a new window, ticket 11), one of the top
    /// bar's hints does what that list's hotkey does.
    fn handle_list_click(&mut self, clicked_row: Option<ListClick>, click_pos: Option<egui::Pos2>) {
        if click_pos.is_some_and(|pos| self.handle_bar_click(pos)) {
            return;
        }
        // The "Settings" hint in the top bar (KVM off only, like F2/F3).
        if let Some(pos) = click_pos {
            if self.wm.bar_hits.settings.is_some_and(|r| r.contains(pos))
                && !self.wm.kvm_active_state()
            {
                self.wm.open_settings_panel(Section::Sources);
                self.frame_dirty = true;
                if let Some(window) = &self.wm.window {
                    window.request_redraw();
                }
                return;
            }
        }
        let changed = if let Some(click) = clicked_row {
            match click {
                ListClick::Row(row) => self.wm.pick_list_row(row),
                ListClick::NewWindow(row) => self.wm.pick_new_window_row(row),
            }
            true
        } else if let Some(kind) = click_pos.and_then(|pos| bar_button_at(&self.wm.bar_hits, pos)) {
            let action = feed_menu::route_toggle(
                kind,
                self.wm.kvm_active_state(),
                self.wm.app_menu.feed_active,
                self.wm.list_menu.open_kind(),
            );
            self.wm.apply_list_action(action)
        } else {
            false
        };
        // The list that opened or closed still has to be drawn (or cleared).
        if changed {
            self.frame_dirty = true;
            if let Some(window) = &self.wm.window {
                window.request_redraw();
            }
        }
    }

    fn handle_window_command(&mut self, cmd: WindowCommand) {
        match cmd {
            WindowCommand::Frame(frame) => {
                self.wm.handle_frame(frame);
                if let Some(overlay) = self.wm.overlay.as_mut() {
                    overlay.record_frames(1);
                }
                self.new_frame_pending = true;
                // A captured frame arrived outside the RedrawRequested wake:
                // mark dirty so the next render picks it up even if no further
                // redraw event is delivered.
                self.frame_dirty = true;
                if let Some(window) = &self.wm.window {
                    window.request_redraw();
                }
            }
            WindowCommand::SetDeviceStatus(status) => { self.wm.set_device_status(status); }
            WindowCommand::SetNetworkStatus(status) => { self.wm.set_network_status(status); }
            WindowCommand::ConfigChangedOnDisk(config, fp) => {
                self.wm.on_config_changed_on_disk(*config, fp);
            }
            WindowCommand::SetCaptureProblem(problem) => {
                self.wm.set_capture_problem(problem);
                // The line can appear while no frames are coming (a startup
                // failure leaves the window idle): force a repaint.
                self.frame_dirty = true;
                if let Some(window) = &self.wm.window {
                    window.request_redraw();
                }
            }
            WindowCommand::SetAppList { active, apps, current } => {
                self.wm.set_app_list(active, apps, current);
                self.frame_dirty = true;
                if let Some(window) = &self.wm.window {
                    window.request_redraw();
                }
            }
            WindowCommand::SwitchFeed(feed) => { self.wm.switch_feed(feed); }
            WindowCommand::SwitchRejected { active, seq, epoch } => {
                if self.wm.on_switch_rejected(active, seq, epoch) {
                    // The feeds list and OSD state moved back: repaint.
                    self.frame_dirty = true;
                    if let Some(window) = &self.wm.window {
                        window.request_redraw();
                    }
                }
            }
            WindowCommand::Hide => { self.wm.hide(); }
            WindowCommand::Show => { self.wm.show(); }
            // RedrawRequested: capture thread woke us up - process frames and render
            // Windows hands out posted messages before input, and it paints
            // last. Drawing here would let these wake-ups pile up when drawing
            // is slower than the source: keys and the close button would wait
            // behind them. The redraw request is merged with a pending one,
            // and its handler collects the frames.
            WindowCommand::RedrawRequested if cfg!(windows) => {
                if let Some(window) = &self.wm.window {
                    window.request_redraw();
                }
            }
            WindowCommand::RedrawRequested => {
                let redraw_start = std::time::Instant::now();

                // Collect frames first to avoid borrow conflict between try_recv() and handle_frame()
                let mut collected: Vec<IncomingFrame> = Vec::new();
                if let Some(ref receiver) = self.wm.frame_receiver {
                    while let Ok(frame) = receiver.try_recv() {
                        collected.push(frame);
                    }
                }

                // Instrument: time handle_frame phase (process newest frame only)
                let t_handle_start = std::time::Instant::now();
                let collected_count = collected.len();
                if let Some(latest_frame) = collected.pop() {
                    self.wm.handle_frame(latest_frame);
                }
                if let Some(overlay) = self.wm.overlay.as_mut() {
                    overlay.record_frames(collected_count);
                }
                self.new_frame_pending |= collected_count > 0;
                let handle_elapsed = t_handle_start.elapsed();

                // Dirty when we received frames, while a timed overlay element
                // is live (OSD fade, feedback flash, KVM toggle), on the
                // live→not-live transition (one extra frame to clear it), or
                // when overlay state changed (state_generation). Accumulate
                // instead of assigning: frame_dirty is only cleared after a
                // successful present, and new_frame_pending survives wakes in
                // which render() returned before the texture upload (e.g.
                // zero size). A second wake that finds the frame channel
                // empty must not clear those still-owed presents the way the
                // old assignment did. overlay_was_live and
                // last_overlay_generation are written by render() (draw-time
                // values, after present) and by about_to_wait (consumed when a
                // redraw is requested) — not here.
                let overlay_live = self.wm.overlay.as_ref().map_or(false, |o| o.needs_repaint());
                let generation_changed = self
                    .wm
                    .overlay
                    .as_ref()
                    .map_or(false, |o| o.state_generation() != self.last_overlay_generation);
                // The cursor dot must keep getting frames while it fades (and
                // one clear frame after it expires), even without video.
                let dot_animating = self
                    .wm
                    .cursor_dot
                    .is_animating(Instant::now(), self.wm.kvm_active_state());
                self.frame_dirty |= self.new_frame_pending
                    || overlay_live
                    || self.overlay_was_live
                    || generation_changed
                    || dot_animating
                    || self.cursor_dot_was_live;

                // Render immediately - don't wait for next about_to_wait
                self.render();

                let redraw_elapsed = redraw_start.elapsed();
                if redraw_elapsed.as_secs_f64() * 1000.0 > 14.0 {
                    debug!(
                        "RedrawCycle: {:.2}ms (handle={:.2}ms, dirty={}), {} frames collected",
                        redraw_elapsed.as_secs_f64() * 1000.0,
                        handle_elapsed.as_secs_f64() * 1000.0,
                        self.frame_dirty,
                        collected.len()
                    );
                }
            }
            // Shutdown handled in user_event() - no-op here to avoid double-exit
            WindowCommand::Shutdown => {}
            WindowCommand::Screenshot(path) => {
                self.wm.take_screenshot(&path);
            }
        }
    }

    /// The settings hotkey leg of [`Self::handle_keyboard_input`]: the key
    /// opens the panel with KVM off; with KVM on it belongs to the target —
    /// except while the feed waits for a password (plan E4), where it would
    /// otherwise go to the offline sink. Returns true when the press was
    /// consumed (the panel opened). Split out so tests drive the real path:
    /// winit 0.30 keeps `KeyEvent`'s fields crate-private, so no synthetic
    /// event can be built.
    fn settings_hotkey(
        &mut self,
        code: Option<winit::keyboard::KeyCode>,
        pressed: bool,
    ) -> bool {
        if !pressed {
            return false;
        }
        if settings_panel::settings_key_opens(
            self.wm.settings_key,
            code,
            self.wm.input_manager.modifiers(),
            self.wm.kvm_active_state(),
            self.wm.overlay_waiting_for_password(),
        ) {
            self.wm.open_settings_panel(Section::Sources);
            self.frame_dirty = true;
            if let Some(window) = &self.wm.window {
                window.request_redraw();
            }
            return true;
        }
        false
    }

    fn handle_keyboard_input(&mut self, event: &winit::event::KeyEvent) {
        // Settings panel (epic 8): while it is open EVERY key is the panel's
        // — before the repeat filter (text fields need repeats), the
        // triple-Ctrl gesture, local shortcuts and KVM forwarding.
        if self.wm.modal_open() {
            let code = match event.physical_key {
                PhysicalKey::Code(code) => Some(code),
                PhysicalKey::Unidentified(_) => None,
            };
            let pressed = event.state == winit::event::ElementState::Pressed;
            let text = event.text.as_ref().map(|t| t.as_str());
            if self.wm.route_panel_key(pressed, event.repeat, code, Some(&event.logical_key), text) {
                self.frame_dirty = true;
                if let Some(window) = &self.wm.window {
                    window.request_redraw();
                }
            }
            return;
        }

        if self.fullscreen_key_still_held(
            event.physical_key,
            event.state == winit::event::ElementState::Pressed,
            Instant::now(),
        ) {
            return;
        }

        // Skip auto-repeat events — they are not distinct presses.
        if event.repeat {
            return;
        }

        // Holds (Right Ctrl, both mouse buttons, a quit key): every key feeds
        // the detector, before anything else claims the event. The key is NOT
        // consumed — Right Ctrl goes on to the target like any other key.
        let gesture_code = match event.physical_key {
            PhysicalKey::Code(code) => Some(code),
            PhysicalKey::Unidentified(_) => None,
        };
        let gesture_may_start = self.wm.hold_may_start();
        let let_go = self.wm.hold_gesture.on_key(
            gesture_code,
            event.state == winit::event::ElementState::Pressed,
            gesture_may_start,
            Instant::now(),
        );
        if let Some(let_go) = let_go {
            self.quit_key_let_go(let_go);
            return;
        }

        // The settings hotkey (default F12): opens the panel with KVM off;
        // with KVM on the key belongs to the target like F2/F3. Split into
        // [`Self::settings_hotkey`] so the tests drive the real path —
        // winit 0.30 keeps `KeyEvent`'s fields crate-private, so no
        // synthetic event can be built.
        let hotkey = hotkey_code(gesture_code, &event.logical_key);
        if self.settings_hotkey(hotkey, event.state == winit::event::ElementState::Pressed) {
            return;
        }

        if self.fullscreen_hotkey(hotkey, event.state == winit::event::ElementState::Pressed) {
            self.fullscreen_key_held = Some((event.physical_key, Instant::now()));
            return;
        }

        // Story 5.5: the feeds/apps list hotkeys (default F2/F3) and input
        // routing while a list is open. Runs before the triple-Ctrl gesture
        // and before any KVM forwarding or local shortcut handling. While KVM
        // is forwarding, the hotkeys belong to the target like every other
        // key — they only open a list with KVM off (they can still close an
        // open list). While a list is open every press is the list's: Escape
        // closes it and does not begin to quit the app.
        if event.state == winit::event::ElementState::Pressed {
            let action = feed_menu::route_key(
                hotkey,
                self.wm.input_manager.modifiers(),
                &self.wm.menu_keys,
                self.wm.kvm_active_state(),
                self.wm.app_menu.feed_active,
                self.wm.list_menu.open_kind(),
            );
            if self.wm.apply_list_action(action) {
                self.frame_dirty = true;
                if let Some(window) = &self.wm.window {
                    window.request_redraw();
                }
                return;
            }
        }

        // DEBUG: log EVERY key press that arrives here (to detect egui/winit filtering)
        let key_label = match &event.logical_key {
            Key::Character(ch) => ch.as_str().to_string(),
            _ => format!("{:?}", event.logical_key),
        };
        // Also check egui focus state
        let egui_wants_keyboard = self.egui_ctx.egui_wants_keyboard_input();
        debug!("handle_keyboard_input: physical={:?} logical={} state={:?} repeat={} egui_wants_kb={}",
               event.physical_key, key_label, event.state, event.repeat, egui_wants_keyboard);

        // Triple-Right-Ctrl gesture detection — only the TripleRightCtrl
        // gesture uses it (the hold gestures run through hold_gesture
        // above): check before the egui guard. Only Right Ctrl counts, so
        // Left Ctrl stays free for ordinary shortcuts (Ctrl+C etc.) without
        // accidentally toggling KVM. Only count on KeyDown (Pressed) —
        // KeyUp events are ignored to avoid double-counting each press.
        if self.wm.hold_gesture.gesture() == KvmGesture::TripleRightCtrl && self.wm.is_focused() {
            if event.state == winit::event::ElementState::Pressed {
                let is_ctrl = matches!(
                    event.physical_key,
                    PhysicalKey::Code(winit::keyboard::KeyCode::ControlRight)
                );
                if is_ctrl {
                    // Process the gesture — if it completes, toggle KVM state.
                    let new_state = self.wm.gesture_detector.on_ctrl_press(self.wm.get_kvm_state());
                    if let Some(kvm_state) = new_state {
                        self.wm.set_kvm_state(kvm_state);
                        // Consume the toggle key event. The triple-Ctrl press that
                        // activated or deactivated KVM must not also fall through
                        // into KVM forwarding: it would log a spurious Unknown-key
                        // warning and (on release) send an unnecessary ReleaseKeys.
                        debug!("handle_keyboard_input: KVM toggled to {:?} — toggle key event consumed", kvm_state);
                        return;
                    }
                }
            }
        }

        // Gate local app shortcuts behind KVM-active check — when KVM is Active,
        // keyboard input should reach the CH9329 target, not trigger local actions.
        let kvm_is_active = self.wm.get_kvm_state() == KvmState::Active;

        // When egui wants keyboard input (e.g. a text field has focus), local
        // shortcuts are suppressed — but ONLY while KVM is not Active. While KVM
        // is Active, keys (press AND release) belong to the CH9329 target: an
        // egui keyboard grab that swallowed a release mid-press would leave the
        // key stuck down on the target. The triple-Ctrl gesture above is checked
        // before this guard so the KVM toggle keeps working while egui has focus.
        if egui_wants_keyboard && !kvm_is_active {
            return;
        }

        let physical_key = match event.physical_key {
            PhysicalKey::Code(code) => Some(code),
            PhysicalKey::Unidentified(_) => None,
        };

        // Local shortcuts fire only on key PRESS — a RELEASE must never re-trigger
        // an action — and never
        // while KVM is Active, so those keys reach the target instead.
        if local_shortcut_allowed(event.state, egui_wants_keyboard, kvm_is_active) {
            if self.quit_hotkey(physical_key, &event.logical_key, Instant::now()) {
                return;
            }
            if let winit::keyboard::Key::Character(ch) = &event.logical_key {
                // Ctrl+C to shutdown (when window has focus)
                if ch.as_str() == "c" && self.wm.input_manager.modifiers().control_key() {
                    self.wm.request_shutdown();
                    return;
                }
            }

            if let Some(code) = physical_key {
                // Get the current modifier state from the input manager
                // (updated by ModifiersChanged events above)
                let modifiers = self.wm.input_manager.modifiers();

                let hotkey = hotkey.unwrap_or(code);
                // Check for Ctrl+S shortcut → screenshot
                if hotkey == winit::keyboard::KeyCode::KeyS && modifiers.control_key() {
                    let ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    let dir = self.wm.config
                        .screenshot_directory
                        .as_deref()
                        .map(|d| {
                            if d.starts_with("~/") {
                                std::env::home_dir()
                                    .map(|h| format!("{}{}", h.display(), &d[1..]))
                                    .unwrap_or_else(|| d.to_string())
                            } else {
                                d.to_string()
                            }
                        })
                        .unwrap_or_else(|| {
                            device_manager::app_paths::fallback_dir().display().to_string()
                        });
                    let path = std::path::Path::new(&dir)
                        .join(format!("pouncelot-screenshot-{ts}.png"))
                        .display()
                        .to_string();
                    info!("Screenshot triggered (Ctrl+S) → {}", path);
                    if let Some(proxy) = &self.wm.event_loop_proxy {
                        let _ = proxy.send_event(WindowCommand::Screenshot(path));
                    }
                    return;
                }
                let text = match &event.logical_key {
                    Key::Character(ch) => Some(ch.as_str()),
                    _ => None,
                };
                if let Some(input_event) = self.wm.input_manager_mut().process_key(hotkey, modifiers, text) {
                    if let Some(proxy) = &self.wm.event_loop_proxy {
                        match input_event {
                            InputEvent::FeedSwitch(index) => {
                                // index is already a user-facing feed number (1-based)
                                let _ = proxy.send_event(WindowCommand::SwitchFeed(index));
                            }
                            InputEvent::CycleNext => {
                                // Cycle next device, convert to 1-based feed number.
                                // No-op when no devices are configured.
                                if let Some(feed) = cycle_feed_index(self.wm.active_feed, self.wm.device_count, true) {
                                    let _ = proxy.send_event(WindowCommand::SwitchFeed(feed));
                                }
                            }
                            InputEvent::CyclePrev => {
                                // Cycle prev device, convert to 1-based feed number.
                                // No-op when no devices are configured.
                                if let Some(feed) = cycle_feed_index(self.wm.active_feed, self.wm.device_count, false) {
                                    let _ = proxy.send_event(WindowCommand::SwitchFeed(feed));
                                }
                            }
                            InputEvent::Screenshot(path) => {
                                let _ = proxy.send_event(WindowCommand::Screenshot(path));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        // Forward keyboard input to CH9329 when KVM is active and window has focus.
        // KeyDown → SendKeys, KeyUp → ReleaseKeys (clears latched HID state).
        if let Some(code) = physical_key {
            let kvm_active = self.wm.kvm_active_state();
            let focused = self.wm.is_focused();
            if kvm_active && focused {
                if event.state == winit::event::ElementState::Pressed {
                    // What winit really reported: the logical key, the composed
                    // text (which carries `^` for "dead ^ then Space", row V2)
                    // and the physical key. The VNC sink decides the keysym
                    // from this; CH9329 and GameStream ignore it.
                    let reported = key_text(&event.logical_key, event.text.as_deref(), code);
                    self.wm.forward_kvm_key_press(code, reported);
                    // A dead key used in a shortcut composes nothing: drop it,
                    // or the next typed letter gets the accent or is lost.
                    let mods = self.wm.input_manager.modifiers();
                    if matches!(reported, KeyText::Dead(Some(_)))
                        && (mods.control_key() || mods.alt_key() || mods.logo_key())
                    {
                        if let Some(window) = &self.wm.window {
                            window.reset_dead_keys();
                        }
                    }
                } else {
                    self.wm.forward_kvm_key_release(code);
                }
            } else if event.state == winit::event::ElementState::Pressed {
                debug!("handle_keyboard_input: key {:?} NOT forwarded — kvm_active={}, focused={}", code, kvm_active, focused);
            }
        }
    }
}

/// Decide how a freshly ACCEPTED key press supersedes pending must-deliver
/// releases (pure — no side effects, unit-tested).
///
/// A `SendKeys` report REPLACES the CH9329's latched keyboard state with the
/// new key. If a `ReleaseKeys` or `ReleaseAll` is still pending delivery when
/// a newer press is accepted, retrying it later would release the key the
/// user is now holding — so the pending keyboard release is stale and must be
/// dropped.
///
/// The caller only counts an accepted press as replacing state when the
/// sink's presses do (story 9.3 task 5, `InputSink::press_replaces_state`):
/// a VNC press does not, so a pending VNC release survives a VNC press.
///
/// A pending `ReleaseAll` also owns the mouse-button release. When it is
/// superseded, the keyboard side is cleared but the current (all-up after
/// `reset_kvm_mouse_state`) button mask must be enqueued on the pending
/// button queue so `about_to_wait` re-sends it and the target's mouse
/// buttons are not left stuck down.
///
/// Returns `(pending_release_all, pending_key_release, mouse_buttons_resend)`
/// — the new values for the three pending flags.
fn apply_key_press_supersede(
    press_accepted: bool,
    pending_release_all: bool,
    pending_key_release: bool,
) -> (bool, bool, bool) {
    if !press_accepted {
        // The press never reached the target — the chip state is unchanged,
        // so the pending releases are still valid. Leave everything as is.
        (pending_release_all, pending_key_release, false)
    } else {
        // The accepted press replaced the chip's keyboard state: any pending
        // keyboard release is stale. A pending ReleaseAll is also superseded
        // for the keyboard, but its mouse-button release must survive as a
        // button-mask resend.
        (false, false, pending_release_all)
    }
}

impl ApplicationHandler<WindowCommand> for WindowAppHandler {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // Guard against double-initialization on window resume (minimize/restore).
        if self.wm.renderer.is_some() {
            debug!("Renderer already initialized, skipping resumed init");
            return;
        }
        let (width, height) = (self.wm.config.width, self.wm.config.height);
        if self.init_renderer(event_loop, width, height).is_err() {
            error!("Failed to initialize renderer");
            return;
        }
        // Request an initial redraw so the window isn't blank on startup.
        if let Some(window) = &self.wm.window {
            window.request_redraw();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match &event {
            WindowEvent::CloseRequested => {
                // User clicked the close button - exit cleanly.
                debug!("CloseRequested - shutting down");
                if let Some(proxy) = &self.wm.event_loop_proxy {
                    let _ = proxy.send_event(WindowCommand::Shutdown);
                }
            }
            WindowEvent::RedrawRequested => {
                let redraw_start = std::time::Instant::now();

                // Frame arrived - collect frames first to avoid borrow conflict
                let mut collected: Vec<IncomingFrame> = Vec::new();
                if let Some(ref receiver) = self.wm.frame_receiver {
                    while let Ok(frame) = receiver.try_recv() {
                        collected.push(frame);
                    }
                }

                // Instrument: time handle_frame phase (process newest frame only)
                let t_handle_start = std::time::Instant::now();
                let collected_count = collected.len();
                if let Some(latest_frame) = collected.pop() {
                    self.wm.handle_frame(latest_frame);
                }
                if let Some(overlay) = self.wm.overlay.as_mut() {
                    overlay.record_frames(collected_count);
                }
                self.new_frame_pending |= collected_count > 0;
                let handle_elapsed = t_handle_start.elapsed();

                // An OS expose (or any winit-originated redraw) always needs a
                // real repaint — never acquire-and-present a stale surface.
                // Overlay liveness bookkeeping lives in render().
                self.frame_dirty = true;
                self.render();

                let redraw_elapsed = redraw_start.elapsed();
                if redraw_elapsed.as_secs_f64() * 1000.0 > 14.0 {
                    debug!(
                        "RedrawCycle: {:.2}ms (handle={:.2}ms, dirty={}), {} frames collected",
                        redraw_elapsed.as_secs_f64() * 1000.0,
                        handle_elapsed.as_secs_f64() * 1000.0,
                        self.frame_dirty,
                        collected.len()
                    );
                }
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
                self.handle_keyboard_input(&event);
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                // Update input manager's modifier state from winit's Modifiers event
                let winit_mods = modifiers.state();
                self.wm.input_manager_mut().update_modifiers(crate::input::ModifiersState::from_winit(&winit_mods));
            }
            WindowEvent::Focused(focused) => {
                // Track whether the Pouncelot window has focus.
                // The triple-Ctrl gesture only fires when this is true.
                debug!("Window focused: {}", focused);

                // K2: a focus loss ends any chord cycle — a key whose press
                // was consumed as a chord must not keep swallowing the
                // events that arrive after the window lost focus.
                if !*focused {
                    self.wm.clear_chord_memory();
                }
                
                // Bug 3: Release keys on focus loss while KVM is Active to prevent stuck modifiers.
                if !*focused && self.wm.kvm_active_state() {
                    debug!("KVM: focus lost while Active — queuing ReleaseAll to prevent stuck keys");
                    if let Some(result) = self.wm.get_kvm_sink_mut().map(|sink| sink.release_all()) {
                        match result {
                            Ok(_) => {
                                debug!("KVM: ReleaseAll sent on focus loss");
                            }
                            Err(SinkError::Full) => {
                                debug!("KVM: ReleaseAll channel FULL — will retry");
                                self.wm.pending_release_all = true;
                            }
                            Err(SinkError::Disconnected) => {
                                warn!("KVM: channel DISCONNECTED — target unavailable");
                                self.wm.mark_target_unavailable();
                            }
                        }
                    }
                }
                // Focus loss ends KVM mouse control: drop the tracked button
                // mask and deltas so nothing stale leaks into the next session
                // (and no retry fires for a release already covered by ReleaseAll).
                if !*focused {
                    self.wm.reset_kvm_mouse_state();
                }
                
                self.wm.set_focused(*focused);
            }
            WindowEvent::Resized(size) => {
                if let Some(renderer) = &mut self.wm.renderer {
                    renderer.resize(size.width, size.height);
                }
                // A resize invalidates what was on screen: mark dirty and ask
                // for a repaint so a resized-while-idle window does not show a
                // stale or stretched frame.
                if size.width > 0 && size.height > 0 {
                    self.frame_dirty = true;
                    if let Some(window) = &self.wm.window {
                        window.request_redraw();
                    }
                }
            }
            WindowEvent::Destroyed => {
                self.wm.shortcut_inhibit.shutdown();
                // Bug 3: Best-effort ReleaseAll on exit to prevent stuck keys on target.
                if self.wm.kvm_active_state() {
                    debug!("KVM: app exiting — best-effort ReleaseAll to prevent stuck keys");
                    if let Some(sink) = self.wm.get_kvm_sink_mut() {
                        let _ = sink.release_all();
                    }
                }
                event_loop.exit();
            }
            // Forward mouse events for edge detection, cursor visibility, and egui.
            WindowEvent::CursorMoved { device_id: _, position } => {
                // Hold gesture: moving the pointer more than a few pixels
                // from where a mouse hold began cancels it. The threshold is
                // in physical pixels, like the position itself.
                let gesture_scale = self
                    .wm
                    .window
                    .as_ref()
                    .map(|w| w.scale_factor() as f32)
                    .unwrap_or(1.0);
                self.wm.hold_gesture.on_pointer_moved(
                    (position.x as f32, position.y as f32),
                    12.0 * gesture_scale,
                );
                // KVM cursor tracking and forwarding (only when active + window has focus).
                // Cursor moves relative to the last position, forwarded to target system.
                // Coalescing: accumulate the delta into pending fields, then flush in
                // clamped i8 steps while the channel has headroom for must-deliver commands.
                // Skip tracking/flushing entirely once the target is gone:
                // no point accumulating deltas for a dead channel.
                // While a list is open, cursor moves go to the list, not to
                // KVM — but keep the tracked position current so closing the
                // list does not forward a huge accumulated delta.
                if self.wm.kvm_active_state() && !self.wm.kvm_target_unavailable {
                    let px = position.x as i32;
                    let py = position.y as i32;
                    if self.wm.list_open() {
                        self.wm.kvm_last_mouse_pos = Some((px, py));
                    } else {
                        if let Some((old_x, old_y)) = self.wm.kvm_last_mouse_pos {
                            self.wm.kvm_pending_mouse_dx += px - old_x;
                            self.wm.kvm_pending_mouse_dy += py - old_y;
                        }
                        self.wm.kvm_last_mouse_pos = Some((px, py));
                        self.wm.flush_kvm_mouse(false);
                        // Semantic absolute routing (GameStream sinks only in
                        // effect; CH9329 sinks no-op). Independent of the
                        // relative-delta path so the first move also lands.
                        self.wm.forward_absolute_mouse(position.x, position.y);
                    }
                }

                let window_size = if let Some(ref window) = self.wm.window {
                    let s = window.inner_size();
                    (s.width as f64, s.height as f64)
                } else {
                    (1920.0, 1080.0)
                };
                // Edge detection
                self.wm.input_manager_mut().process_mouse_motion(position.x, position.y, window_size.0, window_size.1);
                if self.wm.update_cursor_visibility() {
                    self.wm.apply_cursor_visibility();
                }
                // Show OSD when cursor enters edge zone — but not while KVM
                // is forwarding: then the pointer is driving the target's
                // desktop, and its edges (taskbar, window corners) are the
                // target's, so the info panel would keep popping up over it.
                if !self.wm.kvm_active_state() && !self.wm.input_manager.active_edges().is_empty() {
                    if let Some(ref mut overlay) = self.wm.overlay {
                        overlay.show_osd();
                    }
                }
                // Store for egui forwarding
                self.wm.last_mouse_pos = Some((position.x as f32, position.y as f32));
                self.wm.drag_window_by_bar();
                // Restart the cursor dot fade. When the dot is on screen it
                // must follow the mouse even if no video frames arrive, so
                // mark the frame dirty and request a redraw (the dot's own
                // hold/fade tail keeps frames coming until it goes invisible).
                self.wm.cursor_dot.on_motion(Instant::now());
                let kvm_active = self.wm.kvm_active_state();
                let dot_visible = (kvm_active && self.wm.cursor_dot.enabled_in_kvm)
                    || (!kvm_active && !self.wm.cursor_visible);
                // An open list or panel shows hover feedback (and a combo
                // popup tracks the pointer), so moves must reach egui.
                if dot_visible || self.wm.list_open() {
                    self.frame_dirty = true;
                    if let Some(window) = &self.wm.window {
                        window.request_redraw();
                    }
                }
            }
            WindowEvent::MouseInput { device_id: _, state, button, .. } => {
                // Hold gesture (both mouse buttons): every button feeds the
                // detector, before anything else claims the event. The event
                // is NOT consumed — it still goes to KVM or egui below.
                let gesture_may_start = self.wm.hold_may_start();
                let gesture_pos = self.wm.last_mouse_pos;
                self.wm.hold_gesture.on_mouse_button(
                    *button,
                    matches!(state, winit::event::ElementState::Pressed),
                    gesture_pos,
                    gesture_may_start,
                    Instant::now(),
                );
                if self.wm.swallow_second_click(
                    *button == winit::event::MouseButton::Left,
                    state.is_pressed(),
                    Instant::now(),
                ) {
                    return;
                }
                // KVM mouse button forwarding (always when active — regardless
                // of focus). KVM consumes clicks on the target system; don't
                // forward to egui. While a list is open the click belongs to
                // the list instead.
                if self.wm.kvm_active_state() && !self.wm.list_open() {
                    let pressed = matches!(state, winit::event::ElementState::Pressed);
                    // Only forward left/right/middle buttons. Ordering (all
                    // inside forward_mouse_button): (a) force-flush ALL
                    // pending motion with the OLD button mask, (b) update
                    // the tracked mask, (c) send the button report with the
                    // NEW mask. A dropped report — especially a release —
                    // would leave a mouse button stuck on the target, so if
                    // the channel is Full it is remembered for retry in
                    // about_to_wait.
                    let bit = match button {
                        winit::event::MouseButton::Left => Some(0x01),
                        winit::event::MouseButton::Right => Some(0x02),
                        winit::event::MouseButton::Middle => Some(0x04),
                        _ => None,
                    };
                    if let Some(bit) = bit {
                        self.wm.forward_mouse_button(bit, pressed);
                    }
                    // KVM consumes the click — don't pass to egui
                    return;
                }

                // last_mouse_pos is stored in physical pixels (winit
                // CursorMoved); egui works in logical points. Convert like the
                // PointerMoved path in render() does, or clicks land at the
                // wrong spot on HiDPI displays.
                let scale = self
                    .wm
                    .window
                    .as_ref()
                    .map(|w| w.scale_factor() as f32)
                    .unwrap_or(1.0);
                // No CursorMoved yet: the pointer position is unknown, and
                // guessing (0,0) would hit the bar's feeds button.
                let Some((px, py)) = self.wm.last_mouse_pos else {
                    return;
                };
                let pos = (px / scale, py / scale);
                self.wm.track_bar_press(*button == winit::event::MouseButton::Left, state.is_pressed(), pos.into());
                let button_map = match button {
                    winit::event::MouseButton::Left => Some(egui::PointerButton::Primary),
                    winit::event::MouseButton::Right => Some(egui::PointerButton::Secondary),
                    winit::event::MouseButton::Middle => Some(egui::PointerButton::Middle),
                    _ => None,
                };
                if let Some(egui_button) = button_map {
                    // Queue for the next run_ui: render() builds a fresh
                    // RawInput each frame, so pushing into egui_ctx.input_mut
                    // here was overwritten before egui ever saw the click.
                    if !self.wm.push_egui_button(egui_button, state.is_pressed(), pos.into()) {
                        return;
                    }
                    self.frame_dirty = true;
                    if let Some(window) = &self.wm.window {
                        window.request_redraw();
                    }
                }
            }
            WindowEvent::MouseWheel { device_id: _, delta, .. } => {
                // Scrolling ends any hold gesture; the event is not consumed.
                self.wm.hold_gesture.on_wheel();
                // KVM scroll wheel forwarding (when active — regardless of
                // focus), except while a list is open: then the wheel
                // scrolls the list.
                if self.wm.kvm_active_state() && !self.wm.list_open() {
                    let scale = self
                        .wm
                        .window
                        .as_ref()
                        .map(|w| w.scale_factor())
                        .unwrap_or(1.0);
                    let wheel_val = self.wm.kvm_wheel_value(delta, scale);
                    self.wm.send_kvm_wheel(wheel_val);
                    // KVM consumes the scroll — don't pass to egui
                    return;
                }
                if !self.wm.list_open() {
                    return;
                }

                let (unit, delta) = match delta {
                    winit::event::MouseScrollDelta::LineDelta(dx, dy) => {
                        (egui::MouseWheelUnit::Line, egui::vec2(*dx, *dy))
                    }
                    winit::event::MouseScrollDelta::PixelDelta(pos) => {
                        let scale = self
                            .wm
                            .window
                            .as_ref()
                            .map(|w| w.scale_factor() as f32)
                            .unwrap_or(1.0);
                        (
                            egui::MouseWheelUnit::Point,
                            egui::vec2(pos.x as f32 / scale, pos.y as f32 / scale),
                        )
                    }
                };
                // Queued like pointer buttons: pushing into egui_ctx.input_mut
                // here would be overwritten by the next run_ui's RawInput.
                self.wm.pending_egui_events.push(egui::Event::MouseWheel {
                    unit,
                    delta,
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::default(),
                });
                self.frame_dirty = true;
                if let Some(window) = &self.wm.window {
                    window.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, cmd: WindowCommand) {
        match cmd {
            WindowCommand::Shutdown => {
                self.wm.shortcut_inhibit.shutdown();
                // Best-effort KVM cleanup before exit: release any keys the
                // user may still be holding down and stop forwarding on the
                // current target. Errors are ignored (the app is exiting);
                // never block the event loop — try_send only.
                if self.wm.kvm_active_state() {
                    if let Some(sink) = self.wm.get_kvm_sink_mut() {
                        let _ = sink.release_all();
                        let _ = sink.set_forwarding(false);
                        debug!("KVM: Shutdown — best-effort ReleaseAll + ToggleForward(false) sent");
                    }
                }
                _event_loop.exit();
            }
            _ => { self.handle_window_command(cmd); }
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // Exit paths that bypass Shutdown/Destroyed. The handler outlives the
        // event loop, so the inhibitor must go now, not on drop.
        self.wm.shortcut_inhibit.shutdown();
        // Stop the config watcher (ticket 12): dropping the handle closes
        // its control channel and the thread exits on its own.
        self.wm.config_watcher = None;
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // With WaitUntil mode, this fires when the event loop wakes up.
        // Frame draining is handled in RedrawRequested handlers.

        // Process device state changes from the monitor channel.
        // Requests are collected into a reused scratch buffer: set_device_status
        // mutably borrows all of WindowManager, so it cannot run while the
        // receiver borrow is alive. The buffer is reused across ticks, so the
        // hot path does not allocate.
        if let Some(ref receiver) = self.wm.device_state_receiver {
            self.wm.device_request_scratch.clear();
            while let Ok(request) = receiver.try_recv() {
                info!("Device state change: {} -> {:?}", request.device_name, request.new_status);
                self.wm.device_request_scratch.push(request);
            }
        }
        if !self.wm.device_request_scratch.is_empty() {
            let count = self.wm.device_request_scratch.len();
            for i in 0..count {
                let status = self.wm.device_request_scratch[i].new_status;
                self.wm.set_device_status(status);
            }
            self.wm.device_request_scratch.clear();
        }

        // Capture-card presence and host reachability for the feeds list,
        // produced on other threads. try_recv only.
        self.wm.apply_feed_status_updates();
        // Result of the settings panel's save worker, if one is running.
        if self.wm.poll_save_result() {
            self.frame_dirty = true;
        }
        // Story 9.2 review P: VNC password saves relayed to the capture
        // thread (un-park + retry a feed parked on the missing password).
        if self.wm.poll_vnc_password_saved() {
            self.frame_dirty = true;
        }
        // First-run welcome screen: picker refresh and its save worker.
        if self.wm.poll_welcome() {
            self.frame_dirty = true;
        }
        // Clipboard worker reply (plan task 4): a paste is queued for the next
        // frame; try_recv only, so a stuck read never blocks the loop.
        if self.wm.poll_clipboard() {
            self.frame_dirty = true;
        }

        // Hold timer: the loop wakes every ~16 ms, so the hold time is
        // checked here. A completed control hold toggles KVM and repaints
        // (the toggle pulse overlay).
        if self.wm.poll_hold_gesture(Instant::now()) {
            self.frame_dirty = true;
        }

        // Retry pending must-deliver KVM commands (key releases, ReleaseAll,
        // mouse button reports) and leftover coalesced mouse motion. These are
        // critical and must not be dropped; retry until successful or
        // disconnected.
        self.wm.retry_pending_kvm_must_deliver();

        // A source-list apply the capture channel refused while it was full:
        // retry until delivered or disconnected. try_send only, never blocks.
        self.wm.retry_pending_capture_apply();

        // Update instability indicator based on recent frame drop rate
        self.wm.update_instability_indicator();

        // Throttled overlay repaint scheduling: while a timed overlay element
        // is live (OSD fade, feedback flash, KVM toggle), request redraws at
        // most every OVERLAY_REDRAW_INTERVAL_MS (15ms) — requesting on every
        // event-loop pass while an overlay is live spins a core under
        // Mailbox/Immediate present modes.
        // Also request the final clear frame when an overlay expires (which
        // used to leave a frozen overlay on screen when no video arrives),
        // and redraw when overlay state changed (any state_generation bump:
        // error / instability / KVM status / a timed element starting, or the
        // edge indicators via the cheap bitmask).
        let overlay_live = self.wm.overlay.as_ref().map_or(false, |o| o.needs_repaint());
        let overlay_generation = self.wm.overlay.as_ref().map_or(0, |o| o.state_generation());
        let edges_mask = active_edges_mask(self.wm.input_manager.active_edges());
        let generation_changed =
            overlay_generation != self.last_overlay_generation
                || edges_mask != self.last_active_edges_mask;
        // Keep the throttled redraw running while the cursor dot is visible or
        // fading (and for one clear frame after), so frames keep coming even
        // when no video arrives.
        let dot_animating = self
            .wm
            .cursor_dot
            .is_animating(Instant::now(), self.wm.kvm_active_state());
        // A present is still owed (frame_dirty is cleared only after a
        // successful present): keep retrying at the throttled rate, so a
        // trigger consumed below is not stranded if render() bailed out on a
        // still-visible window (acquire Timeout after the retry cap).
        if self.egui_repaint_at.is_some_and(|at| at <= Instant::now()) {
            self.egui_repaint_at = None;
            self.frame_dirty = true;
        }
        let present_owed = self.frame_dirty;
        if overlay_redraw_due(
            overlay_live || dot_animating,
            self.overlay_was_live || self.cursor_dot_was_live,
            // Keep repainting while a list is open so hover feedback, probe
            // results and scrolling are drawn promptly.
            generation_changed || present_owed || self.wm.list_open(),
            self.last_overlay_redraw.elapsed(),
        ) {
            if let Some(window) = &self.wm.window {
                window.request_redraw();
            }
            self.last_overlay_redraw = Instant::now();
            // Consume the one-shot triggers once the redraw is requested. If
            // render() then bails out before presenting, frame_dirty stays set
            // and `present_owed` above keeps re-requesting at the throttled
            // rate until a present succeeds.
            if !overlay_live {
                self.overlay_was_live = false;
            }
            self.last_overlay_generation = overlay_generation;
            // Only consume an edge change once its redraw is requested; a change
            // inside the throttle window must survive to the next tick.
            self.last_active_edges_mask = edges_mask;
        }

        // Set the next wake-up time to ~16ms from now (one frame at 60fps).
        // This ensures the event loop sleeps when idle but wakes periodically
        // — at or past the 15ms overlay-redraw throttle interval, so every
        // wake satisfies the throttle and throttled overlay repaints still
        // happen while an overlay is live — and checks for pending frames.
        // If a redraw is requested via the proxy, it will wake immediately.
        let next_wake = std::time::Instant::now() + std::time::Duration::from_millis(16);
        event_loop.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(next_wake));
    }

    fn new_events(&mut self, _event_loop: &ActiveEventLoop, _cause: StartCause) {}
}

impl WindowManager {
    /// Update the KVM connection status in the overlay based on the active target.
    fn update_kvm_connection_status(&mut self) {
        if let Some(ref mut overlay) = self.overlay {
            if let Some(ref manager) = self.kvm_manager {
                if manager.active_feed().is_some() {
                    if manager.active_target_enabled() {
                        overlay.set_kvm_connection_status("Connected".to_string());
                    } else {
                        overlay.set_kvm_connection_status("See-only".to_string());
                    }
                } else {
                    overlay.set_kvm_connection_status("Disconnected".to_string());
                }
            }
        }
    }

    /// Update cursor visibility based on edge detection state.
    fn update_cursor_visibility(&mut self) -> bool {
        // Keep the cursor visible while a list is open so its rows can be
        // clicked, and while it is over the top bar (KVM off) so the bar's
        // list buttons can be.
        if self.list_open() || self.cursor_over_top_bar() {
            let was_visible = self.cursor_visible;
            self.cursor_visible = true;
            return was_visible != self.cursor_visible;
        }
        let edges = self.input_manager.active_edges();
        let was_visible = self.cursor_visible;
        if !edges.is_empty() {
            self.cursor_visible = true;
            self.last_edge_time = Some(Instant::now());
        } else if self.cursor_hide_timeout_ms > 0 {
            match self.last_edge_time {
                Some(last_edge) => {
                    if last_edge.elapsed().as_millis() >= self.cursor_hide_timeout_ms as u128 {
                        self.cursor_visible = false;
                    }
                }
                None => {}
            }
        }
        was_visible != self.cursor_visible
    }

    /// Whether the last known cursor position is on the drawn top bar and KVM
    /// is off (with KVM on, the pointer belongs to the target).
    fn cursor_over_top_bar(&self) -> bool {
        if self.kvm_active_state() {
            return false;
        }
        let (Some(bar), Some((x, y)), Some(window)) =
            (self.bar_hits.bar, self.last_mouse_pos, self.window.as_ref())
        else {
            return false;
        };
        let scale = window.scale_factor() as f32;
        bar.contains(egui::pos2(x / scale, y / scale))
    }

    /// Apply cursor visibility to the winit window.
    fn apply_cursor_visibility(&mut self) {
        // While controlling, `toggle_to_active` has already made the pointer
        // see-through; hiding it as well would pin it (see there).
        #[cfg(windows)]
        if self.kvm_active_state() {
            return;
        }
        if let Some(ref window) = self.window {
            window.set_cursor_visible(self.cursor_visible);
        }
    }

    /// Capture the current rendered frame and save as PPM (Portable Pixmap).
    /// Uses wgpu buffer readback from the last YUV frame data.
    pub fn take_screenshot(&mut self, path: &str) {
        info!("Taking screenshot to {}", path);

        if let Some(ref mut renderer) = self.renderer {
            if let Err(e) = renderer.capture_frame_ppm(path) {
                warn!("Screenshot failed: {}", e);
            }
        } else {
            warn!("No renderer available for screenshot");
        }
    }

    fn build_window_attrs(&self) -> winit::window::WindowAttributes {
        // The app ID sets the Wayland `app_id`, and in winit 0.30 the X11
        // `WM_CLASS` from the same shared field — so importing only the
        // Wayland trait covers both (importing both makes the call ambiguous).
        // Other systems take the name from the program itself.
        #[cfg(target_os = "linux")]
        let attrs = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            let app_id = device_manager::app_paths::APP_ID;
            winit::window::WindowAttributes::default().with_name(app_id, app_id)
        };
        #[cfg(not(target_os = "linux"))]
        let attrs = winit::window::WindowAttributes::default();
        // The icon that cli_interface/build.rs puts into the program.
        #[cfg(windows)]
        let attrs = {
            use winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
            let icon = winit::window::Icon::from_resource(1, None).ok();
            attrs.with_window_icon(icon.clone()).with_taskbar_icon(icon)
        };
        let mut attrs = attrs
            .with_title(window_title(&self.config.title))
            .with_decorations(!self.config.decorationless)
            .with_transparent(self.config.transparent)
            .with_resizable(self.config.resizable);

        if self.config.width > 0 && self.config.height > 0 {
            attrs = attrs.with_inner_size(winit::dpi::PhysicalSize::new(
                self.config.width, self.config.height,
            ));
        }

        // Apply window position if x/y are set (non-negative).
        // monitor_index is a separate setting - positioning works independently.
        if self.config.x >= 0 && self.config.y >= 0 {
            attrs = attrs.with_position(winit::dpi::Position::Physical(
                winit::dpi::PhysicalPosition::new(self.config.x, self.config.y),
            ));
        }

        attrs
    }
}

/// The title for the main window. An empty or whitespace-only configured
/// title means "no title of its own", so the window shows the app's name;
/// any other configured title is used unchanged.
fn window_title(configured: &str) -> &str {
    if configured.trim().is_empty() {
        device_manager::app_paths::APP_NAME
    } else {
        configured
    }
}

/// The list whose button in the top bar contains `pos` (points).
fn bar_button_at(hits: &BarHits, pos: egui::Pos2) -> Option<ListKind> {
    if hits.apps.is_some_and(|r| r.contains(pos)) {
        Some(ListKind::Apps)
    } else if hits.feeds.is_some_and(|r| r.contains(pos)) {
        Some(ListKind::Feeds)
    } else {
        None
    }
}

/// A left press on an empty part of the top bar.
#[derive(Debug, Clone, Copy, PartialEq)]
enum BarPress {
    None,
    /// Held since this position (points); a click unless it moves.
    Down(egui::Pos2),
    /// The window system is moving the window.
    Dragging,
}

/// How far the pointer moves, in points, before a press on the bar moves the
/// window. Below egui's own click tolerance of 6.
const BAR_DRAG_THRESHOLD: f32 = 4.0;

/// Where egui is told a window drag or a mouse hold ended: on nothing.
const FAR_AWAY: egui::Pos2 = egui::pos2(-10_000.0, -10_000.0);

/// The mouse buttons egui hears of, each at its own discriminant.
const EGUI_BUTTONS: [egui::PointerButton; 3] =
    [egui::PointerButton::Primary, egui::PointerButton::Secondary, egui::PointerButton::Middle];

/// How soon after a click on "Control" a left press is its second click.
const SECOND_CLICK_WINDOW: Duration = Duration::from_millis(300);

/// And how near to it, in physical pixels.
const SECOND_CLICK_DISTANCE: f32 = 16.0;

/// How long the full screen key stays ignored after its last event when its
/// release never arrives.
const FULLSCREEN_KEY_QUIET: Duration = Duration::from_millis(1000);

/// The key a hotkey is compared with. A key that types an ASCII letter counts
/// as that letter wherever the layout has it; any other key, also a letter
/// key of a Cyrillic or Greek layout, counts by its position.
fn hotkey_code(code: Option<winit::keyboard::KeyCode>, logical: &Key) -> Option<winit::keyboard::KeyCode> {
    use winit::keyboard::KeyCode::*;
    const LETTERS: [winit::keyboard::KeyCode; 26] = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM,
        KeyN, KeyO, KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
    ];
    match logical {
        Key::Character(typed) => match typed.as_bytes() {
            [c] if c.is_ascii_alphabetic() => Some(LETTERS[(c.to_ascii_lowercase() - b'a') as usize]),
            _ => code,
        },
        _ => code,
    }
}

/// What a click on one of the bar's plain buttons does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BarAction {
    Control,
    Fullscreen,
    Quit,
}

/// The parsed full screen key and its name for the top bar. An older binding
/// on the same key keeps it: then full screen has no key.
fn fullscreen_key_and_hint(input: &AppConfig) -> (Option<ParsedKey>, String) {
    if let Some(owner) = input.fullscreen_key_taken_by() {
        info!("'{}' is already used by {owner} — no full screen key", input.fullscreen_key);
        return (None, String::new());
    }
    match crate::input::parse_key_name(&input.fullscreen_key) {
        Some(key) => (Some(key), input.fullscreen_key.clone()),
        None => {
            warn!("Unrecognized key name '{}' for input.fullscreen_key — hotkey disabled", input.fullscreen_key);
            (None, String::new())
        }
    }
}

/// Whether a tap of a quit key leaves full screen instead of explaining how
/// to quit.
fn tap_leaves_fullscreen(key: QuitKey, fullscreen: bool) -> bool {
    key == QuitKey::Esc && fullscreen
}

/// Whether `code` is `key` with exactly the modifier the binding names held,
/// and none when it names none (so Ctrl+F is not F).
fn exact_key_match(
    key: Option<ParsedKey>,
    code: Option<winit::keyboard::KeyCode>,
    mods: crate::input::ModifiersState,
) -> bool {
    use crate::input::Modifier;
    key.is_some_and(|key| {
        Some(key.code) == code
            && [Modifier::Shift, Modifier::Ctrl, Modifier::Alt, Modifier::Logo]
                .into_iter()
                .all(|m| m.matches(mods) == (key.required_modifier == Some(m)))
    })
}

/// The plain button in the top bar that contains `pos` (points).
fn bar_action_at(hits: &BarHits, pos: egui::Pos2) -> Option<BarAction> {
    let hit = |r: Option<egui::Rect>| r.is_some_and(|r| r.contains(pos));
    if hit(hits.control) {
        Some(BarAction::Control)
    } else if hit(hits.fullscreen) {
        Some(BarAction::Fullscreen)
    } else if hit(hits.quit) {
        Some(BarAction::Quit)
    } else {
        None
    }
}

/// Decide whether a keyboard event should trigger a local app shortcut
/// (holding Esc or Q to quit, Ctrl+C, Ctrl+S screenshot, digit feed select,
/// Tab/Shift+Tab cycling).
///
/// Local shortcuts fire only when:
/// - the event is a key PRESS — a RELEASE must never re-trigger an action,
/// - egui does not want keyboard input (e.g. a text field has focus), and
/// - KVM is not Active — while KVM is Active, keys belong to the CH9329 target.
///
/// The triple-Ctrl KVM toggle gesture is handled separately in the caller and
/// is not subject to this gate.
///
/// This helper gates LOCAL shortcuts only — KVM forwarding is never gated by
/// egui's keyboard grab. While KVM is Active, presses and releases are
/// forwarded to the target regardless of `egui_wants_keyboard`; the caller
/// must not return early on egui focus while KVM is Active, because a
/// swallowed release would leave a key stuck down on the target.
fn local_shortcut_allowed(
    state: winit::event::ElementState,
    egui_wants_keyboard: bool,
    kvm_is_active: bool,
) -> bool {
    state == winit::event::ElementState::Pressed
        && !egui_wants_keyboard
        && !kvm_is_active
}

/// Compute the 1-based feed number after cycling devices (Tab / Shift+Tab).
///
/// Returns `None` when no capture devices are configured (`device_count == 0`)
/// so callers no-op instead of dividing by zero or underflowing. An
/// `active_feed` outside `0..device_count` (e.g. the device list shrank after
/// a config reload) is treated as device 0, so the result is always a valid
/// 1-based feed index.
fn cycle_feed_index(active_feed: usize, device_count: usize, next: bool) -> Option<usize> {
    if device_count == 0 {
        return None;
    }
    let active_feed = if active_feed < device_count { active_feed } else { 0 };
    let dev = if next {
        (active_feed + 1) % device_count
    } else if active_feed == 0 {
        device_count - 1
    } else {
        active_feed - 1
    };
    Some(dev + 1)
}

/// Clamp a value to the SYMMETRIC range -127..=127 and return the clamped
/// value plus the remainder. CH9329 relative mouse deltas are signed bytes,
/// but the range is kept symmetric (-128 would be one step larger in the
/// negative direction, making left/up slower than right/down).
/// Used for mouse motion coalescing: accumulate large deltas, send clamped portions.
///
/// # Examples
/// ```ignore
/// let (clamped, remainder) = clamp_to_i8_with_remainder(200);
/// assert_eq!(clamped, 127);
/// assert_eq!(remainder, 73);
/// ```
fn clamp_to_i8_with_remainder(value: i32) -> (i8, i32) {
    const MAX: i32 = 127;
    // CH9329 relative deltas are symmetric: -127..=127, NOT the full
    // i8 range (-128..=127).
    const MIN: i32 = -127;
    
    if value > MAX {
        (MAX as i8, value - MAX)
    } else if value < MIN {
        (MIN as i8, value - MIN)
    } else {
        (value as i8, 0)
    }
}

/// Compute the next coalesced mouse report from the accumulated pending deltas.
///
/// Returns `Some((dx, dy, remainder_dx, remainder_dy))`: `(dx, dy)` are the
/// values to send this flush (each within the i8 range the CH9329 protocol
/// accepts) and the remainders stay pending for the next flush. Returns `None`
/// when there is nothing to send (both deltas are zero). Pure helper — no
/// state, unit-testable in isolation.
///
/// # Examples
/// ```ignore
/// assert_eq!(next_mouse_report(0, 0), None);
/// assert_eq!(next_mouse_report(300, -300), Some((127, -127, 173, -173)));
/// ```
fn next_mouse_report(pending_dx: i32, pending_dy: i32) -> Option<(i8, i8, i32, i32)> {
    if pending_dx == 0 && pending_dy == 0 {
        return None;
    }
    let (dx, remainder_dx) = clamp_to_i8_with_remainder(pending_dx);
    let (dy, remainder_dy) = clamp_to_i8_with_remainder(pending_dy);
    Some((dx, dy, remainder_dx, remainder_dy))
}

/// Logical pixels per wheel line — what KWin and GTK report for one wheel
/// step. A touchpad's small PixelDelta movements (about 15 px) map to one
/// line, not to a burst of wheel notches.
const PIXELS_PER_LINE: f64 = 15.0;

/// Accumulates fractional wheel lines so fine wheels (touchpads) send
/// whole wheel lines instead of one oversized report. A driver target
/// (VNC or SPICE) turns every 4 wheel units into a guest notch; the
/// leftover fraction waits here until it adds up to a line.
#[derive(Default)]
struct WheelSteps {
    rest: f64,
}

impl WheelSteps {
    /// Wheel units (whole lines × 4) accumulated from `lines` wheel lines,
    /// keeping the fraction for the next call. Non-finite input is
    /// ignored; a direction reversal drops the leftover fraction; more
    /// than ten lines in one event are dropped, not kept.
    fn units(&mut self, lines: f64) -> i8 {
        if !lines.is_finite() {
            return 0;
        }
        // A reversal abandons the leftover fraction: it belongs to the
        // direction the user just left.
        if self.rest * lines < 0.0 {
            self.rest = 0.0;
        }
        self.rest += lines;
        let whole = self.rest.trunc();
        self.rest -= whole;
        (whole.clamp(-10.0, 10.0) * 4.0) as i8
    }
}

/// Whether a best-effort mouse report may be sent given the channel's current
/// length and capacity. Must-deliver commands (key releases, ReleaseAll)
/// need headroom, so motion is only sent while the channel is less than half
/// full — with a floor of 1 so a capacity-1 channel can still send when empty.
/// Pure helper — no state, unit-testable in isolation.
fn mouse_send_allowed(len: usize, capacity: usize) -> bool {
    let limit = std::cmp::max(1, capacity / 2);
    len < limit
}

/// Minimum spacing between overlay-driven repaints (one frame at 60Hz).
/// Requesting a redraw on every event-loop pass while an overlay is live
/// spins a full core under Mailbox/Immediate present modes; throttling to
/// this interval keeps the fade/flash animations smooth without the spin.
/// Set to 15ms rather than 16ms: the event loop wakes every 16ms, so a
/// 16ms throttle can skip alternate wakes to clock jitter (elapsed lands
/// just under the threshold) and halve the effective repaint rate.
const OVERLAY_REDRAW_INTERVAL_MS: u64 = 15;

/// Pure decision helper for overlay-driven redraw scheduling.
///
/// A redraw is due when there is something to paint (a timed overlay element
/// is live, the previous frame had one and this one does not — the one-shot
/// clear frame — or overlay state changed: any `state_generation` bump such
/// as error / instability / KVM status / a timed element starting, or edge
/// indicator changes) AND at least `OVERLAY_REDRAW_INTERVAL_MS` has elapsed
/// since the last overlay-driven redraw request.
///
/// ALL paths respect the throttle, including the clear frame and state
/// changes: the bookkeeping only advances after a successful present, so a
/// window that cannot present (minimized, occluded, zero size) would
/// otherwise re-enter the due branch on every event-loop pass and spin a
/// core. A clear/state frame arriving at most one interval late is
/// imperceptible.
///
/// Pure helper — no state, unit-testable in isolation.
fn overlay_redraw_due(
    live: bool,
    was_live: bool,
    generation_changed: bool,
    since_last_overlay_redraw: Duration,
) -> bool {
    if !(live || was_live || generation_changed) {
        return false;
    }
    since_last_overlay_redraw >= Duration::from_millis(OVERLAY_REDRAW_INTERVAL_MS)
}

/// Cheap bitmask over the active edge set (max 4 bits) so the redraw
/// scheduler can detect edge-indicator changes without a per-tick
/// allocation. Pure helper — no state, unit-testable in isolation.
fn active_edges_mask(edges: &HashSet<Edge>) -> u8 {
    let mut mask = 0u8;
    if edges.contains(&Edge::Top) {
        mask |= 1;
    }
    if edges.contains(&Edge::Bottom) {
        mask |= 2;
    }
    if edges.contains(&Edge::Left) {
        mask |= 4;
    }
    if edges.contains(&Edge::Right) {
        mask |= 8;
    }
    mask
}

#[cfg(test)]
#[path = "window_tests.rs"]
mod tests;
