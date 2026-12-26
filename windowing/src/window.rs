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
mod tests {
    use super::{

        active_edges_mask, apply_key_press_supersede, clamp_to_i8_with_remainder,
        cycle_feed_index, local_shortcut_allowed, mouse_send_allowed, next_mouse_report,
        overlay_redraw_due, window_title, AppConfig, Ch9329Sink, KvmManager, KvmState,
        NetworkFeedStatus, SinkError, WindowAppHandler, WindowConfig, WheelSteps, WindowManager,
    };

    use crate::config::Edge;
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use winit::event::ElementState;

    #[test]
    fn window_title_falls_back_to_app_name_when_blank() {
        // Empty and whitespace-only titles both mean "Pouncelot".
        assert_eq!(window_title(""), device_manager::app_paths::APP_NAME);
        assert_eq!(window_title(" \t\n "), device_manager::app_paths::APP_NAME);
        // A custom title is used unchanged.
        assert_eq!(window_title("My Capture Wall"), "My Capture Wall");
    }

    #[test]
    fn local_shortcut_fires_only_on_pressed() {
        assert!(local_shortcut_allowed(ElementState::Pressed, false, false));
        // A release must never trigger a local action.
        assert!(!local_shortcut_allowed(ElementState::Released, false, false));
    }

    #[test]
    fn local_shortcut_blocked_while_kvm_active() {
        assert!(!local_shortcut_allowed(ElementState::Pressed, false, true));
        assert!(!local_shortcut_allowed(ElementState::Released, false, true));
    }

    #[test]
    fn local_shortcut_blocked_when_egui_wants_keyboard() {
        assert!(!local_shortcut_allowed(ElementState::Pressed, true, false));
        assert!(!local_shortcut_allowed(ElementState::Released, true, false));
        // egui's grab still suppresses LOCAL shortcuts while KVM is Active —
        // the keys belong to the target. (KVM forwarding itself is NOT gated
        // by egui; see the conditional guard in handle_keyboard_input.)
        assert!(!local_shortcut_allowed(ElementState::Pressed, true, true));
        assert!(!local_shortcut_allowed(ElementState::Released, true, true));
    }

    #[test]
    fn cycle_next_wraps_around() {
        // 0-based device 0 → device 1 → feed 2
        assert_eq!(cycle_feed_index(0, 3, true), Some(2));
        // last device wraps to device 0 → feed 1
        assert_eq!(cycle_feed_index(2, 3, true), Some(1));
    }

    #[test]
    fn cycle_prev_wraps_around() {
        // first device wraps to last device → feed 3
        assert_eq!(cycle_feed_index(0, 3, false), Some(3));
        assert_eq!(cycle_feed_index(2, 3, false), Some(2));
    }

    #[test]
    fn cycle_with_no_devices_is_none() {
        assert_eq!(cycle_feed_index(0, 0, true), None);
        assert_eq!(cycle_feed_index(0, 0, false), None);
    }

    #[test]
    fn cycle_single_device_stays_on_it() {
        assert_eq!(cycle_feed_index(0, 1, true), Some(1));
        assert_eq!(cycle_feed_index(0, 1, false), Some(1));
    }

    #[test]
    fn cycle_out_of_range_active_feed_is_clamped() {
        // active_feed >= device_count must not yield an out-of-range feed
        // (e.g. Some(3) when only 2 devices exist) — treat it as device 0.
        assert_eq!(cycle_feed_index(3, 2, true), Some(2));
        assert_eq!(cycle_feed_index(3, 2, false), Some(2));
        assert_eq!(cycle_feed_index(2, 2, true), Some(2));
        assert_eq!(cycle_feed_index(99, 1, false), Some(1));
    }

    #[test]
    fn test_clamp_to_i8_with_remainder_zero() {
        let (clamped, remainder) = clamp_to_i8_with_remainder(0);
        assert_eq!(clamped, 0);
        assert_eq!(remainder, 0);
    }

    #[test]
    fn test_clamp_to_i8_with_remainder_within_range() {
        let (clamped, remainder) = clamp_to_i8_with_remainder(50);
        assert_eq!(clamped, 50);
        assert_eq!(remainder, 0);

        let (clamped, remainder) = clamp_to_i8_with_remainder(-50);
        assert_eq!(clamped, -50);
        assert_eq!(remainder, 0);
    }

    #[test]
    fn test_clamp_to_i8_with_remainder_positive_overflow() {
        // 200 exceeds MAX (127) by 73
        let (clamped, remainder) = clamp_to_i8_with_remainder(200);
        assert_eq!(clamped, 127);
        assert_eq!(remainder, 73);

        // 128 is just over the boundary
        let (clamped, remainder) = clamp_to_i8_with_remainder(128);
        assert_eq!(clamped, 127);
        assert_eq!(remainder, 1);

        // 255 exceeds by 128
        let (clamped, remainder) = clamp_to_i8_with_remainder(255);
        assert_eq!(clamped, 127);
        assert_eq!(remainder, 128);
    }

    #[test]
    fn test_clamp_to_i8_with_remainder_negative_overflow() {
        // -200 exceeds MIN (-127) by -73
        let (clamped, remainder) = clamp_to_i8_with_remainder(-200);
        assert_eq!(clamped, -127);
        assert_eq!(remainder, -73);

        // -129 is just under the boundary
        let (clamped, remainder) = clamp_to_i8_with_remainder(-129);
        assert_eq!(clamped, -127);
        assert_eq!(remainder, -2);

        // -256 exceeds by -129
        let (clamped, remainder) = clamp_to_i8_with_remainder(-256);
        assert_eq!(clamped, -127);
        assert_eq!(remainder, -129);
    }

    #[test]
    fn test_clamp_to_i8_with_remainder_at_boundaries() {
        // Exactly at MAX
        let (clamped, remainder) = clamp_to_i8_with_remainder(127);
        assert_eq!(clamped, 127);
        assert_eq!(remainder, 0);

        // Exactly at MIN
        let (clamped, remainder) = clamp_to_i8_with_remainder(-127);
        assert_eq!(clamped, -127);
        assert_eq!(remainder, 0);

        // One below MIN: clamps to MIN, remainder carries the overflow
        let (clamped, remainder) = clamp_to_i8_with_remainder(-128);
        assert_eq!(clamped, -127);
        assert_eq!(remainder, -1);
    }

    fn wm_with_devices(n: usize) -> WindowManager {
        WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            n,
        )
    }

    #[test]
    fn zero_sources_feed_keys_and_cycling_are_noops() {
        let mut wm = wm_with_devices(0);
        wm.switch_feed(1);
        wm.switch_feed(0);
        wm.switch_feed(9);
        assert_eq!(wm.active_feed(), 0);
        assert_eq!(cycle_feed_index(wm.active_feed, wm.device_count, true), None);
        assert_eq!(cycle_feed_index(wm.active_feed, wm.device_count, false), None);
        wm.set_initial_feed(0);
        assert_eq!(wm.active_feed(), 0);
        // Empty feed table and list rows: only the settings row remains.
        let (tx, rx) = crossbeam_channel::unbounded();
        wm.set_feeds(Vec::new(), tx, rx);
        wm.set_device_names(Vec::new());
        wm.list_sections_dirty = true;
        let rows = wm.list_sections(crate::feed_menu::ListKind::Feeds);
        assert!(!rows.is_empty());
    }

    #[test]
    fn zero_sources_sets_no_sources_overlay_state() {
        let mut wm = wm_with_devices(0);
        wm.overlay = Some(crate::overlay::Overlay::default());
        wm.sync_top_bar();
        assert!(wm.overlay.as_ref().map_or(false, |o| o.no_sources()));

        let mut wm = wm_with_devices(2);
        wm.overlay = Some(crate::overlay::Overlay::default());
        wm.sync_top_bar();
        assert!(!wm.overlay.as_ref().map_or(true, |o| o.no_sources()));
    }

    /// Task 1 (B1/B2): while the first-run welcome page is open the "No
    /// sources — press …" hint must not be switched on (the welcome Area
    /// paints over the overlay, so the hint would be hidden anyway and
    /// only confuse the state); once it is skipped, the hint returns.
    #[test]
    fn no_sources_hint_is_suppressed_while_welcome_is_open() {
        let mut wm = wm_with_devices(0);
        wm.overlay = Some(crate::overlay::Overlay::default());
        wm.sync_top_bar();
        assert!(
            wm.overlay.as_ref().map_or(false, |o| o.no_sources()),
            "no sources and no welcome page: the hint is shown"
        );

        wm.show_welcome();
        wm.sync_top_bar();
        assert!(
            !wm.overlay.as_ref().map_or(true, |o| o.no_sources()),
            "welcome page open: the hint must stay off"
        );

        wm.apply_welcome_action(crate::welcome::WelcomeAction::Skip);
        wm.sync_top_bar();
        assert!(
            wm.overlay.as_ref().map_or(false, |o| o.no_sources()),
            "welcome page skipped: the hint is shown again"
        );
    }

    /// R3: the overlay must know a modal screen is open — the centred
    /// password request must not shine through the translucent settings
    /// panel or welcome page. `sync_top_bar` passes it the same way it
    /// passes the welcome state for the "No sources" hint.
    #[test]
    fn sync_top_bar_passes_the_modal_state_to_the_overlay() {
        let mut wm = wm_with_devices(2);
        wm.overlay = Some(crate::overlay::Overlay::default());
        wm.sync_top_bar();
        assert!(!wm.overlay.as_ref().map_or(true, |o| o.modal_open()));

        wm.show_welcome();
        wm.sync_top_bar();
        assert!(
            wm.overlay.as_ref().map_or(false, |o| o.modal_open()),
            "welcome page open: the overlay must know"
        );

        wm.apply_welcome_action(crate::welcome::WelcomeAction::Skip);
        wm.sync_top_bar();
        assert!(!wm.overlay.as_ref().map_or(true, |o| o.modal_open()));

        wm.open_settings_panel(crate::settings_panel::Section::Sources);
        wm.sync_top_bar();
        assert!(
            wm.overlay.as_ref().map_or(false, |o| o.modal_open()),
            "settings panel open: the overlay must know"
        );
    }

    #[test]
    fn initial_feed_is_applied_and_switches_are_saved() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let state = dir.path().join("state.yaml");
        let mut wm = wm_with_devices(3);
        wm.set_initial_feed(5); // out of range: ignored
        assert_eq!(wm.active_feed(), 0);
        wm.set_initial_feed(2);
        assert_eq!(wm.active_feed(), 2);
        wm.set_device_names(vec!["a".into(), "b".into(), "c".into()]);
        assert_eq!(wm.device_name, "c");
        wm.set_state_saver(crate::state_saver::StateSaver::new(
            state.to_string_lossy().into_owned(),
        ));
        wm.switch_feed(2); // feed number 2 -> device index 1
        assert_eq!(wm.active_feed(), 1);
        drop(wm); // stops the saver and flushes
        assert_eq!(device_manager::load_state(&state.to_string_lossy()), Some(1));
    }

    /// Regression: switching feeds with a mouse button HELD (no pending
    /// flag set) must still flush ReleaseAll to the OLD target and reset
    /// the tracked button masks. Previously the cleanup was gated on the
    /// pending flags alone, so a held button stayed stuck on the old
    /// target and the mask leaked into the new target's first report.
    #[test]
    fn test_switch_feed_resets_held_buttons_and_flushes_release_all() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            2,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);
        // Simulate a held right button with NO pending flags set — the
        // exact state that used to slip through the old gated cleanup.
        wm.kvm_mouse_buttons = 0x02;
        wm.pending_release_all = false;
        wm.pending_key_release = false;
        // A queued button report that switch_feed must clear (it belongs to
        // the OLD target; it must not leak into a retry against the new one).
        wm.kvm_mouse_buttons = 0x02;
        wm.enqueue_pending_button_mask();

        wm.switch_feed(2); // active_feed 0 -> device index 1

        // ReleaseAll must have been sent to the OLD target's channel.
        match rx.try_recv() {
            Ok(msg) => assert!(
                matches!(msg.command, input_forwarder::Command::ReleaseAll),
                "expected ReleaseAll, got {:?}",
                msg.command
            ),
            Err(e) => panic!("expected ReleaseAll on the old target's channel: {:?}", e),
        }
        // All tracked state must be cleared — nothing may leak to the new target.
        assert_eq!(wm.kvm_mouse_buttons, 0);
        assert_eq!(wm.kvm_delivered_buttons, 0);
        assert!(!wm.pending_release_all);
        assert!(!wm.pending_key_release);
        assert_eq!(wm.pending_button_len, 0, "the button queue must not leak to the new target");
        assert_eq!(wm.pre_click_motion, (0, 0), "the pre-click snapshot must not leak to the new target");
        assert!(wm.pending_toggle_forward.is_none());
    }

    /// Regression (fix #5): when the old target's channel is FULL during a
    /// feed switch, its ReleaseAll must not be dropped — a held key would
    /// stay stuck on the old target. The release is kept pending for the OLD
    /// target's sender and retried until it is delivered.
    #[test]
    fn test_switch_feed_keeps_release_all_pending_when_old_channel_full() {
        // Bounded channel with capacity 1, already filled: the ReleaseAll
        // switch_feed tries to flush to the old target cannot fit.
        let (tx, rx) = crossbeam_channel::bounded(1);
        tx.try_send(input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::ReleaseKeys,
        })
        .expect("filler send");

        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            2,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);
        // A button is held on the old target, so switch_feed tries to flush
        // ReleaseAll — but the channel is full.
        wm.kvm_mouse_buttons = 0x01;

        wm.switch_feed(2); // active_feed 0 -> device index 1

        // Legacy single-sender mode: the "old" and new target share this
        // channel, so the kept release must NOT sit in the old-target list
        // (it could land after a fresh key press on the current target). It
        // is handed to the current target's must-deliver ReleaseAll instead.
        assert!(
            wm.pending_old_target_releases.is_empty(),
            "a pending release for the CURRENT target's channel must leave the old-target list"
        );
        assert!(
            wm.pending_release_all,
            "the release must become the current target's must-deliver ReleaseAll"
        );

        // Drain the filler so the channel has room; one retry tick delivers it.
        let filler = rx.try_recv().expect("filler message");
        assert!(matches!(filler.command, input_forwarder::Command::ReleaseKeys));
        wm.retry_pending_kvm_must_deliver();
        match rx.try_recv() {
            Ok(msg) => assert!(
                matches!(msg.command, input_forwarder::Command::ReleaseAll),
                "expected retried ReleaseAll, got {:?}",
                msg.command
            ),
            Err(e) => panic!("expected retried ReleaseAll: {:?}", e),
        }
    }

    /// Old-target releases on a DIFFERENT channel than the current target:
    /// kept while Full, delivered once there is room, dropped when the
    /// channel disconnects — filtered in place, never retried forever.
    #[test]
    fn test_old_target_release_retry_full_delivered_disconnected() {
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            2,
        );
        let msg = || input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::ReleaseKeys,
        };
        let (full_tx, full_rx) = crossbeam_channel::bounded(1);
        full_tx.try_send(msg()).expect("filler");
        let (dead_tx, dead_rx) = crossbeam_channel::bounded::<input_forwarder::CH9329Message>(1);
        drop(dead_rx);
        wm.pending_old_target_releases.push(Box::new(Ch9329Sink::new(full_tx)));
        wm.pending_old_target_releases.push(Box::new(Ch9329Sink::new(dead_tx)));

        wm.retry_pending_kvm_must_deliver();
        assert_eq!(
            wm.pending_old_target_releases.len(),
            1,
            "disconnected entry dropped, full entry kept"
        );

        full_rx.try_recv().expect("filler");
        wm.retry_pending_kvm_must_deliver();
        assert!(wm.pending_old_target_releases.is_empty());
        let got = full_rx.try_recv().expect("retried ReleaseAll");
        assert!(matches!(got.command, input_forwarder::Command::ReleaseAll));
    }

    /// Regression: while a button report is pending retry, flush_kvm_mouse
    /// must not send ANY motion — post-click motion would overtake the
    /// button report, which the target would read as a drag with a press it
    /// has not accepted yet. Motion accumulates in the normal bucket until
    /// the retry delivers the button; afterwards it flows with the NEW mask.
    #[test]
    fn test_flush_kvm_mouse_holds_motion_while_button_pending() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);
        // Target holds mask 0x01; a newer press (0x03) is tracked locally
        // but its button report has not been delivered yet.
        wm.kvm_delivered_buttons = 0x01;
        wm.kvm_mouse_buttons = 0x03;
        wm.enqueue_pending_button_mask();
        wm.kvm_pending_mouse_dx = 10;

        wm.flush_kvm_mouse(false);

        assert!(
            rx.is_empty(),
            "no motion may be sent while a button report is pending"
        );
        assert_eq!(
            wm.kvm_pending_mouse_dx, 10,
            "motion stays accumulated until the button is delivered"
        );
        assert_eq!(wm.pending_button_len, 1);

        // The retry delivers the button report; now the post-click motion
        // may flow, carrying the delivered (new) mask.
        wm.clear_pending_button_queue();
        wm.kvm_delivered_buttons = 0x03;

        wm.flush_kvm_mouse(false);

        let msg = rx.try_recv().expect("motion report expected");
        match msg.command {
            input_forwarder::Command::SendMouse { buttons, dx, .. } => {
                assert_eq!(buttons, 0x03, "motion after button delivery carries the new mask");
                assert_eq!(dx, 10);
            }
            other => panic!("expected SendMouse, got {:?}", other),
        }
    }

    /// Regression: click ordering. A button press must first force-flush
    /// ALL pending motion with the OLD (delivered) mask, then update the
    /// tracked mask, then send the button report with the NEW mask — so
    /// the target sees motion-then-press, never press-then-drag.
    #[test]
    fn test_forward_mouse_button_flushes_motion_before_press() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);
        // 300px of pending motion, nothing delivered yet (mask 0).
        wm.kvm_pending_mouse_dx = 300;

        wm.forward_mouse_button(0x01, true); // left press

        let mut dxs: Vec<i8> = Vec::new();
        let mut buttons: Vec<u8> = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            match msg.command {
                input_forwarder::Command::SendMouse { buttons: b, dx, .. } => {
                    dxs.push(dx);
                    buttons.push(b);
                }
                other => panic!("unexpected command {:?}", other),
            }
        }
        // 300 -> (127, rem 173) -> (127, rem 46) -> (46, rem 0), all with
        // the OLD mask 0, then the button report with the NEW mask 0x01.
        assert_eq!(dxs, vec![127, 127, 46, 0]);
        assert_eq!(buttons, vec![0, 0, 0, 0x01]);
        assert_eq!(wm.kvm_mouse_buttons, 0x01);
        assert_eq!(wm.kvm_delivered_buttons, 0x01);
        assert_eq!(wm.pending_button_len, 0);
        assert_eq!(wm.kvm_pending_mouse_dx, 0);
    }

    /// Fix #1 regression: under channel backpressure a pending mouse button
    /// report must NOT overtake the pre-click motion snapshot. The retry
    /// drains the snapshot first; if the channel refuses it, the button
    /// report stays armed for a later tick instead of being sent out of
    /// order — which the target would read as a drag with the button
    /// already held.
    #[test]
    fn test_retry_pending_mouse_button_skipped_while_motion_pending() {
        // A FULL bounded channel: the snapshot cannot drain, so the button
        // report must stay armed rather than overtake it.
        let cap = 4;
        let (tx, rx) = crossbeam_channel::bounded(cap);
        // Fill the channel to capacity so any mouse send is refused.
        for _ in 0..cap {
            let sent = tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::ReleaseKeys,
            });
            assert!(sent.is_ok(), "test setup: filling the channel should succeed");
        }
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);
        // The pre-click snapshot (300px needs several clamped steps) plus an
        // armed button report — the exact state that used to let the button
        // overtake the motion under backpressure.
        wm.pre_click_motion = (300, 0);
        wm.kvm_mouse_buttons = 0x01;
        wm.enqueue_pending_button_mask();

        wm.retry_pending_kvm_must_deliver();

        // The channel was full, so NOTHING may have been sent: no snapshot
        // motion (it could not fit) and, critically, no button report
        // overtaking it.
        let mut saw_send_mouse = false;
        while let Ok(msg) = rx.try_recv() {
            if matches!(msg.command, input_forwarder::Command::SendMouse { .. }) {
                saw_send_mouse = true;
            }
        }
        assert!(
            !saw_send_mouse,
            "button report must not overtake the pre-click motion snapshot"
        );
        // Both the snapshot and the button report stay armed for a later tick.
        assert_eq!(wm.pre_click_motion, (300, 0));
        assert_eq!(wm.pending_button_len, 1);
    }

    /// Fix #1 (S2 starvation) regression: a click made while the mouse keeps
    /// moving over a backpressured channel. The button report is latched
    /// pending with the pre-click motion snapshotted; motion arriving AFTER
    /// the click accumulates in the normal bucket and must NOT overtake the
    /// button report. As the channel drains, the received sequence must be:
    /// pre-click motion (OLD mask) -> button report (NEW mask) -> post-click
    /// motion (NEW mask). A second button change while pending collapses
    /// into the SAME pending report carrying the latest mask.
    #[test]
    fn test_pre_click_motion_delivered_before_button_then_post_click_motion() {
        // Capacity 8: full at click time (the button report is refused and
        // the pre-click motion is snapshotted). Once the filler drains, the
        // delivery tick carries the two clamped pre-click steps plus BOTH
        // queued button reports (len 4 == limit 4); the trailing post-click
        // flush is then deferred to the next retry tick, which the loop
        // below accommodates.
        let cap = 8;
        let (tx, rx) = crossbeam_channel::bounded(cap);
        // Fill the channel so the button report and any motion is refused.
        for _ in 0..cap {
            let sent = tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::ReleaseKeys,
            });
            assert!(sent.is_ok(), "test setup: filling the channel should succeed");
        }
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);
        // Pre-click motion: 200px pending (needs two clamped steps).
        wm.kvm_pending_mouse_dx = 200;
        // Click: the channel is full, so the button report is refused, the
        // pre-click motion is snapshotted, and the mask is queued.
        wm.forward_mouse_button(0x01, true);
        assert_eq!(wm.pending_button_len, 1);
        assert_eq!(wm.pre_click_motion, (200, 0));
        assert_eq!(
            wm.kvm_pending_mouse_dx, 0,
            "pre-click motion moved into the snapshot"
        );
        // Post-click motion keeps accumulating in the normal bucket.
        wm.kvm_pending_mouse_dx = 50;
        // A second button change while pending: the queue keeps BOTH masks
        // as separate reports — the press (0x01) is never collapsed into
        // the newer state (0x03).
        wm.forward_mouse_button(0x02, true);
        assert_eq!(wm.kvm_mouse_buttons, 0x03);
        assert_eq!(wm.pending_button_len, 2, "both button changes are queued");
        assert_eq!(wm.pre_click_motion, (200, 0), "the snapshot is preserved");

        // The link drains: the filler leaves the channel, then the retry
        // pipeline delivers on its ticks — pre-click snapshot (OLD mask),
        // the two queued button reports, then the post-click motion
        // (delivered mask), in that order.
        while rx.try_recv().is_ok() {}

        let mut got: Vec<(u8, i8, i8)> = Vec::new();
        for _ in 0..40 {
            wm.retry_pending_kvm_must_deliver();
            while let Ok(msg) = rx.try_recv() {
                if let input_forwarder::Command::SendMouse { buttons, dx, dy, .. } = msg.command {
                    got.push((buttons, dx, dy));
                }
            }
            if wm.pending_button_len == 0
                && wm.pre_click_motion == (0, 0)
                && wm.kvm_pending_mouse_dx == 0
                && wm.kvm_pending_mouse_dy == 0
            {
                break;
            }
        }
        // Final drain for whatever the last retry sent.
        while let Ok(msg) = rx.try_recv() {
            if let input_forwarder::Command::SendMouse { buttons, dx, dy, .. } = msg.command {
                got.push((buttons, dx, dy));
            }
        }

        // Sequence: 200px pre-click (127+73, OLD mask 0), the press report
        // 0x01, the newer report 0x03 (NOT collapsed into the first), then
        // the 50px post-click motion with the delivered mask.
        assert_eq!(
            got,
            vec![(0, 127, 0), (0, 73, 0), (0x01, 0, 0), (0x03, 0, 0), (0x03, 50, 0)],
            "sequence must be pre-click motion -> press -> newer press -> post-click motion"
        );
        assert_eq!(wm.pending_button_len, 0);
        assert_eq!(wm.kvm_delivered_buttons, 0x03);
    }

    /// Button-queue regression (a): a quick press→release made while the
    /// channel is Full must reach the target as TWO ordered reports — the
    /// press (buttons=1) first, then the release (buttons=0). The old
    /// single-pending-flag collapsed both into one buttons=0 report and the
    /// target never saw the click.
    #[test]
    fn test_pending_button_queue_preserves_press_then_release_order() {
        // Capacity 4: full at click time, so both button changes queue up.
        let cap = 4;
        let (tx, rx) = crossbeam_channel::bounded(cap);
        for _ in 0..cap {
            let sent = tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::ReleaseKeys,
            });
            assert!(sent.is_ok(), "test setup: filling the channel should succeed");
        }
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);

        // Press, then release — both refused by the full channel, both queued.
        wm.forward_mouse_button(0x01, true);
        wm.forward_mouse_button(0x01, false);
        assert_eq!(wm.pending_button_len, 2, "press and release are queued separately");
        assert_eq!(wm.kvm_mouse_buttons, 0x00);

        // The link drains; one retry tick delivers the queue in order.
        while rx.try_recv().is_ok() {}
        wm.retry_pending_kvm_must_deliver();

        let mut got: Vec<(u8, i8, i8, i8)> = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } = msg.command {
                got.push((buttons, dx, dy, wheel));
            }
        }
        assert_eq!(
            got,
            vec![(0x01, 0, 0, 0), (0x00, 0, 0, 0)],
            "the press must reach the target BEFORE the release"
        );
        assert_eq!(wm.pending_button_len, 0);
        assert_eq!(wm.kvm_delivered_buttons, 0x00);
    }

    /// Button-queue regression (b): press, drag motion, release — all made
    /// while the channel is Full. GUARANTEE: the queued button reports keep
    /// their exact order (press before release) and the pre-click snapshot
    /// precedes all of them; motion that arrives AFTER a queued report
    /// cannot interleave between the queued reports — it is flushed only
    /// after the queue drains, tagged with the final delivered mask. A drag
    /// under backpressure therefore degrades to press→release→motion, but
    /// no click edge is ever lost.
    #[test]
    fn test_pending_button_queue_preserves_button_order_with_motion() {
        let cap = 8;
        let (tx, rx) = crossbeam_channel::bounded(cap);
        for _ in 0..cap {
            let sent = tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::ReleaseKeys,
            });
            assert!(sent.is_ok(), "test setup: filling the channel should succeed");
        }
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);

        // Press (queued), drag motion accumulates, release (queued).
        wm.forward_mouse_button(0x01, true);
        wm.kvm_pending_mouse_dx = 50;
        wm.forward_mouse_button(0x01, false);
        assert_eq!(wm.pending_button_len, 2);

        // Tick 1 delivers the queued button reports; the post-queue motion
        // is held by the channel-headroom gate (the queue filled the
        // channel) and goes out on a later tick.
        while rx.try_recv().is_ok() {}
        wm.retry_pending_kvm_must_deliver();
        wm.retry_pending_kvm_must_deliver();

        let mut got: Vec<(u8, i8, i8, i8)> = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } = msg.command {
                got.push((buttons, dx, dy, wheel));
            }
        }
        assert_eq!(
            got,
            vec![(0x01, 0, 0, 0), (0x00, 0, 0, 0), (0x00, 50, 0, 0)],
            "queued reports keep their order; post-queue motion follows the queue"
        );
        assert_eq!(wm.kvm_pending_mouse_dx, 0, "the motion bucket is drained after delivery");
        assert_eq!(wm.pending_button_len, 0);
    }

    /// Button-queue regression (c): when the ring is full the NEWEST entry
    /// is overwritten, never the oldest — the first press survives so a
    /// release is never reported without its press.
    #[test]
    fn test_pending_button_queue_overflow_keeps_first_press() {
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }

        // Fill the ring with 8 distinct masks (no sender involved).
        for mask in [0x01u8, 0x03, 0x02, 0x06, 0x04, 0x0C, 0x08, 0x18] {
            wm.kvm_mouse_buttons = mask;
            wm.enqueue_pending_button_mask();
        }
        assert_eq!(wm.pending_button_len, super::PENDING_BUTTON_MASK_CAPACITY);

        // Overflow: the newest entries are replaced, the first press stays.
        wm.kvm_mouse_buttons = 0x10;
        wm.enqueue_pending_button_mask();
        wm.kvm_mouse_buttons = 0x11;
        wm.enqueue_pending_button_mask();
        assert_eq!(wm.pending_button_len, super::PENDING_BUTTON_MASK_CAPACITY, "overflow must not grow the ring");
        assert_eq!(
            wm.pending_button_masks[wm.pending_button_head],
            0x01,
            "the oldest (press) entry must survive an overflow"
        );
        assert_eq!(
            wm.pending_button_masks[(wm.pending_button_head + super::PENDING_BUTTON_MASK_CAPACITY - 1)
                % super::PENDING_BUTTON_MASK_CAPACITY],
            0x11,
            "the newest entry carries the latest mask"
        );

        // A consecutive duplicate is skipped, not appended.
        wm.kvm_mouse_buttons = 0x11;
        wm.enqueue_pending_button_mask();
        assert_eq!(wm.pending_button_len, super::PENDING_BUTTON_MASK_CAPACITY);
    }

    /// Button-queue regression (d): reset_kvm_mouse_state clears the queue
    /// and the snapshot, and nothing leaks to a later retry.
    #[test]
    fn test_reset_kvm_mouse_state_clears_pending_button_queue() {
        let (tx, rx) = crossbeam_channel::bounded(4);
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);

        wm.kvm_mouse_buttons = 0x07;
        wm.enqueue_pending_button_mask();
        wm.kvm_mouse_buttons = 0x03;
        wm.enqueue_pending_button_mask();
        wm.pre_click_motion = (45, -67);
        assert_eq!(wm.pending_button_len, 2);

        wm.reset_kvm_mouse_state();
        assert_eq!(wm.pending_button_len, 0, "the queue must be cleared");
        assert_eq!(wm.pre_click_motion, (0, 0));

        // A later retry must not leak any report.
        wm.retry_pending_kvm_must_deliver();
        let mut leaked = false;
        while let Ok(msg) = rx.try_recv() {
            if matches!(msg.command, input_forwarder::Command::SendMouse { .. }) {
                leaked = true;
            }
        }
        assert!(!leaked, "no button report may leak after a reset");
    }

    /// Scope A regression: when force_flush_kvm_mouse stops early on Full
    /// with leftover motion in the bucket, the button must NOT be sent
    /// directly (a freed worker slot would let it overtake the leftover
    /// pre-click motion). The leftover is snapshotted and the button
    /// enqueued; the retry delivers snapshot-then-button in order.
    #[test]
    fn test_forward_mouse_button_snapshots_leftover_when_force_flush_stops_early() {
        // Capacity 4: three fillers leave exactly one free slot, so the
        // forced motion flush fills the channel and stops with a remainder.
        let cap = 4;
        let (tx, rx) = crossbeam_channel::bounded(cap);
        for _ in 0..cap - 1 {
            let sent = tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::ReleaseKeys,
            });
            assert!(sent.is_ok(), "test setup: filling the channel should succeed");
        }
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);

        // Leftover motion of 300px: the forced flush sends the clamped 127
        // and stops Full with 173 left in the bucket.
        wm.kvm_pending_mouse_dx = 300;
        wm.forward_mouse_button(0x01, true);

        assert_eq!(wm.pending_button_len, 1, "the button is queued, not sent");
        assert_eq!(wm.pre_click_motion, (173, 0), "the leftover motion is snapshotted");
        assert_eq!(wm.kvm_pending_mouse_dx, 0, "the bucket is drained into the snapshot");
        assert_eq!(wm.kvm_delivered_buttons, 0x00, "the button was not sent directly");

        // The channel holds the 3 fillers plus the one flushed motion report.
        let mut first_reports: Vec<(u8, i8, i8, i8)> = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } = msg.command {
                first_reports.push((buttons, dx, dy, wheel));
            }
        }
        assert_eq!(first_reports, vec![(0x00, 127, 0, 0)], "only the clamped motion went out on the click path");

        // The retry tick delivers the snapshot BEFORE the queued button.
        wm.retry_pending_kvm_must_deliver();
        let mut got: Vec<(u8, i8, i8, i8)> = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } = msg.command {
                got.push((buttons, dx, dy, wheel));
            }
        }
        assert_eq!(
            got,
            vec![(0x00, 127, 0, 0), (0x00, 46, 0, 0), (0x01, 0, 0, 0)],
            "leftover motion (old mask) must precede the queued press"
        );
        assert_eq!(wm.pending_button_len, 0);
        assert_eq!(wm.kvm_delivered_buttons, 0x01);
    }

    /// Scope B regression: while a ReleaseAll is pending (e.g. after a feed
    /// switch onto a shared channel, until about_to_wait delivers it), no
    /// mouse report may go out — motion, wheel and button changes
    /// accumulate and are delivered in order AFTER the ReleaseAll.
    #[test]
    fn test_pending_release_all_holds_motion_wheel_and_buttons() {
        let (tx, rx) = crossbeam_channel::bounded(8);
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);
        wm.pending_release_all = true;

        // A button change is enqueued, not sent.
        wm.forward_mouse_button(0x01, true);
        assert_eq!(wm.pending_button_len, 1, "the button waits for the ReleaseAll");

        // Motion accumulates in the bucket, unsent.
        wm.kvm_pending_mouse_dx = 100;
        wm.flush_kvm_mouse(false);
        assert_eq!(wm.kvm_pending_mouse_dx, 100, "motion waits for the ReleaseAll");

        // The wheel accumulates, unsent.
        wm.send_kvm_wheel(5);
        assert_eq!(wm.pending_wheel, 5, "the wheel waits for the ReleaseAll");

        // Nothing went out yet.
        assert!(rx.try_recv().is_err(), "no report may precede the pending ReleaseAll");

        // One retry tick: ReleaseAll first, then the queued button, the
        // deferred wheel, and the held motion — in that order.
        wm.retry_pending_kvm_must_deliver();
        let mut got: Vec<String> = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            match msg.command {
                input_forwarder::Command::ReleaseAll => got.push("release_all".to_string()),
                input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } => {
                    got.push(format!("mouse({:#04x},{},{},{})", buttons, dx, dy, wheel));
                }
                _ => got.push("other".to_string()),
            }
        }
        assert_eq!(
            got,
            vec!["release_all", "mouse(0x01,0,0,0)", "mouse(0x01,0,0,5)", "mouse(0x01,100,0,0)"],
            "everything held behind the ReleaseAll goes out in order after it"
        );
        assert!(!wm.pending_release_all);
        assert_eq!(wm.pending_button_len, 0);
        assert_eq!(wm.pending_wheel, 0);
        assert_eq!(wm.kvm_pending_mouse_dx, 0);
    }

    /// R5 SF-1 regression: motion made BEFORE a click while a ReleaseAll is
    /// pending must reach the target before the press (old, all-up mask);
    /// otherwise the press lands at the old cursor position and the earlier
    /// motion follows with the button held — a spurious drag.
    #[test]
    fn test_pre_click_motion_precedes_press_queued_behind_release_all() {
        let (tx, rx) = crossbeam_channel::bounded(8);
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);
        wm.pending_release_all = true;

        // Motion first (held behind the ReleaseAll), then the click.
        wm.kvm_pending_mouse_dx = 100;
        wm.forward_mouse_button(0x01, true);
        assert!(rx.try_recv().is_err(), "nothing may precede the pending ReleaseAll");

        wm.retry_pending_kvm_must_deliver();
        let mut got: Vec<String> = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            match msg.command {
                input_forwarder::Command::ReleaseAll => got.push("release_all".to_string()),
                input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } => {
                    got.push(format!("mouse({:#04x},{},{},{})", buttons, dx, dy, wheel));
                }
                _ => got.push("other".to_string()),
            }
        }
        assert_eq!(
            got,
            vec!["release_all", "mouse(0x00,100,0,0)", "mouse(0x01,0,0,0)"],
            "pre-click motion (button up) must precede the press"
        );
        assert_eq!(wm.pending_button_len, 0);
        assert_eq!(wm.pre_click_motion, (0, 0));
        assert_eq!(wm.kvm_pending_mouse_dx, 0);
    }

    /// R5 (Neon SF-2): with the target marked unavailable, a click queues
    /// nothing and sends nothing, and a wheel is not parked.
    #[test]
    fn test_unavailable_target_queues_no_button_or_wheel() {
        let (tx, rx) = crossbeam_channel::bounded(8);
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);
        wm.kvm_target_unavailable = true;

        wm.forward_mouse_button(0x01, true);
        wm.send_kvm_wheel(3);

        assert!(rx.try_recv().is_err(), "nothing is sent to an unavailable target");
        assert_eq!(wm.pending_button_len, 0, "no button report is queued");
        assert_eq!(wm.pending_wheel, 0, "no wheel is parked");
        assert_eq!(wm.pre_click_motion, (0, 0));
    }

    /// Scope C regression: when the channel disconnects mid-tick, every
    /// pending mouse item (button queue, pre-click snapshot, deferred wheel)
    /// is cleared — the invariant "nothing is pending when the target is
    /// unavailable" holds. And send_kvm_wheel must not accumulate into
    /// pending_wheel once the target is known to be gone.
    #[test]
    fn test_disconnect_clears_all_pending_mouse_state() {
        let (tx, rx) = crossbeam_channel::bounded(4);
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);

        // Arm every pending mouse item, then kill the channel.
        wm.enqueue_pending_button_mask();
        wm.pre_click_motion = (10, 20);
        wm.pending_wheel = 5;
        drop(rx);

        wm.retry_pending_kvm_must_deliver();

        assert!(wm.kvm_target_unavailable, "the disconnect is noticed");
        assert_eq!(wm.pending_button_len, 0, "the button queue is cleared");
        assert_eq!(wm.pre_click_motion, (0, 0), "the snapshot is cleared");
        assert_eq!(wm.pending_wheel, 0, "the deferred wheel is cleared");

        // send_kvm_wheel must not accumulate into a queue that will never
        // be delivered once the target is gone.
        wm.send_kvm_wheel(7);
        assert_eq!(wm.pending_wheel, 0, "no wheel accumulates for a gone target");
    }

    /// Fix #1 regression (second gate): a pending mouse button report must not
    /// be retried ahead of a still-pending ReleaseAll. When the channel is
    /// full the ReleaseAll retry fails and stays armed; the button report is
    /// then held for a later tick rather than jumping the release.
    #[test]
    fn test_retry_pending_mouse_button_skipped_while_release_all_pending() {
        let cap = 4;
        let (tx, rx) = crossbeam_channel::bounded(cap);
        for _ in 0..cap {
            let sent = tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::ReleaseKeys,
            });
            assert!(sent.is_ok(), "test setup: filling the channel should succeed");
        }
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);
        // No pending motion; both a ReleaseAll and a button report are armed.
        // The full channel makes the ReleaseAll retry fail, so it stays
        // pending and must gate the button report.
        wm.kvm_pending_mouse_dx = 0;
        wm.kvm_pending_mouse_dy = 0;
        wm.pending_release_all = true;
        wm.kvm_mouse_buttons = 0x01;
        wm.enqueue_pending_button_mask();

        wm.retry_pending_kvm_must_deliver();

        let mut saw_send_mouse = false;
        while let Ok(msg) = rx.try_recv() {
            if matches!(msg.command, input_forwarder::Command::SendMouse { .. }) {
                saw_send_mouse = true;
            }
        }
        assert!(
            !saw_send_mouse,
            "button report must not overtake a still-pending ReleaseAll"
        );
        assert!(wm.pending_release_all, "ReleaseAll stays armed while the channel is full");
        assert_eq!(wm.pending_button_len, 1, "button report stays armed");
    }

    /// Fix #2 regression: the trailing motion flush in the retry belongs to
    /// the button-retry pipeline. While a ReleaseAll is still pending, and
    /// when no button retry is armed at all, the retry must not send
    /// coalesced motion — motion must never overtake the highest-priority
    /// release.
    #[test]
    fn test_retry_sends_no_motion_while_release_all_pending() {
        // Phase 1: a FULL channel keeps the ReleaseAll pending; nothing —
        // not even best-effort motion — may go out.
        let cap = 4;
        let (tx, rx) = crossbeam_channel::bounded(cap);
        for _ in 0..cap {
            let sent = tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::ReleaseKeys,
            });
            assert!(sent.is_ok(), "test setup: filling the channel should succeed");
        }
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);
        wm.pending_release_all = true;
        wm.kvm_pending_mouse_dx = 50;

        wm.retry_pending_kvm_must_deliver();

        // Only the filler may remain; no motion, and the ReleaseAll stays armed.
        let mut saw_other = false;
        while let Ok(msg) = rx.try_recv() {
            if !matches!(msg.command, input_forwarder::Command::ReleaseKeys) {
                saw_other = true;
            }
        }
        assert!(!saw_other, "no motion while the ReleaseAll is pending");
        assert!(
            wm.pending_release_all,
            "the ReleaseAll stays armed while the channel is full"
        );
        assert_eq!(wm.kvm_pending_mouse_dx, 50, "motion is untouched");

        // Phase 2: the filler is drained, so the ReleaseAll delivers this
        // tick FIRST, and only then does the leftover motion follow it.
        wm.retry_pending_kvm_must_deliver();

        let mut got = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            got.push(msg.command);
        }
        assert!(
            matches!(got.first(), Some(input_forwarder::Command::ReleaseAll)),
            "the ReleaseAll must go out before any motion, got {:?}",
            got
        );
        assert!(!wm.pending_release_all, "the ReleaseAll delivered");
        assert!(
            got.iter().skip(1).any(|c| matches!(c, input_forwarder::Command::SendMouse { .. })),
            "leftover motion follows the delivered ReleaseAll, got {:?}",
            got
        );
    }

    /// Regression (R4 B1): a single large move leaves a >127 remainder that
    /// only the per-tick flush drains. With no button retry armed and no
    /// further mouse events, successive ticks must still deliver all of it.
    #[test]
    fn test_large_move_remainder_drains_without_new_events() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);
        wm.kvm_pending_mouse_dx = 400;

        for _ in 0..8 {
            wm.retry_pending_kvm_must_deliver();
        }

        let mut total_dx: i32 = 0;
        while let Ok(msg) = rx.try_recv() {
            if let input_forwarder::Command::SendMouse { dx, .. } = msg.command {
                total_dx += dx as i32;
            }
        }
        assert_eq!(total_dx, 400, "the whole move reaches the target");
        assert_eq!(wm.kvm_pending_mouse_dx, 0, "nothing left pending");
    }

    /// Fix #3: while a button report is pending, a wheel event must NOT
    /// overtake it — the wheel defers into pending_wheel and goes out only
    /// after the button report is delivered, carrying the fresh delivered
    /// mask. The held coalesced motion stays gated until then too.
    #[test]
    fn test_wheel_during_pending_button_delivered_after_button() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            1,
        );
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.set_kvm_sender(tx);
        // The target holds L (0x01); the local mask is ahead (R also held,
        // report still pending).
        wm.kvm_delivered_buttons = 0x01;
        wm.kvm_mouse_buttons = 0x03;
        wm.enqueue_pending_button_mask();
        // Coalesced motion is pending; while the button report is pending
        // it must NOT be flushed ahead of the button.
        wm.kvm_pending_mouse_dx = 40;
        wm.kvm_pending_mouse_dy = 0;

        // Two wheel ticks during the pending button: deferred, nothing sent.
        wm.send_kvm_wheel(-2);
        wm.send_kvm_wheel(-2);
        assert_eq!(
            wm.pending_wheel,
            -4,
            "wheel clicks accumulate while the button report is pending"
        );
        let mut msgs = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            msgs.push(msg);
        }
        assert_eq!(
            msgs.len(),
            0,
            "the wheel must not overtake the pending button report, got {} message(s)",
            msgs.len()
        );
        // The held motion stays accumulated for after the button delivery.
        assert_eq!(wm.kvm_pending_mouse_dx, 40);

        // The retry delivers the pending button report (latest mask), then
        // the deferred wheel (fresh delivered mask), then the held motion.
        wm.retry_pending_kvm_must_deliver();

        let mut got = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let input_forwarder::Command::SendMouse { buttons, dx, dy, wheel } = msg.command {
                got.push((buttons, dx, dy, wheel));
            }
        }
        assert_eq!(
            got,
            vec![(0x03, 0, 0, 0), (0x03, 0, 0, -4), (0x03, 40, 0, 0)],
            "sequence must be button -> deferred wheel -> held motion"
        );
        assert_eq!(wm.pending_wheel, 0);
        assert_eq!(wm.pending_button_len, 0);
        assert_eq!(wm.kvm_delivered_buttons, 0x03);
    }

    #[test]
    fn test_mouse_coalescing_remainder_carry() {
        // Simulate accumulating a large delta over multiple events.
        // First event: accumulate 200px rightward.
        let mut pending_dx: i32 = 200;
        
        // First send attempt: clamp to 127, carry 73.
        let (dx1, remainder1) = clamp_to_i8_with_remainder(pending_dx);
        assert_eq!(dx1, 127);
        assert_eq!(remainder1, 73);
        
        // Carry the remainder back for the next send.
        pending_dx = remainder1;
        
        // Second send attempt: send the remaining 73.
        let (dx2, remainder2) = clamp_to_i8_with_remainder(pending_dx);
        assert_eq!(dx2, 73);
        assert_eq!(remainder2, 0);
        
        // Total sent: 127 + 73 = 200 ✓
        assert_eq!(dx1 as i32 + dx2 as i32, 200);
    }

    #[test]
    fn test_mouse_coalescing_multiple_clamped_sends() {
        // Simulate a very large delta requiring multiple sends.
        let mut pending_dx: i32 = 400;
        let mut total_sent: i32 = 0;
        
        // First send: 127, carry 273.
        let (dx1, rem1) = clamp_to_i8_with_remainder(pending_dx);
        pending_dx = rem1;
        total_sent += dx1 as i32;
        
        // Second send: 127, carry 146.
        let (dx2, rem2) = clamp_to_i8_with_remainder(pending_dx);
        pending_dx = rem2;
        total_sent += dx2 as i32;
        
        // Third send: 127, carry 19.
        let (dx3, rem3) = clamp_to_i8_with_remainder(pending_dx);
        pending_dx = rem3;
        total_sent += dx3 as i32;
        
        // Fourth send: 19, done.
        let (dx4, rem4) = clamp_to_i8_with_remainder(pending_dx);
        pending_dx = rem4;
        total_sent += dx4 as i32;
        
        // Verify all sent correctly
        assert_eq!(total_sent, 400);
        assert_eq!(pending_dx, 0);
        assert_eq!(dx1, 127);
        assert_eq!(dx2, 127);
        assert_eq!(dx3, 127);
        assert_eq!(dx4, 19);
    }

    #[test]
    fn test_mouse_coalescing_negative_delta() {
        // Simulate accumulating a large negative delta. CH9329 relative
        // deltas are symmetric, so each step clamps at -127, never -128.
        let mut pending_dx: i32 = -300;
        
        // First send: -127, carry -173.
        let (dx1, rem1) = clamp_to_i8_with_remainder(pending_dx);
        assert_eq!(dx1, -127);
        assert_eq!(rem1, -173);
        
        pending_dx = rem1;
        
        // Second send: -127, carry -46.
        let (dx2, rem2) = clamp_to_i8_with_remainder(pending_dx);
        assert_eq!(dx2, -127);
        assert_eq!(rem2, -46);
        
        pending_dx = rem2;
        
        // Third send: -46, done.
        let (dx3, rem3) = clamp_to_i8_with_remainder(pending_dx);
        assert_eq!(dx3, -46);
        assert_eq!(rem3, 0);
        
        // Verify total
        assert_eq!(dx1 as i32 + dx2 as i32 + dx3 as i32, -300);
    }

    #[test]
    fn test_next_mouse_report_zero_returns_none() {
        assert_eq!(next_mouse_report(0, 0), None);
    }

    #[test]
    fn test_next_mouse_report_small_values_pass_through() {
        assert_eq!(next_mouse_report(10, -20), Some((10, -20, 0, 0)));
    }

    #[test]
    fn test_next_mouse_report_positive_overflow_carries_remainder() {
        // 300 sends 127 now, carries 173 for the next flush.
        assert_eq!(next_mouse_report(300, 0), Some((127, 0, 173, 0)));
        // One past the boundary: sends 127, carries 1.
        assert_eq!(next_mouse_report(128, 0), Some((127, 0, 1, 0)));
    }

    #[test]
    fn test_next_mouse_report_negative_overflow_carries_remainder() {
        // -300 sends -127 now, carries -173 for the next flush (CH9329
        // relative deltas are symmetric: the floor is -127, not -128).
        assert_eq!(next_mouse_report(0, -300), Some((0, -127, 0, -173)));
        // One past the negative boundary: sends -127, carries -2.
        assert_eq!(next_mouse_report(0, -129), Some((0, -127, 0, -2)));
    }

    #[test]
    fn test_next_mouse_report_mixed_axes() {
        // Both axes overflow independently.
        assert_eq!(next_mouse_report(200, -200), Some((127, -127, 73, -73)));
    }

    #[test]
    fn test_flush_kvm_mouse_drains_large_pending_delta() {
        // Repeated flushes drain a large pending delta to zero in successive
        // clamped steps, without losing or doubling any part of it.
        let (tx, rx) = crossbeam_channel::bounded(64);
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            0.0,
            1,
        );
        wm.set_kvm_sender(tx);
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.kvm_pending_mouse_dx = 1000;
        wm.kvm_pending_mouse_dy = -1000;

        let mut sent_dx: i32 = 0;
        let mut sent_dy: i32 = 0;
        let mut steps = 0;
        while wm.kvm_pending_mouse_dx != 0 || wm.kvm_pending_mouse_dy != 0 {
            wm.flush_kvm_mouse(false);
            steps += 1;
            assert!(steps <= 100, "flush did not converge");
            // Drain the channel so the headroom gate stays open (the worker
            // consumes messages just as realistically).
            while let Ok(msg) = rx.try_recv() {
                if let input_forwarder::Command::SendMouse { dx, dy, .. } = msg.command {
                    sent_dx += dx as i32;
                    sent_dy += dy as i32;
                }
            }
        }
        // Pick up whatever the final flush left in the channel.
        while let Ok(msg) = rx.try_recv() {
            if let input_forwarder::Command::SendMouse { dx, dy, .. } = msg.command {
                sent_dx += dx as i32;
                sent_dy += dy as i32;
            }
        }

        assert_eq!(sent_dx, 1000);
        assert_eq!(sent_dy, -1000);
        // 1000 needs at least 8 clamped steps of 127; make sure the delta was
        // actually sent in steps rather than one report.
        assert!(steps >= 8, "expected multiple clamped steps, got {}", steps);
    }

    #[test]
    fn test_mouse_send_allowed_capacity_one_still_sends_when_empty() {
        // Capacity 1: half would be 0, which would block forever — the floor
        // of 1 lets an empty capacity-1 channel send.
        assert!(mouse_send_allowed(0, 1));
        assert!(!mouse_send_allowed(1, 1));
    }

    #[test]
    fn test_mouse_send_allowed_capacity_two() {
        // Capacity 2: limit is max(1, 1) = 1 — only an empty channel sends.
        assert!(mouse_send_allowed(0, 2));
        assert!(!mouse_send_allowed(1, 2));
    }

    #[test]
    fn test_mouse_send_allowed_capacity_32() {
        // Capacity 32: limit is 16 — send while less than half full.
        assert!(mouse_send_allowed(0, 32));
        assert!(mouse_send_allowed(15, 32));
        assert!(!mouse_send_allowed(16, 32));
        assert!(!mouse_send_allowed(32, 32));
    }

    #[test]
    fn test_reset_kvm_mouse_state_clears_everything() {
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            0.0,
            1,
        );
        wm.kvm_mouse_buttons = 0x07;
        wm.kvm_pending_mouse_dx = 123;
        wm.kvm_pending_mouse_dy = -456;
        wm.kvm_last_mouse_pos = Some((10, 20));
        wm.enqueue_pending_button_mask();
        wm.pre_click_motion = (45, -67);

        wm.reset_kvm_mouse_state();

        assert_eq!(wm.kvm_mouse_buttons, 0);
        assert_eq!(wm.kvm_pending_mouse_dx, 0);
        assert_eq!(wm.kvm_pending_mouse_dy, 0);
        assert_eq!(wm.kvm_last_mouse_pos, None);
        assert_eq!(wm.pending_button_len, 0);
        assert_eq!(wm.pre_click_motion, (0, 0));
    }

    #[test]
    fn test_flush_kvm_mouse_skipped_when_target_unavailable() {
        // Once the target is marked unavailable, flush must not try_send:
        // pending deltas are left untouched for a later reset.
        let (tx, rx) = crossbeam_channel::bounded(4);
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            0.0,
            1,
        );
        wm.set_kvm_sender(tx);
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.kvm_target_unavailable = true;
        wm.kvm_pending_mouse_dx = 50;

        wm.flush_kvm_mouse(false);
        wm.flush_kvm_mouse(true); // force must not bypass the unavailable guard

        assert_eq!(wm.kvm_pending_mouse_dx, 50);
        assert!(rx.is_empty());
    }

    #[test]
    fn test_apply_key_press_supersede_not_accepted_keeps_pending() {
        // The press never reached the chip (Full/Disconnected/skipped key):
        // the latched keyboard state is unchanged, so pending releases stay
        // valid and nothing becomes a mouse resend.
        assert_eq!(apply_key_press_supersede(false, true, true), (true, true, false));
        assert_eq!(apply_key_press_supersede(false, true, false), (true, false, false));
        assert_eq!(apply_key_press_supersede(false, false, true), (false, true, false));
        assert_eq!(apply_key_press_supersede(false, false, false), (false, false, false));
    }

    #[test]
    fn test_apply_key_press_supersede_accepted_drops_stale_release() {
        // An accepted press REPLACED the chip's keyboard state: a pending
        // ReleaseKeys is stale (retrying it would release the key the user
        // is now holding) and must be dropped, with no mouse resend.
        assert_eq!(apply_key_press_supersede(true, false, true), (false, false, false));
        assert_eq!(apply_key_press_supersede(true, false, false), (false, false, false));
    }

    #[test]
    fn test_apply_key_press_supersede_accepted_release_all_becomes_mouse_resend() {
        // An accepted press supersedes the pending ReleaseAll's keyboard
        // half, but its mouse-button release survives as a button-mask
        // resend so the target's mouse buttons are not left stuck down.
        assert_eq!(apply_key_press_supersede(true, true, false), (false, false, true));
        assert_eq!(apply_key_press_supersede(true, true, true), (false, false, true));
    }

    #[test]
    fn test_flush_pending_key_releases_sends_and_clears() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            0.0,
            1,
        );
        wm.set_kvm_sender(tx);
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.pending_release_all = true;
        wm.pending_key_release = true;

        wm.flush_pending_key_releases();

        assert!(!wm.pending_release_all);
        assert!(!wm.pending_key_release);
        // ReleaseAll goes out first, then ReleaseKeys (same priority as the
        // about_to_wait retry path) — the target sees the old key state
        // released before the new press lands.
        let mut commands = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            commands.push(msg.command);
        }
        assert_eq!(commands.len(), 2);
        assert!(matches!(commands[0], input_forwarder::Command::ReleaseAll));
        assert!(matches!(commands[1], input_forwarder::Command::ReleaseKeys));
    }

    #[test]
    fn test_flush_pending_key_releases_full_leaves_flags_for_retry() {
        // Bounded channel filled: the flush must never block — on Full the
        // flag stays set and about_to_wait keeps retrying.
        let (tx, _rx) = crossbeam_channel::bounded(1);
        let filler = input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::ReleaseAll,
        };
        assert!(tx.try_send(filler).is_ok());

        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            0.0,
            1,
        );
        wm.set_kvm_sender(tx);
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.pending_release_all = true;

        wm.flush_pending_key_releases();

        assert!(wm.pending_release_all);
    }

    #[test]
    fn test_flush_pending_key_releases_disconnected_latches_unavailable() {
        let (tx, rx) = crossbeam_channel::unbounded();
        drop(rx);

        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            0.0,
            1,
        );
        wm.set_kvm_sender(tx);
        #[allow(deprecated)]
        {
            wm.kvm_active = true;
        }
        wm.pending_release_all = true;
        wm.pending_key_release = true;

        wm.flush_pending_key_releases();

        assert!(wm.kvm_target_unavailable);
        assert!(!wm.pending_release_all);
        assert!(!wm.pending_key_release);
    }

    // Call-site routing: what WindowManager asks of its InputSink.

    use crate::input_sink::fake::{Call, RecordingSink};
    use crate::input_sink::KeyText;
    use crate::kvm_gesture::{LetGo, QuitKey};
    use crate::overlay::{FeedbackColor, HoldAction};
    use crate::settings_panel::{ConfirmChoice, Section};
    use pouncelot_config::KvmGesture;
    use remote_input::InputRegistry;
    use winit::event::MouseButton;
    use winit::keyboard::KeyCode;

    fn wm_with_fake_sink() -> (WindowManager, RecordingSink) {
        let fake = RecordingSink::default();
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            1.0,
            2,
        );
        wm.kvm_sender = Some(Box::new(fake.clone()));
        wm.kvm_active = true;
        (wm, fake)
    }

    fn report(buttons: u8, dx: i8, dy: i8, wheel: i8) -> Call {
        Call::MouseReport { buttons, dx, dy, wheel }
    }

    #[test]
    fn sink_receives_key_down_and_up() {
        let (mut wm, fake) = wm_with_fake_sink();
        wm.forward_kvm_key_press(KeyCode::KeyA, KeyText::NoCharacter);
        wm.forward_kvm_key_release(KeyCode::KeyA);
        assert_eq!(
            fake.take(),
            vec![Call::KeyDown(KeyCode::KeyA, 0), Call::KeyUp(KeyCode::KeyA, 0)]
        );
    }

    #[test]
    fn sink_full_on_key_up_is_retried_as_release_keys() {
        let (mut wm, fake) = wm_with_fake_sink();
        fake.fail_next(SinkError::Full);
        wm.forward_kvm_key_release(KeyCode::KeyA);
        assert!(wm.pending_key_release);
        wm.retry_pending_kvm_must_deliver();
        assert!(!wm.pending_key_release);
        assert_eq!(fake.take(), vec![Call::KeyUp(KeyCode::KeyA, 0), Call::ReleaseKeys]);
    }

    #[test]
    fn sink_disconnect_on_key_up_latches_unavailable() {
        let (mut wm, fake) = wm_with_fake_sink();
        fake.fail_next(SinkError::Disconnected);
        wm.forward_kvm_key_release(KeyCode::KeyA);
        assert!(wm.kvm_target_unavailable);
        assert!(!wm.pending_key_release);
    }

    #[test]
    fn sink_pending_releases_precede_key_down() {
        let (mut wm, fake) = wm_with_fake_sink();
        wm.pending_release_all = true;
        wm.pending_key_release = true;
        wm.forward_kvm_key_press(KeyCode::KeyB, KeyText::NoCharacter);
        assert_eq!(
            fake.take(),
            vec![Call::ReleaseAll, Call::ReleaseKeys, Call::KeyDown(KeyCode::KeyB, 0)]
        );
    }

    #[test]
    fn sink_accepted_key_down_supersedes_pending_release_all() {
        let (mut wm, fake) = wm_with_fake_sink();
        wm.pending_release_all = true;
        fake.fail_next(SinkError::Full);
        wm.forward_kvm_key_press(KeyCode::KeyB, KeyText::NoCharacter);
        assert_eq!(fake.take(), vec![Call::ReleaseAll, Call::KeyDown(KeyCode::KeyB, 0)]);
        assert!(!wm.pending_release_all);
        assert_eq!(wm.pending_button_len, 1, "the mouse-button release survives as a resend");
    }

    #[test]
    fn sink_refused_key_down_keeps_pending_release_all() {
        let (mut wm, fake) = wm_with_fake_sink();
        wm.pending_release_all = true;
        fake.fail_next(SinkError::Full); // the flush
        fake.fail_next(SinkError::Full); // the press
        wm.forward_kvm_key_press(KeyCode::KeyB, KeyText::NoCharacter);
        assert!(wm.pending_release_all);
        assert_eq!(wm.pending_button_len, 0);
    }

    #[test]
    fn sink_disconnect_on_key_press_latches_unavailable() {
        // E09-REQ-13 (story 9.3): a press refused with `Disconnected`
        // means the channel is dead — the target latches unavailable.
        // A `Full` refusal does not latch: the channel exists, it is
        // just busy.
        let (mut wm, fake) = wm_with_fake_sink();
        fake.fail_next(SinkError::Disconnected);
        wm.forward_kvm_key_press(KeyCode::KeyA, KeyText::NoCharacter);
        assert!(wm.kvm_target_unavailable);

        let (mut wm, fake) = wm_with_fake_sink();
        fake.fail_next(SinkError::Full);
        wm.forward_kvm_key_press(KeyCode::KeyA, KeyText::NoCharacter);
        assert!(!wm.kvm_target_unavailable);
    }

    #[test]
    fn accepted_press_from_a_state_preserving_sink_keeps_pending_releases() {
        // P5: the CH9329 rule — an accepted press supersedes a pending
        // release — must not fire for a sink whose presses do not replace
        // state (VNC): the pending release is still owed to the target,
        // so Ctrl stays held there until it is actually released.
        let (mut wm, fake) = wm_with_fake_sink();
        fake.set_press_replaces_state(false);
        wm.pending_release_all = true;
        fake.fail_next(SinkError::Full); // the pre-press flush of the release
        wm.forward_kvm_key_press(KeyCode::KeyB, KeyText::NoCharacter);
        assert!(
            wm.pending_release_all,
            "the pending release survives an accepted VNC press"
        );
        assert_eq!(wm.pending_button_len, 0);
        assert_eq!(
            fake.take(),
            vec![Call::ReleaseAll, Call::KeyDown(KeyCode::KeyB, 0)]
        );
    }

    #[test]
    fn toggle_to_active_keeps_pending_releases_for_a_remote_sink() {
        // Story 9.3 review C7: toggle_to_active used to clear the pending
        // release flags unconditionally. For a VNC sink — whose presses do
        // not replace state — a release that was refused is still owed, so
        // the flags must survive re-activation; clearing them would leave the
        // key held on the remote.
        let (mut wm, fake) = wm_with_fake_sink();
        fake.set_press_replaces_state(false);
        wm.pending_release_all = true;
        wm.pending_key_release = true;
        wm.toggle_to_active();
        assert!(
            wm.pending_release_all,
            "the pending ReleaseAll survives re-activation for a VNC sink"
        );
        assert!(
            wm.pending_key_release,
            "the pending ReleaseKeys survives re-activation for a VNC sink"
        );
    }

    #[test]
    fn toggle_to_active_clears_pending_releases_for_a_ch9329_sink() {
        // The CH9329 rule is unchanged: a press replaces state, so pending
        // releases from the previous Active session are stale and cleared.
        let (mut wm, fake) = wm_with_fake_sink();
        fake.set_press_replaces_state(true);
        wm.pending_release_all = true;
        wm.pending_key_release = true;
        wm.toggle_to_active();
        assert!(!wm.pending_release_all);
        assert!(!wm.pending_key_release);
    }

    #[test]
    fn streaming_clears_the_latch_only_for_an_active_vnc_target() {
        // E09-REQ-13 / P7: a VNC feed reporting Streaming clears the input
        // latch and the per-connection mouse state; a GameStream feed does
        // not (its reconnect path has its own state machine).
        let vnc_device = pouncelot_config::ConfigDevice {
            name: "V".to_string(),
            id: None,
            enabled: true,
            by_id: String::new(),
            video_node: None,
            yuv_color_range: device_manager::YuvColorRange::default(),
            yuv_color_matrix: Default::default(),
            brightness_offset: None,
            contrast: None,
            preferred_format: None,
            target_resolution: None,
            target_fps: None,
            audio_enabled: None,
            audio_input_device: None,
            controls: None,
            kvm: Some(pouncelot_config::KvmConfig {
                enabled: true,
                ..Default::default()
            }),
            gamestream: None,
            vnc: Some(pouncelot_config::VncConfig {
                host: "h".to_string(),
                port: 5900,
                ..Default::default()
            }),
            spice: None,
            rdp: None,
            unknown: Default::default(),
        };
        let mut gs_device = vnc_device.clone();
        gs_device.vnc = None;
        gs_device.gamestream = Some(pouncelot_config::GameStreamConfig::default());

        // VNC: Streaming clears the latch and the mouse state — but only
        // when the active VNC sink is online (story 9.3 review C8).
        let key = vnc_device
            .input_slot_key()
            .expect("the VNC device has a source key");
        let registry = Arc::new(InputRegistry::new());
        let mut manager = KvmManager::new(&[vnc_device], Arc::clone(&registry));
        manager.switch_target(0).expect("the only target is valid");
        // Bring the VNC slot online so the C8 gate sees a live channel.
        let slot = registry.slot_for(&key);
        let gen = slot.begin_connection();
        slot.go_online(gen).expect("the slot goes online");
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            0.0,
            1,
        );
        wm.set_kvm_manager(manager);
        wm.kvm_target_unavailable = true;
        wm.pending_release_all = true;
        wm.pending_key_release = true;
        wm.kvm_last_mouse_pos = Some((10, 20));
        wm.set_network_status(Some(super::NetworkFeedStatus::Streaming));
        assert!(!wm.kvm_target_unavailable);
        assert!(!wm.pending_release_all);
        assert!(!wm.pending_key_release);
        assert_eq!(wm.kvm_last_mouse_pos, None);

        // GameStream: Streaming leaves the latch alone.
        let mut manager = KvmManager::new(&[gs_device], Arc::new(InputRegistry::new()));
        manager.switch_target(0).expect("the only target is valid");
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            0.0,
            1,
        );
        wm.set_kvm_manager(manager);
        wm.kvm_target_unavailable = true;
        wm.set_network_status(Some(super::NetworkFeedStatus::Streaming));
        assert!(
            wm.kvm_target_unavailable,
            "the GameStream reconnect path owns its own state"
        );
    }

    #[test]
    fn streaming_keeps_the_latch_when_the_active_remote_sink_is_offline() {
        // Story 9.3 review C8: a SetNetworkStatus carries no source, so a
        // Streaming queued while VNC feed A was active can land after the
        // user switched to feed B — while B is still connecting. The active
        // VNC sink has no live input channel yet (queue_load answers None),
        // so that Streaming is stale and B's owed releases must survive.
        let vnc_device = pouncelot_config::ConfigDevice {
            name: "V".to_string(),
            id: None,
            enabled: true,
            by_id: String::new(),
            video_node: None,
            yuv_color_range: device_manager::YuvColorRange::default(),
            yuv_color_matrix: Default::default(),
            brightness_offset: None,
            contrast: None,
            preferred_format: None,
            target_resolution: None,
            target_fps: None,
            audio_enabled: None,
            audio_input_device: None,
            controls: None,
            kvm: Some(pouncelot_config::KvmConfig {
                enabled: true,
                ..Default::default()
            }),
            gamestream: None,
            vnc: Some(pouncelot_config::VncConfig {
                host: "h".to_string(),
                port: 5900,
                ..Default::default()
            }),
            spice: None,
            rdp: None,
            unknown: Default::default(),
        };

        let mut manager = KvmManager::new(&[vnc_device], Arc::new(InputRegistry::new()));
        manager.switch_target(0).expect("the only target is valid");
        // The slot stays offline — no begin_connection/go_online — so the
        // VNC source is still connecting and its sink has no live channel.
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            0.0,
            1,
        );
        wm.set_kvm_manager(manager);
        wm.kvm_target_unavailable = true;
        wm.pending_release_all = true;
        wm.pending_key_release = true;
        wm.kvm_last_mouse_pos = Some((10, 20));
        wm.set_network_status(Some(super::NetworkFeedStatus::Streaming));
        assert!(
            wm.kvm_target_unavailable,
            "a stale Streaming must not clear the latch while the VNC sink is offline"
        );
        assert!(wm.pending_release_all, "the owed ReleaseAll survives");
        assert!(wm.pending_key_release, "the owed key release survives");
        assert_eq!(
            wm.kvm_last_mouse_pos,
            Some((10, 20)),
            "the per-connection mouse state survives"
        );
    }

    #[test]
    fn wheel_steps_accumulates_whole_lines() {
        // Each row is one scenario: a sequence of `units` calls and the
        // wheel units each must return; the fraction carries between the
        // calls of a row. (Five 0.2 calls would be a float-rounding trap
        // — they sum to 0.9999999999999999 — so the accumulation case
        // uses 0.25 four times.)
        let scenarios: &[&[(f64, i8)]] = &[
            // One touchpad step (15 px) is one wheel line = 4 units.
            &[(1.0, 4)],
            // Fractions wait until four of them make a line.
            &[(0.25, 0), (0.25, 0), (0.25, 0), (0.25, 4)],
            // A direction reversal drops the leftover fraction.
            &[(0.75, 0), (-0.5, 0), (-0.5, -4)],
            // More than ten lines in one event: the excess is dropped.
            &[(100.0, 40), (0.0, 0)],
            // Non-finite input is ignored.
            &[(f64::NAN, 0)],
        ];
        for scenario in scenarios {
            let mut steps = WheelSteps::default();
            for &(lines, expected) in *scenario {
                assert_eq!(steps.units(lines), expected, "units({})", lines);
            }
        }
    }

    #[test]
    fn kvm_wheel_value_scales_driver_targets_in_whole_lines() {
        // VNC and SPICE targets turn every 4 wheel units into a guest
        // notch, so a touchpad's 15 px step (one line) must not become
        // 60 units — and the fraction must accumulate, not vanish.
        let vnc_device = pouncelot_config::ConfigDevice {
            name: "V".to_string(),
            id: None,
            enabled: true,
            by_id: String::new(),
            video_node: None,
            yuv_color_range: device_manager::YuvColorRange::default(),
            yuv_color_matrix: Default::default(),
            brightness_offset: None,
            contrast: None,
            preferred_format: None,
            target_resolution: None,
            target_fps: None,
            audio_enabled: None,
            audio_input_device: None,
            controls: None,
            kvm: Some(pouncelot_config::KvmConfig {
                enabled: true,
                ..Default::default()
            }),
            gamestream: None,
            vnc: Some(pouncelot_config::VncConfig {
                host: "h".to_string(),
                port: 5900,
                ..Default::default()
            }),
            spice: None,
            rdp: None,
            unknown: Default::default(),
        };
        let mut spice_device = vnc_device.clone();
        spice_device.vnc = None;
        spice_device.spice = Some(pouncelot_config::SpiceConfig {
            host: "h".to_string(),
            ..Default::default()
        });

        let mut manager =
            KvmManager::new(&[vnc_device, spice_device], Arc::new(InputRegistry::new()));
        manager.switch_target(0).expect("the VNC target is valid");
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            0.0,
            1,
        );
        wm.set_kvm_manager(manager);

        // One touchpad step (15 px at scale 1) is one line = 4 units.
        let step = winit::event::MouseScrollDelta::PixelDelta(
            winit::dpi::PhysicalPosition::new(0.0, 15.0),
        );
        assert_eq!(wm.kvm_wheel_value(&step, 1.0), 4);
        // A 3 px nudge is a fraction: it waits for the next event.
        let nudge = winit::event::MouseScrollDelta::PixelDelta(
            winit::dpi::PhysicalPosition::new(0.0, 3.0),
        );
        assert_eq!(wm.kvm_wheel_value(&nudge, 1.0), 0);
        // 12 px complete the line (3 + 12 = 15 px).
        let rest = winit::event::MouseScrollDelta::PixelDelta(
            winit::dpi::PhysicalPosition::new(0.0, 12.0),
        );
        assert_eq!(wm.kvm_wheel_value(&rest, 1.0), 4);
        // A line delta of 1 is one line = 4 units.
        let line = winit::event::MouseScrollDelta::LineDelta(0.0, 1.0);
        assert_eq!(wm.kvm_wheel_value(&line, 1.0), 4);

        // The SPICE target on feed 1 accumulates the same way.
        wm.kvm_manager
            .as_mut()
            .expect("the manager is set")
            .switch_target(1)
            .expect("the SPICE target is valid");
        assert_eq!(wm.kvm_wheel_value(&step, 1.0), 4);

        // A leftover fraction dies with the connection.
        assert_eq!(wm.kvm_wheel_value(&nudge, 1.0), 0);
        wm.reset_kvm_mouse_state();
        let rest = winit::event::MouseScrollDelta::PixelDelta(
            winit::dpi::PhysicalPosition::new(0.0, 14.0),
        );
        assert_eq!(wm.kvm_wheel_value(&rest, 1.0), 0);
    }

    #[test]
    fn kvm_wheel_value_keeps_the_capture_card_formulas() {
        // A capture card target (no VNC/SPICE driver) must keep the legacy
        // per-event scaling byte for byte.
        let card = pouncelot_config::ConfigDevice {
            name: "C".to_string(),
            id: None,
            enabled: true,
            by_id: String::new(),
            video_node: None,
            yuv_color_range: device_manager::YuvColorRange::default(),
            yuv_color_matrix: Default::default(),
            brightness_offset: None,
            contrast: None,
            preferred_format: None,
            target_resolution: None,
            target_fps: None,
            audio_enabled: None,
            audio_input_device: None,
            controls: None,
            kvm: None,
            gamestream: None,
            vnc: None,
            spice: None,
            rdp: None,
            unknown: Default::default(),
        };
        let mut manager = KvmManager::new(&[card], Arc::new(InputRegistry::new()));
        manager.switch_target(0).expect("the only target is valid");
        let mut wm = WindowManager::new(
            WindowConfig::default(),
            AppConfig::default(),
            device_manager::YuvColorRange::default(),
            0.0,
            0.0,
            1,
        );
        wm.set_kvm_manager(manager);

        // PixelDelta 15 → 15 * 4 = 60, LineDelta 1 → 1 * 4 = 4.
        let step = winit::event::MouseScrollDelta::PixelDelta(
            winit::dpi::PhysicalPosition::new(0.0, 15.0),
        );
        assert_eq!(wm.kvm_wheel_value(&step, 1.0), 60);
        let line = winit::event::MouseScrollDelta::LineDelta(0.0, 1.0);
        assert_eq!(wm.kvm_wheel_value(&line, 1.0), 4);
    }

    #[test]
    fn sink_receives_mouse_move_in_clamped_steps() {
        let (mut wm, fake) = wm_with_fake_sink();
        wm.kvm_delivered_buttons = 0x02;
        wm.kvm_mouse_buttons = 0x02;
        wm.kvm_pending_mouse_dx = 200;
        wm.kvm_pending_mouse_dy = -30;
        wm.flush_kvm_mouse(false);
        wm.flush_kvm_mouse(false);
        assert_eq!(fake.take(), vec![report(0x02, 127, -30, 0), report(0x02, 73, 0, 0)]);
    }

    #[test]
    fn sink_receives_click_after_pending_motion() {
        let (mut wm, fake) = wm_with_fake_sink();
        wm.kvm_pending_mouse_dx = 10;
        wm.forward_mouse_button(0x01, true);
        wm.forward_mouse_button(0x01, false);
        assert_eq!(
            fake.take(),
            vec![report(0, 10, 0, 0), report(0x01, 0, 0, 0), report(0, 0, 0, 0)]
        );
    }

    #[test]
    fn sink_full_on_click_replays_press_then_release() {
        let (mut wm, fake) = wm_with_fake_sink();
        fake.fail_next(SinkError::Full);
        wm.forward_mouse_button(0x01, true);
        wm.forward_mouse_button(0x01, false);
        assert_eq!(fake.take(), vec![report(0x01, 0, 0, 0)]);
        assert_eq!(wm.pending_button_len, 2);
        wm.retry_pending_kvm_must_deliver();
        assert_eq!(fake.take(), vec![report(0x01, 0, 0, 0), report(0, 0, 0, 0)]);
        assert_eq!(wm.pending_button_len, 0);
    }

    #[test]
    fn sink_receives_scroll_with_delivered_mask() {
        let (mut wm, fake) = wm_with_fake_sink();
        wm.kvm_delivered_buttons = 0x04;
        wm.kvm_mouse_buttons = 0x04;
        wm.send_kvm_wheel(-4);
        assert_eq!(fake.take(), vec![report(0x04, 0, 0, -4)]);
    }

    #[test]
    fn sink_receives_release_all_on_toggle_to_passive() {
        let (mut wm, fake) = wm_with_fake_sink();
        wm.kvm_state = KvmState::Active;
        wm.set_kvm_state(KvmState::Passive);
        assert_eq!(fake.take(), vec![Call::SetForwarding(false), Call::ReleaseAll]);
        wm.set_kvm_state(KvmState::Active);
        assert_eq!(fake.take(), vec![Call::SetForwarding(true)]);
    }

    #[test]
    fn sink_full_on_toggle_to_passive_is_retried_in_order() {
        let (mut wm, fake) = wm_with_fake_sink();
        wm.kvm_state = KvmState::Active;
        fake.fail_next(SinkError::Full);
        fake.fail_next(SinkError::Full);
        wm.set_kvm_state(KvmState::Passive);
        fake.take();
        assert_eq!(wm.pending_toggle_forward, Some(false));
        assert!(wm.pending_release_all);
        wm.retry_pending_kvm_must_deliver();
        assert_eq!(fake.take(), vec![Call::SetForwarding(false), Call::ReleaseAll]);
        assert_eq!(wm.pending_toggle_forward, None);
        assert!(!wm.pending_release_all);
    }

    #[test]
    fn sink_of_old_target_gets_release_all_retry_after_feed_switch() {
        let (old, new) = (RecordingSink::default(), RecordingSink::default());
        let (mut wm, legacy) = wm_with_fake_sink();
        let mut manager =
            KvmManager::with_sinks(vec![Box::new(old.clone()), Box::new(new.clone())]);
        manager.set_active_kvm_state(KvmState::Active);
        wm.set_kvm_manager(manager);

        old.fail_next(SinkError::Full);
        wm.switch_feed(2);
        assert_eq!(old.take(), vec![Call::ReleaseAll]);
        assert_eq!(wm.pending_old_target_releases.len(), 1);

        wm.retry_pending_kvm_must_deliver();
        assert_eq!(old.take(), vec![Call::ReleaseAll]);
        assert!(wm.pending_old_target_releases.is_empty());
        assert_eq!(new.take(), vec![], "nothing is sent to the new target");
        assert_eq!(legacy.take(), vec![], "the manager's target wins over the legacy sink");
    }

    // Ticket 10 review: when the capture thread rejects a switch (Busy / open
    // failure) it reports the feed it is actually still on via
    // SwitchRejected. The window must restore its feed-dependent state
    // through the same code path a normal switch uses — and must NOT command
    // the capture thread again (the desync made F2 show the wrong row and the
    // claims worker mark our own streaming card as claimed elsewhere).
    #[test]
    fn rejected_switch_restores_the_window_to_the_running_feed() {
        let (old, new) = (RecordingSink::default(), RecordingSink::default());
        let (mut wm, legacy) = wm_with_fake_sink();
        let mut manager =
            KvmManager::with_sinks(vec![Box::new(old.clone()), Box::new(new.clone())]);
        manager.set_active_kvm_state(KvmState::Active);
        wm.set_kvm_manager(manager);
        wm.set_app_config(two_source_config());
        wm.set_device_names(vec!["A".into(), "B".into()]);
        let (tx, rx) = crossbeam::channel::unbounded();
        wm.set_feed_switch_tx(tx);

        // The user switches to feed 2 (device index 1): the window moves
        // there, KVM follows, and the capture thread is commanded.
        wm.switch_feed(2);
        assert_eq!(wm.active_feed(), 1);
        assert_eq!(wm.device_name, "B");
        assert_eq!(wm.kvm_manager.as_ref().unwrap().active_feed(), Some(1));
        match rx.try_recv() {
            Ok(crate::live_apply::CaptureCommand::Switch { feed: 1, .. }) => {}
            other => panic!("expected Switch {{ feed: 1, .. }}, got {other:?}"),
        }

        // The capture thread rejects (the claimed feed is busy) and reports
        // the feed it is still on: the window restores that feed — and sends
        // no further command to the capture thread.
        wm.on_switch_rejected(0, wm.switch_seq, wm.capture_epoch);
        assert_eq!(wm.active_feed(), 0, "restored to the running feed");
        assert_eq!(wm.device_name, "A");
        assert_eq!(
            wm.kvm_manager.as_ref().unwrap().active_feed(),
            Some(0),
            "the KVM target is restored"
        );
        match rx.try_recv() {
            Err(_) => {}
            other => panic!("a rejected switch must not send another command, got {other:?}"),
        }

        // No-ops: the feed the window is already on, and unknown indices.
        wm.on_switch_rejected(0, wm.switch_seq, wm.capture_epoch);
        assert_eq!(wm.active_feed(), 0);
        wm.on_switch_rejected(9, wm.switch_seq, wm.capture_epoch);
        assert_eq!(wm.active_feed(), 0, "unknown indices are ignored");
        assert!(matches!(rx.try_recv(), Err(_)));
        assert_eq!(legacy.take(), vec![], "no stray input reaches the legacy sink");
    }

    // Review fix: a late SwitchRejected must not revert a LATER successful
    // switch. The window moves A → B → C; the rejection of B arrives after
    // C succeeded and carries B's seq: stale, ignored, the window stays on
    // C. A rejection stamped with the latest seq is still honoured.
    #[test]
    fn stale_switch_rejected_after_a_newer_switch_is_ignored() {
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        let mut cfg = two_source_config();
        cfg.devices
            .push(pouncelot_config::ConfigDevice::with_defaults("C", "/dev/v4l/by-id/c"));
        // Seed the two-source baseline, then apply the three-source list:
        // `device_count` only follows `apply_sources`.
        wm.set_app_config(two_source_config());
        wm.apply_saved_config(&cfg);
        assert_eq!(wm.device_count, 3);
        wm.set_device_names(vec!["A".into(), "B".into(), "C".into()]);
        let (tx, _rx) = crossbeam::channel::unbounded();
        wm.set_feed_switch_tx(tx);

        wm.switch_feed(2); // B
        let rejected_seq = wm.switch_seq;
        wm.switch_feed(3); // C — the window moves on; B's switch is stale now
        assert_eq!(wm.active_feed(), 2);

        // B's rejection arrives late: stale seq, ignored.
        assert!(
            !wm.on_switch_rejected(1, rejected_seq, wm.capture_epoch),
            "a rejection of a superseded switch must be ignored"
        );
        assert_eq!(wm.active_feed(), 2, "a stale rejection must not move the window back");

        // A rejection stamped with the latest seq is honoured: restore B.
        assert!(wm.on_switch_rejected(1, wm.switch_seq, wm.capture_epoch));
        assert_eq!(wm.active_feed(), 1);
    }

    // Review fix: a SwitchRejected stamped with a source-list epoch older
    // than the window's current one is stale (an ApplySources superseded
    // the switch): ignored even when the seq matches.
    #[test]
    fn switch_rejected_with_a_pre_apply_epoch_is_ignored() {
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(two_source_config());
        wm.set_device_names(vec!["A".into(), "B".into()]);
        let (tx, _rx) = crossbeam::channel::unbounded();
        wm.set_feed_switch_tx(tx);

        wm.switch_feed(2); // B (index 1); the capture thread would report epoch 0
        let epoch_before_apply = wm.capture_epoch;
        // A save that reorders the sources moves the window to a new epoch.
        wm.apply_saved_config(&saved_with(|c| c.devices.reverse()));
        let epoch_after_apply = wm.capture_epoch;
        assert!(epoch_after_apply > epoch_before_apply, "the apply moved the epoch");
        // The reversed list keeps feed B, now at index 0.
        assert_eq!(wm.active_feed(), 0);

        // A rejection stamped with the pre-apply epoch: stale, ignored.
        assert!(
            !wm.on_switch_rejected(1, wm.switch_seq, epoch_before_apply),
            "a pre-apply rejection must be ignored"
        );
        assert_eq!(wm.active_feed(), 0, "a stale-epoch rejection must not move the window");

        // The same rejection with the current epoch: honoured.
        assert!(wm.on_switch_rejected(1, wm.switch_seq, epoch_after_apply));
        assert_eq!(wm.active_feed(), 1);
    }

    // Story 5.5: keyboard picks in the apps list reach the capture thread.
    #[test]
    fn apps_list_pick_sends_the_title_and_closes_the_list() {
        use crate::app_menu::AppMenuItem;
        use crate::feed_menu::{ListAction, ListKind};

        let (mut wm, _sink) = wm_with_fake_sink();
        let (tx, rx) = crossbeam::channel::unbounded();
        wm.set_app_switch_tx(tx);
        let apps = ["Desktop", "Steam"]
            .iter()
            .enumerate()
            .map(|(i, t)| AppMenuItem { app_id: i as u32, title: t.to_string() })
            .collect();
        wm.set_app_list(true, apps, Some("Desktop".to_string()));

        // Opens on the streamed app; picking it only closes the list.
        assert!(wm.apply_list_action(ListAction::Open(ListKind::Apps)));
        assert!(wm.list_open());
        assert!(wm.apply_list_action(ListAction::Pick));
        assert!(!wm.list_open());
        assert!(rx.try_recv().is_err());

        // Another app is sent to the capture thread.
        assert!(wm.apply_list_action(ListAction::Open(ListKind::Apps)));
        assert!(wm.apply_list_action(ListAction::Move(1)));
        assert!(wm.apply_list_action(ListAction::Pick));
        assert!(!wm.list_open());
        assert_eq!(rx.try_recv().ok().as_deref(), Some("Steam"));
    }

    // Story 5.5: a feed pick goes through the event loop proxy; without one
    // it is logged and dropped, and nothing switches behind the proxy's back.
    #[test]
    fn feeds_list_pick_without_a_proxy_closes_without_switching() {
        use crate::feed_menu::{FeedInfo, FeedKind, ListAction, ListKind};

        let (mut wm, _sink) = wm_with_fake_sink();
        let feeds = ["A", "B"]
            .iter()
            .map(|n| FeedInfo { name: n.to_string(), kind: FeedKind::Capture })
            .collect();
        let (tx, rx) = crossbeam::channel::unbounded();
        wm.set_feeds(feeds, tx, rx);
        let before = wm.active_feed();

        assert!(wm.apply_list_action(ListAction::Open(ListKind::Feeds)));
        assert!(wm.apply_list_action(ListAction::Move(1)));
        assert!(wm.apply_list_action(ListAction::Pick));
        assert!(!wm.list_open());
        assert_eq!(wm.active_feed(), before);
    }

    // Ticket 11: Shift+Enter / the row button opens the selected source in
    // a new window: the list closes, the spawner runs with the feed's name,
    // and the overlay shows the transient notice. The active row offers
    // nothing — attempting it there does nothing and the list stays open.
    #[test]
    fn pick_new_window_row_opens_the_feed_in_a_new_window() {
        use crate::feed_menu::{FeedInfo, FeedKind, ListAction, ListKind};
        use std::sync::{Arc, Mutex};

        let (mut wm, _sink) = wm_with_fake_sink();
        let feeds = ["A", "B"]
            .iter()
            .map(|n| FeedInfo { name: n.to_string(), kind: FeedKind::Capture })
            .collect();
        let (tx, rx) = crossbeam::channel::unbounded();
        wm.set_feeds(feeds, tx, rx);
        let spawned: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let spawned = spawned.clone();
            wm.new_window_spawner = Some(Box::new(move |name: &str| {
                spawned.lock().expect("spawner lock").push(name.to_string())
            }));
        }
        wm.overlay = Some(crate::overlay::Overlay::default());

        // The list opens on the active row (A); the second row (B) opens in
        // a new window.
        assert!(wm.apply_list_action(ListAction::Open(ListKind::Feeds)));
        assert!(wm.apply_list_action(ListAction::Move(1)));
        assert!(wm.apply_list_action(ListAction::PickNewWindow));
        assert!(!wm.list_open());
        assert_eq!(*spawned.lock().expect("spawner lock"), vec!["B".to_string()]);
        assert_eq!(
            wm.overlay.as_ref().and_then(|o| o.notice()),
            Some("Opening B in a new window")
        );

        // The active row (A) offers no new window: attempting it there does
        // nothing — no spawn, and the list stays open.
        assert!(wm.apply_list_action(ListAction::Open(ListKind::Feeds)));
        assert!(wm.apply_list_action(ListAction::PickNewWindow));
        assert!(wm.list_open());
        assert_eq!(spawned.lock().expect("spawner lock").len(), 1);
    }

    // Ticket 11: a copy started with --source has no StateSaver — its feed
    // switches are not remembered, so the spawner's remembered feed survives.
    #[test]
    fn a_window_without_a_state_saver_forgets_feed_switches() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let state = dir.path().join("state.yaml");
        // With a saver (the normal copy), a switch is remembered.
        let mut wm = wm_with_devices(3);
        wm.set_state_saver(crate::state_saver::StateSaver::new(
            state.to_string_lossy().into_owned(),
        ));
        wm.switch_feed(2); // feed number 2 -> device index 1
        drop(wm);
        assert_eq!(device_manager::load_state(&state.to_string_lossy()), Some(1));
        // The --source copy never installs one: switching must not touch
        // the remembered feed on disk.
        let mut wm = wm_with_devices(3);
        wm.switch_feed(3); // feed number 3 -> device index 2
        drop(wm);
        assert_eq!(
            device_manager::load_state(&state.to_string_lossy()),
            Some(1),
            "a --source copy must not overwrite the remembered feed"
        );
    }

    // Story 5.5: losing the app list closes the apps list but not the feeds list.
    #[test]
    fn losing_the_app_list_closes_only_the_apps_list() {
        use crate::app_menu::AppMenuItem;
        use crate::feed_menu::{ListAction, ListKind};

        let (mut wm, _sink) = wm_with_fake_sink();
        let apps = vec![AppMenuItem { app_id: 1, title: "Desktop".to_string() }];
        wm.set_app_list(true, apps, None);
        wm.apply_list_action(ListAction::Open(ListKind::Apps));
        wm.set_app_list(false, Vec::new(), None);
        assert!(!wm.list_open());

        wm.apply_list_action(ListAction::Open(ListKind::Feeds));
        wm.set_app_list(false, Vec::new(), None);
        assert!(wm.list_open());

        assert!(!wm.apply_list_action(ListAction::NotHandled));
    }

    // The open list's rows are cached: a frame with no input change must not
    // rebuild them, and every input the rows depend on must invalidate.
    #[test]
    fn list_sections_cache_rebuilds_only_when_an_input_changes() {
        use crate::app_menu::AppMenuItem;
        use crate::feed_menu::{FeedInfo, FeedKind, FeedStatusEvent, ListAction, ListKind};

        let (mut wm, _sink) = wm_with_fake_sink();
        let apps = ["Desktop", "Steam"]
            .iter()
            .enumerate()
            .map(|(i, t)| AppMenuItem { app_id: i as u32, title: t.to_string() })
            .collect::<Vec<_>>();
        wm.set_app_list(true, apps, Some("Desktop".to_string()));
        assert!(wm.apply_list_action(ListAction::Open(ListKind::Apps)));
        // Opening built the cache; the flag is clear again.
        assert!(!wm.list_sections_dirty);
        assert_eq!(wm.list_sections_cache.len(), 1);
        assert_eq!(wm.list_sections_cache[0].rows.len(), 2);

        // A frame with no input change: the cache must not be rebuilt —
        // same allocation, no fresh Vec.
        let ptr_before = wm.list_sections_cache.as_ptr();
        wm.refresh_list_sections();
        assert_eq!(wm.list_sections_cache.as_ptr(), ptr_before, "a clean cache must not be rebuilt");

        // An app list update invalidates; the next refresh picks up the rows.
        wm.set_app_list(
            true,
            vec![
                AppMenuItem { app_id: 1, title: "Desktop".to_string() },
                AppMenuItem { app_id: 2, title: "Steam".to_string() },
                AppMenuItem { app_id: 3, title: "Browser".to_string() },
            ],
            None,
        );
        assert!(wm.list_sections_dirty);
        wm.refresh_list_sections();
        assert!(!wm.list_sections_dirty);
        assert_eq!(wm.list_sections_cache[0].rows.len(), 3, "cache must reflect the new app list");

        // Feed table changes: handing over new feeds invalidates; a presence
        // event drained from the probe channel invalidates; an empty drain
        // does not.
        let (tx, rx) = crossbeam::channel::unbounded();
        wm.set_feeds(
            vec![FeedInfo { name: "A".to_string(), kind: FeedKind::Capture }],
            tx.clone(),
            rx,
        );
        assert!(wm.list_sections_dirty);
        wm.refresh_list_sections();
        wm.apply_feed_status_updates();
        assert!(!wm.list_sections_dirty, "an empty drain must not invalidate the cache");
        tx.send(FeedStatusEvent::Presence { name: "A".to_string(), present: true })
            .expect("status channel open");
        wm.apply_feed_status_updates();
        assert!(wm.list_sections_dirty, "a queued presence event must invalidate the cache");
    }

    #[test]
    fn shortcut_inhibit_follows_kvm_state_focus_feed_switch_and_shutdown() {
        use crate::shortcut_inhibit::tests::{Call as Inhibit, FakeBackend};

        let fake = FakeBackend::default();
        let (mut wm, _legacy) = wm_with_fake_sink();
        wm.set_kvm_manager(KvmManager::with_sinks(vec![
            Box::new(RecordingSink::default()),
            Box::new(RecordingSink::default()),
        ]));
        wm.shortcut_inhibit.attach_backend(fake.boxed());

        // KVM on while unfocused: nothing held until focus arrives.
        wm.set_focused(false);
        wm.set_kvm_state(KvmState::Active);
        assert_eq!(fake.take(), vec![]);
        wm.set_focused(true);
        assert_eq!(fake.take(), vec![Inhibit::Acquire]);
        wm.set_focused(true);
        assert_eq!(fake.take(), vec![]);

        // Focus loss and regain.
        wm.set_focused(false);
        assert_eq!(fake.take(), vec![Inhibit::Release]);
        wm.set_focused(true);
        assert_eq!(fake.take(), vec![Inhibit::Acquire]);

        // KVM off and on through both setters.
        wm.set_kvm_state(KvmState::Passive);
        assert_eq!(fake.take(), vec![Inhibit::Release]);
        wm.set_kvm_active(true);
        assert_eq!(fake.take(), vec![Inhibit::Acquire]);
        wm.set_kvm_active(false);
        assert_eq!(fake.take(), vec![Inhibit::Release]);
        wm.set_kvm_state(KvmState::Active);
        assert_eq!(fake.take(), vec![Inhibit::Acquire]);

        // Feed switch from the Active target to a Passive one.
        wm.switch_feed(2);
        assert!(!wm.kvm_active());
        assert_eq!(fake.take(), vec![Inhibit::Release]);

        // Exit while held.
        wm.set_kvm_state(KvmState::Active);
        assert_eq!(fake.take(), vec![Inhibit::Acquire]);
        wm.shortcut_inhibit.shutdown();
        assert_eq!(fake.take(), vec![Inhibit::Release, Inhibit::Dropped]);
        wm.set_focused(false);
        wm.set_focused(true);
        assert_eq!(fake.take(), vec![]);
    }

    #[test]
    fn overlay_redraw_throttles_live_overlay() {
        // Live within the throttle window: no redraw due yet.
        assert!(!overlay_redraw_due(
            true, true, false, Duration::from_millis(5)
        ));
        assert!(!overlay_redraw_due(
            true, true, false, Duration::from_millis(14)
        ));
        // Live after the interval has passed: redraw due.
        assert!(overlay_redraw_due(
            true, true, false, Duration::from_millis(15)
        ));
        // First frame of a newly live overlay is still throttled (spaced out
        // like every other live-overlay redraw).
        assert!(!overlay_redraw_due(
            true, false, false, Duration::from_millis(0)
        ));
    }

    #[test]
    fn overlay_redraw_clear_frame_throttled_within_interval() {
        // Overlay just expired (was live, not live now): the clear frame is
        // still throttled inside the interval — a window that cannot present
        // (minimized/occluded) would otherwise request a redraw on every
        // event-loop pass. At most one interval late is imperceptible.
        assert!(!overlay_redraw_due(
            false, true, false, Duration::from_millis(0)
        ));
        assert!(!overlay_redraw_due(
            false, true, false, Duration::from_millis(1)
        ));
        // After the interval: the clear frame fires.
        assert!(overlay_redraw_due(
            false, true, false, Duration::from_millis(15)
        ));
    }

    #[test]
    fn overlay_redraw_generation_change_throttled_within_interval() {
        // Overlay state changed: same throttle as every other path — within
        // the interval it is not due (one interval late is fine), after it
        // the redraw fires even with nothing live.
        assert!(!overlay_redraw_due(
            true, true, true, Duration::from_millis(0)
        ));
        assert!(!overlay_redraw_due(
            false, false, true, Duration::from_millis(1)
        ));
        assert!(overlay_redraw_due(
            false, false, true, Duration::from_millis(15)
        ));
    }

    #[test]
    fn overlay_redraw_idle_never_fires() {
        // Nothing live, no transition, no state change: never request a
        // redraw, no matter how much time passed.
        assert!(!overlay_redraw_due(
            false, false, false, Duration::from_secs(60)
        ));
    }

    #[test]
    fn active_edges_mask_encodes_all_four_edges() {
        assert_eq!(active_edges_mask(&HashSet::new()), 0);

        let mut edges = HashSet::new();
        edges.insert(Edge::Top);
        assert_eq!(active_edges_mask(&edges), 1);

        edges.insert(Edge::Bottom);
        assert_eq!(active_edges_mask(&edges), 3);

        edges.insert(Edge::Left);
        assert_eq!(active_edges_mask(&edges), 7);

        edges.insert(Edge::Right);
        assert_eq!(active_edges_mask(&edges), 15);
    }

    // ---- Settings panel (epic 8, story 1) ----

    /// Same as `wm_with_fake_sink`, with KVM Active in both the legacy flag
    /// and the state enum (the transition code reads the enum).
    fn wm_kvm_active() -> (WindowManager, RecordingSink) {
        let (mut wm, sink) = wm_with_fake_sink();
        wm.kvm_state = KvmState::Active;
        (wm, sink)
    }

    // ---- Hold-gesture KVM toggle (hold Right Ctrl / both mouse buttons) ----
    //
    // The real path minus the winit event: winit KeyEvent is crate-private,
    // so the tests feed the detector directly and drive the toggle through
    // poll_hold_gesture, which is exactly what about_to_wait calls.

    /// One-second hold for the tests; the default gesture and time.
    const HOLD: Duration = Duration::from_secs(1);

    /// Whether the hold fires at `now`: due at one poll, fired at the next.
    fn hold_fires(wm: &mut WindowManager, now: Instant) -> bool {
        wm.poll_hold_gesture(now) || wm.poll_hold_gesture(now)
    }

    /// Hold Right Ctrl from `t` on.
    fn press_right_ctrl(wm: &mut WindowManager, t: Instant) {
        let may = wm.hold_may_start();
        wm.hold_gesture.on_key(Some(KeyCode::ControlRight), true, may, t);
    }

    fn letter(c: &str) -> winit::keyboard::Key {
        winit::keyboard::Key::Character(c.into())
    }

    fn escape() -> winit::keyboard::Key {
        winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
    }

    #[test]
    fn holding_esc_or_a_typed_q_quits_and_a_tap_explains() {
        let t = Instant::now();
        // On AZERTY the letter Q is at the A position.
        for (code, logical, key) in [
            (KeyCode::Escape, escape(), QuitKey::Esc),
            (KeyCode::KeyA, letter("q"), QuitKey::Q),
            (KeyCode::KeyQ, letter("Q"), QuitKey::Q),
        ] {
            let mut app = app_with_bar();
            app.wm.focused = true;
            assert!(app.quit_hotkey(Some(code), &logical, t));
            assert!(!hold_fires(&mut app.wm, t + HOLD), "waits for the release");
            assert!(app.wm.hold_progress().is_some(), "and still says so");
            let let_go = app.wm.hold_gesture.on_key(Some(code), false, true, t + HOLD);
            assert_eq!(let_go, Some(LetGo::Quit(key)));

            assert!(app.quit_hotkey(Some(code), &logical, t));
            let let_go = app.wm.hold_gesture.on_key(Some(code), false, true, t + HOLD / 2);
            assert_eq!(let_go, Some(LetGo::Tapped(key)));
            app.quit_key_let_go(LetGo::Tapped(key));
            let hint = format!("Hold {} to quit", key.name());
            assert_eq!(app.wm.overlay.as_ref().and_then(|o| o.notice()), Some(hint.as_str()));
            assert!(!hold_fires(&mut app.wm, t + HOLD + HOLD));
        }
        let mut app = app_with_bar();
        app.wm.focused = true;
        assert!(!app.quit_hotkey(Some(KeyCode::KeyQ), &letter("a"), t), "types another letter");
        assert!(super::tap_leaves_fullscreen(QuitKey::Esc, true));
        assert!(!super::tap_leaves_fullscreen(QuitKey::Esc, false));
        assert!(!super::tap_leaves_fullscreen(QuitKey::Q, true));
    }

    #[test]
    fn quit_keys_need_nothing_in_the_way() {
        let t = Instant::now();
        let blocked = |app: &mut WindowAppHandler, why: &str| {
            assert!(!app.quit_hotkey(Some(KeyCode::Escape), &escape(), t), "{why}");
            assert!(!app.quit_hotkey(Some(KeyCode::KeyQ), &letter("q"), t), "{why}");
        };
        let ready = || {
            let mut app = app_with_bar();
            app.wm.focused = true;
            app
        };
        let mut app = ready();
        app.wm.focused = false;
        blocked(&mut app, "no focus");
        let mut app = ready();
        app.wm.kvm_active = true;
        blocked(&mut app, "control on");
        let mut app = ready();
        app.wm.apply_list_action(crate::feed_menu::ListAction::Open(crate::feed_menu::ListKind::Feeds));
        blocked(&mut app, "list open");
        let mut app = ready();
        app.wm.open_settings_panel(Section::Sources);
        blocked(&mut app, "settings panel");
        let mut app = ready();
        app.wm.show_welcome();
        blocked(&mut app, "welcome page");
        for held in [
            winit::keyboard::ModifiersState::SHIFT,
            winit::keyboard::ModifiersState::CONTROL,
            winit::keyboard::ModifiersState::ALT,
            winit::keyboard::ModifiersState::SUPER,
        ] {
            let mut app = ready();
            app.wm.input_manager.update_modifiers(crate::input::ModifiersState::from_winit(&held));
            blocked(&mut app, "modifier");
        }
        // A panel that opens during the hold ends it.
        let mut app = ready();
        assert!(app.quit_hotkey(Some(KeyCode::Escape), &escape(), t));
        app.wm.open_settings_panel(Section::Sources);
        assert!(!hold_fires(&mut app.wm, t + HOLD));
        assert_eq!(app.wm.hold_gesture.running(), None);
    }

    #[test]
    fn a_lost_target_is_told_once_per_loss_and_only_during_control() {
        let (mut wm, sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.device_name = "Mac mini".to_string();
        wm.overlay = Some(crate::overlay::Overlay::default());
        // The colour of the notice shown since the last look.
        let shown = |wm: &mut WindowManager| {
            let overlay = wm.overlay.replace(crate::overlay::Overlay::default());
            overlay.and_then(|o| o.get_kvm_toggle_flash()).map(|(color, _)| color)
        };
        wm.mark_target_unavailable();
        assert_eq!(shown(&mut wm), None, "control is off");

        for round in ["first", "after a restart"] {
            wm.set_kvm_state(KvmState::Active);
            assert_eq!(shown(&mut wm), Some(FeedbackColor::Green), "{round}");
            sink.fail_next(SinkError::Disconnected);
            wm.forward_kvm_key_press(KeyCode::KeyA, KeyText::NoCharacter);
            assert_eq!(shown(&mut wm), Some(FeedbackColor::Red), "{round}");
            // Every later failure is the same loss.
            sink.fail_next(SinkError::Disconnected);
            wm.forward_kvm_key_press(KeyCode::KeyB, KeyText::NoCharacter);
            wm.mark_target_unavailable();
            assert_eq!(shown(&mut wm), None, "{round}");
            sink.fail_next(SinkError::Disconnected);
            wm.set_kvm_state(KvmState::Passive);
            assert_eq!(shown(&mut wm), Some(FeedbackColor::Yellow), "{round}");
        }

        // Gone already when control starts: no "Control on" over it.
        sink.fail_next(SinkError::Disconnected);
        wm.set_kvm_state(KvmState::Active);
        assert_eq!(shown(&mut wm), Some(FeedbackColor::Red));
    }

    #[test]
    fn the_countdown_says_what_the_hold_does_and_goes_with_it() {
        let t = Instant::now();
        let mut app = app_with_bar();
        app.wm.focused = true;
        assert!(app.quit_hotkey(Some(KeyCode::Escape), &escape(), t));
        let action = |wm: &WindowManager| wm.hold_progress().map(|p| p.action);
        assert_eq!(action(&app.wm), Some(HoldAction::Quit));
        app.wm.poll_hold_gesture(t);
        assert!(app.wm.overlay.as_ref().is_some_and(|o| o.needs_repaint()), "no video needed");
        app.wm.hold_gesture.on_wheel();
        app.wm.poll_hold_gesture(t);
        assert!(app.wm.overlay.as_ref().is_some_and(|o| !o.needs_repaint()), "gone after a cancel");

        press_right_ctrl(&mut app.wm, t);
        assert_eq!(action(&app.wm), Some(HoldAction::StartControl));
        assert!(hold_fires(&mut app.wm, t + HOLD));
        assert_eq!(action(&app.wm), None);
        press_right_ctrl(&mut app.wm, t);
        assert_eq!(action(&app.wm), Some(HoldAction::StopControl));
    }

    #[test]
    fn a_source_change_cancels_the_hold() {
        let mut wm = wm_with_devices(2);
        wm.focused = true;
        let t = Instant::now();
        press_right_ctrl(&mut wm, t);
        wm.switch_feed(2);
        assert!(!hold_fires(&mut wm, t + HOLD));
        assert_eq!(wm.kvm_state(), KvmState::Passive);

        // The same when the source list changes under the hold.
        let mut wm = wm_running(two_source_config());
        wm.focused = true;
        press_right_ctrl(&mut wm, t);
        wm.apply_saved_config(&saved_with(|c| {
            c.devices.remove(0);
        }));
        assert!(!hold_fires(&mut wm, t + HOLD));
    }

    #[test]
    fn a_source_that_became_view_only_during_the_hold_is_not_controlled() {
        let (mut wm, _) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.focused = true;
        let t = Instant::now();
        press_right_ctrl(&mut wm, t);
        wm.set_kvm_manager(KvmManager::with_sinks(Vec::new()));
        assert!(!wm.can_control());
        assert!(!hold_fires(&mut wm, t + HOLD));
        assert_eq!(wm.kvm_state, KvmState::Passive);
    }

    #[test]
    fn the_hold_time_shown_is_the_one_used() {
        for wrong in [9.0, f64::NAN] {
            let mut input = AppConfig::default();
            input.kvm_hold_seconds = wrong;
            let mut wm = wm_with_devices(1);
            wm.apply_input_config(&input);
            assert_eq!(wm.control_gesture.1, 1.0);
        }
    }

    #[test]
    fn hold_right_ctrl_toggles_kvm_after_the_hold_time() {
        let (mut wm, sink) = wm_with_fake_sink();
        wm.focused = true;
        let t = Instant::now();
        wm.hold_gesture
            .on_key(Some(KeyCode::ControlRight), true, wm.hold_may_start(), t);
        // A poll just short of the hold time does nothing.
        assert!(!hold_fires(&mut wm, t + HOLD - Duration::from_millis(100)));
        assert_eq!(wm.kvm_state(), KvmState::Passive);
        // At the hold time: Passive → Active, forwarding enabled on the sink.
        assert!(hold_fires(&mut wm, t + HOLD));
        assert_eq!(wm.kvm_state(), KvmState::Active);
        assert!(sink.take().contains(&Call::SetForwarding(true)));
        // No second toggle without a new press.
        assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
        assert_eq!(wm.kvm_state(), KvmState::Active);
    }

    #[test]
    fn hold_right_ctrl_again_toggles_back_to_passive() {
        let (mut wm, sink) = wm_kvm_active();
        wm.focused = true;
        let t = Instant::now();
        wm.hold_gesture
            .on_key(Some(KeyCode::ControlRight), true, wm.hold_may_start(), t);
        assert!(hold_fires(&mut wm, t + HOLD));
        assert_eq!(wm.kvm_state(), KvmState::Passive);
        assert!(sink.take().contains(&Call::ReleaseAll));
    }

    #[test]
    fn another_key_press_during_the_hold_does_not_toggle() {
        let (mut wm, sink) = wm_with_fake_sink();
        wm.focused = true;
        let t = Instant::now();
        wm.hold_gesture
            .on_key(Some(KeyCode::ControlRight), true, wm.hold_may_start(), t);
        wm.hold_gesture
            .on_key(Some(KeyCode::KeyA), true, wm.hold_may_start(), t);
        assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
        assert_eq!(wm.kvm_state(), KvmState::Passive);
        assert!(sink.take().is_empty());
    }

    #[test]
    fn focus_loss_during_the_hold_does_not_toggle() {
        let (mut wm, sink) = wm_with_fake_sink();
        wm.focused = true;
        let t = Instant::now();
        wm.hold_gesture
            .on_key(Some(KeyCode::ControlRight), true, wm.hold_may_start(), t);
        wm.set_focused(false);
        assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
        wm.set_focused(true);
        // Refocusing does not resurrect the cancelled hold.
        assert!(!hold_fires(&mut wm, t + HOLD + HOLD + HOLD));
        assert_eq!(wm.kvm_state(), KvmState::Passive);
        assert!(sink.take().is_empty());
    }

    #[test]
    fn opening_the_settings_panel_during_the_hold_does_not_toggle() {
        let (mut wm, sink) = wm_with_fake_sink();
        // KVM off, so closing the panel does not resume it to Active and
        // confuse the assertion below.
        wm.kvm_active = false;
        wm.focused = true;
        let t = Instant::now();
        wm.hold_gesture
            .on_key(Some(KeyCode::ControlRight), true, wm.hold_may_start(), t);
        wm.open_settings_panel(Section::Display);
        sink.take();
        // While the panel is open: cancelled, no toggle.
        assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
        assert_eq!(wm.kvm_state(), KvmState::Passive);
        let action = wm.settings_panel.request_close();
        wm.apply_panel_action(action);
        assert!(!wm.settings_panel_open());
        sink.take();
        // After the panel closed: the hold stayed cancelled.
        assert!(!hold_fires(&mut wm, t + HOLD + HOLD + HOLD));
        assert_eq!(wm.kvm_state(), KvmState::Passive);
        assert!(sink.take().is_empty());
    }

    #[test]
    fn hold_mouse_buttons_toggles_and_releases_the_egui_presses() {
        let (mut wm, sink) = wm_with_fake_sink();
        wm.focused = true;
        let mut input = AppConfig::default();
        input.kvm_gesture = KvmGesture::HoldMouseButtons;
        wm.apply_input_config(&input);
        let t = Instant::now();
        let may = wm.hold_may_start();
        wm.hold_gesture
            .on_mouse_button(MouseButton::Left, true, Some((100.0, 100.0)), may, t);
        for button in [egui::PointerButton::Primary, egui::PointerButton::Secondary] {
            assert!(wm.push_egui_button(button, true, egui::pos2(100.0, 100.0)));
        }
        wm.pending_egui_events.clear();
        // One button is not a hold.
        assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
        wm.hold_gesture
            .on_mouse_button(MouseButton::Right, true, Some((100.0, 100.0)), may, t);
        assert!(hold_fires(&mut wm, t + HOLD));
        assert_eq!(wm.kvm_state(), KvmState::Active);
        assert!(sink.take().contains(&Call::SetForwarding(true)));
        // The two egui presses get far-away releases: a move to (-10000,
        // -10000), then Primary and Secondary released there.
        let ev = &wm.pending_egui_events;
        assert_eq!(ev.len(), 3, "exactly the move + two releases: {ev:?}");
        assert!(matches!(
            ev[0],
            egui::Event::PointerMoved(p) if p == egui::pos2(-10000.0, -10000.0)
        ));
        for (i, button) in [egui::PointerButton::Primary, egui::PointerButton::Secondary]
            .into_iter()
            .enumerate()
        {
            assert!(matches!(
                ev[i + 1],
                egui::Event::PointerButton { pos, button: b, pressed: false, .. }
                    if pos == egui::pos2(-10000.0, -10000.0) && b == button
            ));
        }
    }

    #[test]
    fn hold_mouse_buttons_one_released_early_does_not_toggle() {
        let (mut wm, sink) = wm_with_fake_sink();
        wm.focused = true;
        let mut input = AppConfig::default();
        input.kvm_gesture = KvmGesture::HoldMouseButtons;
        wm.apply_input_config(&input);
        let t = Instant::now();
        let may = wm.hold_may_start();
        wm.hold_gesture
            .on_mouse_button(MouseButton::Left, true, Some((50.0, 50.0)), may, t);
        wm.hold_gesture
            .on_mouse_button(MouseButton::Right, true, Some((50.0, 50.0)), may, t);
        wm.hold_gesture
            .on_mouse_button(MouseButton::Left, false, None, may, t);
        assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
        assert_eq!(wm.kvm_state(), KvmState::Passive);
        assert!(sink.take().is_empty());
        assert!(wm.pending_egui_events.is_empty());
    }

    #[test]
    fn default_gesture_ignores_mouse_holds() {
        let (mut wm, sink) = wm_with_fake_sink();
        wm.focused = true;
        assert_eq!(wm.hold_gesture.gesture(), KvmGesture::HoldRightCtrl);
        let t = Instant::now();
        let may = wm.hold_may_start();
        wm.hold_gesture
            .on_mouse_button(MouseButton::Left, true, Some((0.0, 0.0)), may, t);
        wm.hold_gesture
            .on_mouse_button(MouseButton::Right, true, Some((0.0, 0.0)), may, t);
        assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
        assert_eq!(wm.kvm_state(), KvmState::Passive);
        assert!(sink.take().is_empty());
    }

    #[test]
    fn triple_right_ctrl_gesture_ignores_holds() {
        let (mut wm, sink) = wm_with_fake_sink();
        wm.focused = true;
        let mut input = AppConfig::default();
        input.kvm_gesture = KvmGesture::TripleRightCtrl;
        wm.apply_input_config(&input);
        let t = Instant::now();
        wm.hold_gesture
            .on_key(Some(KeyCode::ControlRight), true, wm.hold_may_start(), t);
        assert!(!hold_fires(&mut wm, t + HOLD + HOLD));
        assert_eq!(wm.kvm_state(), KvmState::Passive);
        assert!(sink.take().is_empty());
    }

    #[test]
    fn settings_open_pauses_kvm_and_close_restores_it() {
        let (mut wm, sink) = wm_kvm_active();
        wm.open_settings_panel(Section::Sources);
        assert!(wm.settings_panel_open());
        assert!(!wm.kvm_active_state(), "forwarding is paused while open");
        let calls = sink.take();
        assert!(calls.contains(&Call::SetForwarding(false)), "{calls:?}");
        assert!(calls.contains(&Call::ReleaseAll), "pending releases are flushed: {calls:?}");

        let action = wm.settings_panel.request_close();
        wm.apply_panel_action(action);
        assert!(!wm.settings_panel_open());
        assert!(wm.kvm_active_state(), "previous KVM state is restored");
        assert!(sink.take().contains(&Call::SetForwarding(true)));
    }

    #[test]
    fn settings_open_with_kvm_off_leaves_kvm_off_on_close() {
        let (mut wm, sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.open_settings_panel(Section::Display);
        let action = wm.settings_panel.request_close();
        wm.apply_panel_action(action);
        assert!(!wm.kvm_active_state());
        assert!(!sink.take().contains(&Call::SetForwarding(true)));
    }

    #[test]
    fn keys_while_settings_open_never_reach_the_sink_or_quit() {
        let (mut wm, sink) = wm_kvm_active();
        wm.open_settings_panel(Section::Display);
        sink.take();

        // Typing, Tab, number keys, F2/F3/F12, Q, Right Ctrl: all the panel's.
        for (code, text) in [
            (KeyCode::KeyQ, Some("q")),
            (KeyCode::KeyQ, Some("q")),
            (KeyCode::Digit1, Some("1")),
            (KeyCode::Tab, None),
            (KeyCode::F2, None),
            (KeyCode::F3, None),
            (KeyCode::F12, None),
            (KeyCode::ControlRight, None),
            (KeyCode::KeyA, Some("a")),
        ] {
            assert!(wm.route_panel_key(true, false, Some(code), None, text));
            assert!(wm.route_panel_key(false, false, Some(code), None, None));
        }
        assert!(wm.settings_panel_open(), "none of these closes or quits");
        assert!(!wm.list_menu.is_open(), "F2/F3 do not open lists over the panel");
        assert_eq!(sink.take(), Vec::<Call>::new(), "nothing reaches the KVM sink");
        // Typed text and keys were queued for egui instead.
        assert!(wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "q")));
        assert!(wm.pending_egui_events.iter().any(|e| matches!(
            e,
            egui::Event::Key { key: egui::Key::Tab, pressed: true, .. }
        )));
    }

    #[test]
    fn armed_capture_field_gets_raw_keys_and_esc_cancels_only_the_capture() {
        let (mut wm, sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.open_settings_panel(Section::InputHotkeys);
        wm.settings_panel.arm_capture(crate::settings_sections::Binding::AppMenu);

        // F-keys and Tab never reach egui (no mapping / no focus move): they
        // become the binding.
        assert!(wm.route_panel_key(true, false, Some(KeyCode::F6), None, None));
        assert!(wm.route_panel_key(false, false, Some(KeyCode::F6), None, None));
        assert_eq!(wm.settings_panel.working().input.app_menu_key, "F6");
        assert!(wm.settings_panel.is_dirty());
        assert!(!wm.settings_panel.is_capturing());
        assert!(wm.pending_egui_events.is_empty(), "the captured key is not forwarded to egui");

        // Esc while armed cancels the capture; the panel stays open.
        wm.settings_panel.arm_capture(crate::settings_sections::Binding::CycleNext);
        wm.route_panel_key(true, false, Some(KeyCode::Escape), None, None);
        assert!(wm.settings_panel_open() && !wm.settings_panel.is_capturing());
        assert!(!wm.settings_panel.is_confirming());
        assert_eq!(wm.settings_panel.working().input.cycling.next_key, "Tab");

        // Tab binds too, without moving egui focus.
        wm.settings_panel.arm_capture(crate::settings_sections::Binding::CyclePrev);
        wm.route_panel_key(true, false, Some(KeyCode::Tab), None, None);
        assert_eq!(wm.settings_panel.working().input.cycling.prev_key, "Tab");
        assert!(wm.pending_egui_events.is_empty());
        assert_eq!(sink.take(), Vec::<Call>::new());

        // Disarmed: Esc is the panel's again.
        wm.route_panel_key(true, false, Some(KeyCode::Escape), None, None);
        assert!(wm.settings_panel.is_confirming(), "dirty panel asks before closing");
    }

    #[test]
    fn escape_closes_clean_panel_and_asks_when_dirty() {
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.open_settings_panel(Section::Display);
        wm.settings_panel.working_mut().input.cursor_dot = false;
        wm.settings_panel.mark_edited();

        wm.route_panel_key(true, false, Some(KeyCode::Escape), None, None);
        assert!(wm.settings_panel_open() && wm.settings_panel.is_confirming());
        wm.confirm_settings_prompt(ConfirmChoice::KeepEditing);
        assert!(wm.settings_panel_open() && wm.settings_panel.is_dirty());

        wm.route_panel_key(true, false, Some(KeyCode::Escape), None, None);
        wm.confirm_settings_prompt(ConfirmChoice::Discard);
        assert!(!wm.settings_panel_open());

        // Clean: Esc closes at once.
        wm.open_settings_panel(Section::Display);
        wm.route_panel_key(true, false, Some(KeyCode::Escape), None, None);
        assert!(!wm.settings_panel_open());
    }

    #[test]
    fn ctrl_s_requests_save_only_when_dirty_and_is_not_forwarded() {
        let (mut wm, sink) = wm_kvm_active();
        wm.open_settings_panel(Section::Display);
        sink.take();
        wm.input_manager_mut()
            .update_modifiers(crate::input::ModifiersState::new(false, true, false, false));
        // Clean: nothing to save, still consumed.
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyS), None, Some("s")));
        assert!(wm.pending_egui_events.is_empty());
        wm.settings_panel.working_mut().input.cursor_dot = false;
        wm.settings_panel.mark_edited();
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyS), None, Some("s")));
        assert!(wm.pending_egui_events.is_empty(), "Ctrl+S is not typed into a field");
        assert_eq!(sink.take(), Vec::<Call>::new());
        assert!(wm.settings_panel.is_dirty(), "the save is only requested, not wired yet");
    }

    // ---- Clipboard chord swallowing (review K2) ----

    /// A WindowManager whose clipboard is a fake backend: automated tests
    /// must never touch the real clipboard.
    fn wm_with_fake_clipboard() -> WindowManager {
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        let fake = crate::clipboard::FakeClipboard::new(Some("host".into()), None);
        let factory: crate::clipboard::BackendFactory =
            Arc::new(move || Ok(Box::new(fake.clone())));
        wm.clipboard = crate::clipboard::ClipboardWorker::new(factory);
        wm
    }

    #[test]
    fn chord_press_owns_its_repeats_and_release() {
        // K2: Ctrl+V held, Ctrl released first, then more repeats and the
        // release: no text and no key event reaches egui at any point.
        let mut wm = wm_with_fake_clipboard();
        wm.open_settings_panel(Section::Display);
        wm.pending_egui_events.clear();
        let ctrl = crate::input::ModifiersState::new(false, true, false, false);
        let plain = crate::input::ModifiersState::new(false, false, false, false);
        let v = winit::keyboard::Key::Character("v".into());

        // Ctrl held, V pressed: the paste chord is consumed (the request
        // goes to the fake clipboard; nothing reaches egui).
        wm.input_manager_mut().update_modifiers(ctrl);
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyV), Some(&v), Some("v")));
        // Ctrl released first; V still held: repeats arrive without Ctrl.
        wm.input_manager_mut().update_modifiers(plain);
        assert!(wm.route_panel_key(true, true, Some(KeyCode::KeyV), Some(&v), Some("v")));
        assert!(wm.route_panel_key(true, true, Some(KeyCode::KeyV), Some(&v), Some("v")));
        // The release, also without Ctrl: swallowed, the cycle ends.
        assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyV), Some(&v), None));
        // No text and no key event: egui saw neither the press nor the release.
        assert!(
            !wm.pending_egui_events
                .iter()
                .any(|e| matches!(e, egui::Event::Text(_) | egui::Event::Key { .. })),
            "egui saw a raw chord key: {:?}",
            wm.pending_egui_events
        );
        // The release cleared the memory: a plain V now types.
        wm.route_panel_key(true, false, Some(KeyCode::KeyV), Some(&v), Some("v"));
        assert!(
            wm.pending_egui_events
                .iter()
                .any(|e| matches!(e, egui::Event::Text(t) if t == "v")),
            "after the cycle a plain V must reach egui"
        );
    }

    #[test]
    fn shift_delete_cycle_is_swallowed_too() {
        // K2: Shift+Delete — same pattern: the press is consumed as Cut;
        // Shift released first; repeats and the release are swallowed.
        let mut wm = wm_with_fake_clipboard();
        wm.open_settings_panel(Section::Display);
        // L1b: the cut chord only lands while the copy worker is opened
        // and idle; wait for the pre-warm before pressing.
        assert!(wait_cut_ready(&mut wm), "the pre-warmed worker is ready for a cut");
        wm.pending_egui_events.clear();
        let shift = crate::input::ModifiersState::new(true, false, false, false);
        let plain = crate::input::ModifiersState::new(false, false, false, false);
        let del = winit::keyboard::Key::Named(winit::keyboard::NamedKey::Delete);

        wm.input_manager_mut().update_modifiers(shift);
        assert!(wm.route_panel_key(true, false, Some(KeyCode::Delete), Some(&del), None));
        assert_eq!(
            wm.pending_egui_events
                .iter()
                .filter(|e| matches!(e, egui::Event::Cut))
                .count(),
            1,
            "the press acts once"
        );
        // Shift released first; repeats without Shift.
        wm.input_manager_mut().update_modifiers(plain);
        assert!(wm.route_panel_key(true, true, Some(KeyCode::Delete), Some(&del), None));
        assert!(wm.route_panel_key(true, true, Some(KeyCode::Delete), Some(&del), None));
        // The release: swallowed.
        assert!(wm.route_panel_key(false, false, Some(KeyCode::Delete), Some(&del), None));
        // Still exactly one Cut, and no raw key or text reached egui.
        assert_eq!(
            wm.pending_egui_events
                .iter()
                .filter(|e| matches!(e, egui::Event::Cut))
                .count(),
            1
        );
        assert!(!wm.pending_egui_events
            .iter()
            .any(|e| matches!(e, egui::Event::Text(_) | egui::Event::Key { .. })));
    }

    #[test]
    fn a_key_that_went_to_egui_keeps_its_release() {
        // K2: the swallow memory belongs to a chord press only. A plain key
        // press went to egui; its release must reach egui too.
        let mut wm = wm_with_fake_clipboard();
        wm.open_settings_panel(Section::Display);
        wm.pending_egui_events.clear();
        wm.input_manager_mut()
            .update_modifiers(crate::input::ModifiersState::new(false, false, false, false));
        let a = winit::keyboard::Key::Character("a".into());
        // Press: egui's (key event + text).
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyA), Some(&a), Some("a")));
        // Release: also egui's.
        assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyA), Some(&a), None));
        assert!(
            wm.pending_egui_events
                .iter()
                .any(|e| matches!(e, egui::Event::Key { pressed: false, .. })),
            "the release of a key egui saw must reach it: {:?}",
            wm.pending_egui_events
        );
    }

    #[test]
    fn chord_memory_clears_on_modal_close_and_focus_loss() {
        // K2: the memory does not outlive the modal; focus loss drops it too.
        let mut wm = wm_with_fake_clipboard();
        wm.open_settings_panel(Section::Display);
        wm.input_manager_mut()
            .update_modifiers(crate::input::ModifiersState::new(false, true, false, false));
        let v = winit::keyboard::Key::Character("v".into());
        wm.route_panel_key(true, false, Some(KeyCode::KeyV), Some(&v), Some("v"));
        assert_eq!(wm.consumed_chord_keys, vec![KeyCode::KeyV]);
        let action = wm.settings_panel.request_close();
        wm.apply_panel_action(action);
        assert!(!wm.settings_panel_open());
        assert!(
            wm.consumed_chord_keys.is_empty(),
            "modal close clears the chord memory"
        );
        // Focus loss: the WindowManager method the Focused(false) arm calls.
        wm.consumed_chord_keys.push(KeyCode::KeyV);
        wm.clear_chord_memory();
        assert!(wm.consumed_chord_keys.is_empty());
    }

    #[test]
    fn a_chord_press_followed_by_a_modifiers_change_keeps_its_release() {
        // L2: press V (plain, egui's), then Ctrl goes down, then V is
        // released. The release must not be classified as a chord by the
        // modifiers that arrived after the press: egui saw the V press, so
        // it must see the V release, and nothing may be pasted.
        let mut wm = wm_with_fake_clipboard();
        wm.open_settings_panel(Section::Display);
        wm.pending_egui_events.clear();
        let plain = crate::input::ModifiersState::new(false, false, false, false);
        let ctrl = crate::input::ModifiersState::new(false, true, false, false);
        let v = winit::keyboard::Key::Character("v".into());
        // Plain V press: egui's (key event + text), no chord.
        wm.input_manager_mut().update_modifiers(plain);
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyV), Some(&v), Some("v")));
        // Ctrl goes down while V is held.
        wm.input_manager_mut().update_modifiers(ctrl);
        // V release with Ctrl now held: egui's, not a chord.
        assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyV), Some(&v), None));
        assert!(
            wm.pending_egui_events
                .iter()
                .any(|e| matches!(e, egui::Event::Key { pressed: false, .. })),
            "the release of a key egui saw must reach it: {:?}",
            wm.pending_egui_events
        );
        // Nothing was pasted: no chord press ever happened.
        assert!(
            wm.consumed_chord_keys.is_empty(),
            "a plain press must not be remembered as a chord: {:?}",
            wm.consumed_chord_keys
        );
    }

    #[test]
    fn two_chords_held_at_once_both_keep_their_events() {
        // L2: Ctrl+V held, then Ctrl+C pressed: both presses are chords and
        // both are remembered. Releasing either order must swallow both
        // releases; egui sees no raw V or C press or release.
        let mut wm = wm_with_fake_clipboard();
        wm.open_settings_panel(Section::Display);
        wm.pending_egui_events.clear();
        let ctrl = crate::input::ModifiersState::new(false, true, false, false);
        let v = winit::keyboard::Key::Character("v".into());
        let c = winit::keyboard::Key::Character("c".into());
        wm.input_manager_mut().update_modifiers(ctrl);
        // Ctrl+V press: chord, paste.
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyV), Some(&v), None));
        // Ctrl+C press while V is still held: chord, copy.
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyC), Some(&c), None));
        assert_eq!(
            wm.consumed_chord_keys,
            vec![KeyCode::KeyV, KeyCode::KeyC],
            "both held chords are remembered"
        );
        // Release in one order: V then C. Both swallowed.
        assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyV), Some(&v), None));
        assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyC), Some(&c), None));
        assert!(wm.consumed_chord_keys.is_empty());
        // The other order, from a fresh start: C then V. Both swallowed.
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyC), Some(&c), None));
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyV), Some(&v), None));
        assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyC), Some(&c), None));
        assert!(wm.route_panel_key(false, false, Some(KeyCode::KeyV), Some(&v), None));
        assert!(wm.consumed_chord_keys.is_empty());
        // No raw V or C press or release reached egui; only the Copy event
        // (from the C chords) may be there — never a Key or Text event.
        assert!(
            !wm.pending_egui_events
                .iter()
                .any(|e| matches!(e, egui::Event::Key { .. } | egui::Event::Text(_))),
            "no raw key or text reached egui: {:?}",
            wm.pending_egui_events
        );
    }

    // ---- Paste-token invalidation (review K3) ----

    #[test]
    fn token_moves_when_the_source_list_changes_under_the_selection() {
        // K3: the wrong-source paste scenario — row 0 is selected and a paste
        // is asked for; the list is then replaced under it and the selection
        // stays row 0. The token must differ even though section, source and
        // focus are unchanged.
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(two_source_config());
        wm.open_settings_panel(Section::Sources);
        wm.settings_panel.select_source(0);
        let token_before = wm.clipboard_token();
        assert_eq!(token_before.source, 0);

        // The list shrinks to one source; the selection clamps to row 0.
        let mut single = two_source_config();
        single.devices.truncate(1);
        wm.settings_panel.reload_working(&single);
        let token_after = wm.clipboard_token();
        assert_eq!(token_after.source, token_before.source, "the row number is the same");
        assert_eq!(token_after.modal_session, token_before.modal_session);
        assert_ne!(token_after, token_before, "the generation moved");

        // Even selecting the row that is already selected raises the counter
        // — over-invalidating is the safe direction.
        let g = wm.settings_panel.sources_generation();
        wm.settings_panel.select_source(0);
        assert!(
            wm.settings_panel.sources_generation() > g,
            "a same-row select still raises the generation"
        );
    }

    #[test]
    fn welcome_token_moves_when_the_card_rows_change() {
        // K3: the welcome card rows belong to the paste token — a discovery
        // sync that changes the rows must move the token; an identical
        // rebuild must not.
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.show_welcome();
        let token_before = wm.clipboard_token();
        let card = || device_manager::CaptureCandidate {
            by_id: "card-a".to_string(),
            display_name: "Card A".to_string(),
            video_node: Some("/dev/video0".to_string()),
            connected: true,
            configured_as: None,
        };
        wm.welcome.sync_rows(&[card()]);
        let token_after = wm.clipboard_token();
        assert_ne!(token_after, token_before, "a row appeared: the token moved");
        wm.welcome.sync_rows(&[card()]);
        assert_eq!(wm.clipboard_token(), token_after, "an identical rebuild does not move it");
    }

    #[test]
    fn welcome_save_bumps_the_modal_session() {
        // K3: starting the welcome save and its success move the modal
        // session, so a paste in flight cannot land after the screen
        // switches state.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(pouncelot_config::AppConfig::default());
        wm.set_config_path(path.clone(), Some(device_manager::fingerprint(&path)));
        wm.show_welcome();
        let session_at_open = wm.modal_session;
        wm.welcome.remotes.push(crate::welcome::WelcomeRemote {
            kind: crate::welcome::WelcomeRemoteKind::GameStream,
            host: "192.168.1.20".to_string(),
            port: 47989,
        });
        wm.apply_welcome_action(crate::welcome::WelcomeAction::Start);
        assert!(wm.welcome.is_saving());
        assert_eq!(
            wm.modal_session,
            session_at_open + 1,
            "starting the save bumps the session"
        );
        for _ in 0..500 {
            wm.poll_welcome();
            if wm.welcome_save_rx.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(wm.welcome_save_rx.is_none(), "save worker reported");
        assert_eq!(
            wm.modal_session,
            session_at_open + 2,
            "the successful save bumps the session again"
        );
    }

    #[test]
    fn cut_is_consumed_when_the_clipboard_cannot_open() {
        // K4/L1b: egui deletes the selection before the cut text reaches
        // the clipboard. A cut is only pushed when the copy worker has
        // opened and is idle (`cut_ready`); while the first open runs —
        // and after it failed — the cut chord is consumed without
        // Event::Cut, so the field keeps its text. The next modal open
        // re-probes; once that open completes the cut works again.
        use std::sync::atomic::{AtomicUsize, Ordering};
        let opens = Arc::new(AtomicUsize::new(0));
        let factory: crate::clipboard::BackendFactory = {
            let opens = Arc::clone(&opens);
            Arc::new(move || {
                // The first two opens fail (the manual pre-warm and the
                // first panel open); the third succeeds.
                if opens.fetch_add(1, Ordering::SeqCst) < 2 {
                    Err(crate::clipboard::ClipboardError::Unavailable(
                        "no clipboard".to_string(),
                    ))
                } else {
                    Ok(Box::new(crate::clipboard::FakeClipboard::empty()))
                }
            })
        };
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.clipboard = crate::clipboard::ClipboardWorker::new(factory);
        wm.clipboard.prewarm_copy();
        // Wait for the first failed open: count the factory calls and poll
        // until the OpenFailed reply has retired the worker — cut_ready()
        // is false both while the open runs and after it failed.
        for _ in 0..500 {
            wm.poll_clipboard();
            if opens.load(Ordering::SeqCst) >= 1 && !wm.clipboard.has_live_worker() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(opens.load(Ordering::SeqCst), 1, "the first open ran");
        assert!(!wm.clipboard.has_live_worker(), "the failed open retires the worker");
        assert!(!wm.clipboard.cut_ready(), "the failed open keeps the cut chord consumed");

        // Opening a modal re-probes — and fails again (the second open).
        wm.open_settings_panel(Section::Display);
        for _ in 0..500 {
            wm.poll_clipboard();
            if opens.load(Ordering::SeqCst) >= 2 && !wm.clipboard.has_live_worker() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(opens.load(Ordering::SeqCst), 2, "the re-probe open ran");
        assert!(!wm.clipboard.cut_ready(), "the second failed open keeps the cut chord consumed");

        // The cut chord is consumed: no Event::Cut, so egui keeps the
        // selection. Its release closes the cycle.
        wm.pending_egui_events.clear();
        let shift = crate::input::ModifiersState::new(true, false, false, false);
        let del = winit::keyboard::Key::Named(winit::keyboard::NamedKey::Delete);
        wm.input_manager_mut().update_modifiers(shift);
        assert!(wm.route_panel_key(true, false, Some(KeyCode::Delete), Some(&del), None));
        assert!(wm.route_panel_key(false, false, Some(KeyCode::Delete), Some(&del), None));
        assert!(
            !wm.pending_egui_events
                .iter()
                .any(|e| matches!(e, egui::Event::Cut)),
            "the cut chord is consumed without Event::Cut: {:?}",
            wm.pending_egui_events
        );

        // The copy chord still passes (a copy deletes nothing).
        let ctrl = crate::input::ModifiersState::new(false, true, false, false);
        let c = winit::keyboard::Key::Character("c".into());
        wm.input_manager_mut().update_modifiers(ctrl);
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyC), Some(&c), Some("c")));
        assert!(wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Copy)));
        wm.route_panel_key(false, false, Some(KeyCode::KeyC), Some(&c), None);

        // Closing and reopening re-probes: the third open succeeds. The
        // cut chord only works again once that open has completed — wait
        // for `cut_ready()` instead of assuming the cut lands while the
        // open still runs.
        let close_action = wm.settings_panel.request_close();
        wm.apply_panel_action(close_action);
        wm.open_settings_panel(Section::Display);
        assert!(
            wait_cut_ready(&mut wm),
            "once the third open completes the cut is ready again"
        );
        wm.pending_egui_events.clear();
        wm.input_manager_mut().update_modifiers(shift);
        assert!(wm.route_panel_key(true, false, Some(KeyCode::Delete), Some(&del), None));
        assert!(
            wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Cut)),
            "after the re-probe the cut chord works again"
        );
    }

    // ---- Clipboard through the window (review K5) ----

    /// A WindowManager whose clipboard is a fake whose state the test can
    /// read and steer. `unblock`: a one-shot receiver that blocks the next
    /// read, like a stuck clipboard owner (D4).
    fn wm_with_spy_clipboard(
        contents: Option<String>,
        unblock: Option<std::sync::mpsc::Receiver<()>>,
    ) -> (WindowManager, Arc<std::sync::Mutex<crate::clipboard::FakeState>>) {
        let fake = crate::clipboard::FakeClipboard::new(contents, unblock);
        let state = fake.state();
        let factory: crate::clipboard::BackendFactory =
            Arc::new(move || Ok(Box::new(fake.clone())));
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.clipboard = crate::clipboard::ClipboardWorker::new(factory);
        (wm, state)
    }

    /// A Ctrl+<key> chord through route_panel_key, the way
    /// handle_keyboard_input calls it for a fresh press.
    fn chord_press(wm: &mut WindowManager, code: KeyCode, logical: &str) -> bool {
        let mods = crate::input::ModifiersState::new(false, true, false, false);
        wm.input_manager_mut().update_modifiers(mods);
        wm.route_panel_key(
            true,
            false,
            Some(code),
            Some(&winit::keyboard::Key::Character(logical.into())),
            Some(logical),
        )
    }

    /// Poll the clipboard worker until a cut is ready (bounded wait): the
    /// cut chord needs an opened, idle copy worker with nothing queued
    /// (L1b).
    fn wait_cut_ready(wm: &mut WindowManager) -> bool {
        for _ in 0..500 {
            wm.poll_clipboard();
            if wm.clipboard.cut_ready() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        wm.clipboard.cut_ready()
    }

    /// Poll until a paste event lands (bounded wait).
    fn wait_for_paste(wm: &mut WindowManager) -> bool {
        for _ in 0..500 {
            if wm.poll_clipboard() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        false
    }

    /// Poll the worker for a while, then report whether a paste event ever
    /// landed (the drop tests need the replies consumed, not just awaited).
    fn poll_for_a_while(wm: &mut WindowManager) {
        for _ in 0..500 {
            wm.poll_clipboard();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn has_paste_event(wm: &WindowManager) -> bool {
        wm.pending_egui_events
            .iter()
            .any(|e| matches!(e, egui::Event::Paste(_)))
    }

    #[test]
    fn paste_arrives_trimmed() {
        // D1/D2 through the window: a Ctrl+V chord drives route_panel_key ->
        // the paste slot -> poll_clipboard, and the event egui receives has
        // the trailing CR/LF removed.
        let (mut wm, _state) = wm_with_spy_clipboard(Some("host\r\n".to_string()), None);
        wm.open_settings_panel(Section::Sources);
        assert!(chord_press(&mut wm, KeyCode::KeyV, "v"));
        assert!(wait_for_paste(&mut wm), "the paste reply landed");
        let pasted = wm.pending_egui_events.iter().find_map(|e| match e {
            egui::Event::Paste(c) => Some(c.to_string()),
            _ => None,
        });
        assert_eq!(pasted.as_deref(), Some("host"), "the paste event carries the trimmed text");
    }

    #[test]
    fn empty_clipboard_gives_no_paste_event() {
        // D1 through the window: an empty clipboard gives no event.
        let (mut wm, _state) = wm_with_spy_clipboard(None, None);
        wm.open_settings_panel(Section::Sources);
        assert!(chord_press(&mut wm, KeyCode::KeyV, "v"));
        // The NoText reply is consumed; wait for the worker to be done by
        // giving it time, then assert nothing was pushed.
        poll_for_a_while(&mut wm);
        assert!(!has_paste_event(&wm), "an empty clipboard pastes nothing");
    }

    #[test]
    fn paste_dropped_after_close() {
        // D5 through the window: the panel closed while the paste was in
        // flight — the reply must not land.
        let (tx, rx) = std::sync::mpsc::channel();
        let (mut wm, _state) = wm_with_spy_clipboard(Some("host".to_string()), Some(rx));
        wm.open_settings_panel(Section::Sources);
        assert!(chord_press(&mut wm, KeyCode::KeyV, "v"));
        // Close while the read is stuck.
        let action = wm.settings_panel.request_close();
        wm.apply_panel_action(action);
        // Release the stuck read; the reply arrives with the old token.
        drop(tx);
        poll_for_a_while(&mut wm);
        assert!(!has_paste_event(&wm), "a paste after close is dropped");
    }

    #[test]
    fn paste_dropped_after_close_and_reopen() {
        // D5 through the window: closed and reopened — the session moved
        // twice; the reply is dropped even though a panel is open again.
        let (tx, rx) = std::sync::mpsc::channel();
        let (mut wm, _state) = wm_with_spy_clipboard(Some("host".to_string()), Some(rx));
        wm.open_settings_panel(Section::Sources);
        assert!(chord_press(&mut wm, KeyCode::KeyV, "v"));
        let action = wm.settings_panel.request_close();
        wm.apply_panel_action(action);
        wm.open_settings_panel(Section::Sources);
        drop(tx);
        poll_for_a_while(&mut wm);
        assert!(!has_paste_event(&wm), "a paste after close and reopen is dropped");
    }

    #[test]
    fn paste_dropped_after_focus_change() {
        // D5 through the window: the focused widget changed while the paste
        // was in flight.
        let (tx, rx) = std::sync::mpsc::channel();
        let (mut wm, _state) = wm_with_spy_clipboard(Some("host".to_string()), Some(rx));
        wm.open_settings_panel(Section::Sources);
        assert!(chord_press(&mut wm, KeyCode::KeyV, "v"));
        // egui focus moved to another widget (the render pass updates this
        // every frame from egui's memory).
        wm.focused_egui_id = Some(egui::Id::new("another-field"));
        drop(tx);
        poll_for_a_while(&mut wm);
        assert!(!has_paste_event(&wm), "a paste after a focus change is dropped");
    }

    #[test]
    fn paste_dropped_after_the_selected_source_is_removed() {
        // D5 + K3 through the window: row 0 is selected and a paste is
        // asked for; the source is removed — the working copy no longer
        // holds it — and the selection stays row 0. The reply must not
        // land; only the generation tells the two lists apart. (The panel's
        // own remove action is private to the panel module; replacing the
        // working copy here is what the remove does to it.)
        let (tx, rx) = std::sync::mpsc::channel();
        let (mut wm, _state) = wm_with_spy_clipboard(Some("host".to_string()), Some(rx));
        wm.set_app_config(two_source_config());
        wm.open_settings_panel(Section::Sources);
        wm.settings_panel.select_source(0);
        assert!(chord_press(&mut wm, KeyCode::KeyV, "v"));
        let mut single = two_source_config();
        single.devices.truncate(1);
        wm.settings_panel.reload_working(&single);
        assert_eq!(wm.settings_panel.selected_source(), 0, "the row number is the same");
        drop(tx);
        poll_for_a_while(&mut wm);
        assert!(
            !has_paste_event(&wm),
            "a paste whose source was removed is dropped"
        );
    }

    #[test]
    fn copy_and_cut_chords_give_events_and_consume_the_key() {
        // D3 through the window: the copy and cut chords push their egui
        // events and consume the key — the caller does not forward it, so
        // no key event reaches egui.
        let (mut wm, _state) = wm_with_spy_clipboard(Some("host".to_string()), None);
        wm.open_settings_panel(Section::Sources);
        wm.pending_egui_events.clear();

        assert!(chord_press(&mut wm, KeyCode::KeyC, "c"), "the chord consumed the press");
        assert!(
            wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Copy)),
            "Ctrl+C pushes Event::Copy"
        );
        // The release of the consumed chord is ours too.
        let mods = crate::input::ModifiersState::new(false, true, false, false);
        wm.input_manager_mut().update_modifiers(mods);
        assert!(wm.route_panel_key(
            false,
            false,
            Some(KeyCode::KeyC),
            Some(&winit::keyboard::Key::Character("c".into())),
            None
        ));

        wm.pending_egui_events.clear();
        // L1b: the cut chord only lands while the copy worker is opened
        // and idle; the panel open pre-warmed it — wait for that, then cut.
        assert!(wait_cut_ready(&mut wm), "the pre-warmed worker is ready for a cut");
        assert!(chord_press(&mut wm, KeyCode::KeyX, "x"), "the chord consumed the press");
        assert!(
            wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Cut)),
            "Ctrl+X pushes Event::Cut"
        );
    }

    #[test]
    fn cut_during_a_blocked_open_is_consumed_and_works_after_it() {
        // L1b: while the copy worker's open is blocked the cut chord is
        // consumed — no Event::Cut, so the field keeps its text. Once the
        // open completes and `cut_ready()` turns true, the next Ctrl+X
        // pushes Event::Cut.
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        // The closure must be Send + Sync: hold the receiver in a Mutex.
        let rx = std::sync::Mutex::new(Some(rx));
        let factory: crate::clipboard::BackendFactory = Arc::new(move || {
            // The open blocks until the test releases it.
            let blocker = rx.lock().expect("factory lock").take();
            if let Some(rx) = blocker {
                let _ = rx.recv();
            }
            Ok(Box::new(crate::clipboard::FakeClipboard::empty()))
        });
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.clipboard = crate::clipboard::ClipboardWorker::new(factory);
        wm.open_settings_panel(Section::Sources);
        // The open is blocked: the cut chord is consumed, no Event::Cut.
        wm.pending_egui_events.clear();
        let ctrl = crate::input::ModifiersState::new(false, true, false, false);
        let x = winit::keyboard::Key::Character("x".into());
        wm.input_manager_mut().update_modifiers(ctrl);
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyX), Some(&x), Some("x")));
        assert!(
            !wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Cut)),
            "a cut during the blocked open is consumed: {:?}",
            wm.pending_egui_events
        );
        // Release the factory; once the worker has opened, the cut works.
        drop(tx);
        assert!(wait_cut_ready(&mut wm), "the open completed: the cut is ready");
        wm.pending_egui_events.clear();
        wm.input_manager_mut().update_modifiers(ctrl);
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyX), Some(&x), Some("x")));
        assert!(
            wm.pending_egui_events.iter().any(|e| matches!(e, egui::Event::Cut)),
            "after the open the cut chord pushes Event::Cut"
        );
    }

    #[test]
    fn copy_text_output_reaches_the_clipboard_worker() {
        // K5: the extracted function — egui's CopyText output commands go
        // to the clipboard worker; the fake receives the text.
        let (mut wm, state) = wm_with_spy_clipboard(Some("old".to_string()), None);
        wm.apply_copy_commands(&[egui::OutputCommand::CopyText("secret".to_string())]);
        for _ in 0..500 {
            if state.lock().expect("fake lock").contents.as_deref() == Some("secret") {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            state.lock().expect("fake lock").contents.as_deref(),
            Some("secret"),
            "the CopyText command reached the clipboard"
        );
        // Drain the Set reply so nothing lingers.
        wm.poll_clipboard();
    }

    #[test]
    fn masked_password_field_copies_nothing() {
        // D3 through a real egui pass: a masked field never emits a
        // CopyText command, even when the app pushes Event::Copy (what
        // route_panel_key does for Ctrl+C) — egui's copy_if_not_password
        // guard. The plain field next to it does copy, proving the event
        // reaches the widget.
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(400.0, 160.0));
        let mut plain = "plain-text".to_string();
        let mut masked = "hunter2".to_string();
        let mut rects = (egui::Rect::NOTHING, egui::Rect::NOTHING);
        let mut t = 0.0f64;
        // Macros, not closures: the frames borrow `plain`, `masked`,
        // `rects` and `t` mutably, and nested closures over them do not
        // compile. Each expansion runs one egui frame.
        macro_rules! frame {
            ($events:expr) => {{
                t += 0.1;
                let raw = egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(t),
                    events: $events,
                    ..Default::default()
                };
                ctx.run_ui(raw, |ui| {
                    egui::CentralPanel::default().show(ui.ctx(), |ui| {
                        let r1 = egui::TextEdit::singleline(&mut plain)
                            .id(egui::Id::new("plain"))
                            .show(ui);
                        let r2 = egui::TextEdit::singleline(&mut masked)
                            .id(egui::Id::new("masked"))
                            .password(true)
                            .show(ui);
                        rects = (r1.response.rect, r2.response.rect);
                    });
                })
            }};
        }
        // Click to focus, Ctrl+A to select all, then the app's Ctrl+C chord
        // (Event::Copy) — and the output commands of that last frame.
        macro_rules! focus_select_copy {
            ($center:expr) => {{
                frame!(vec![egui::Event::PointerMoved($center)]);
                frame!(vec![egui::Event::PointerButton {
                    pos: $center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }]);
                frame!(vec![egui::Event::PointerButton {
                    pos: $center,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }]);
                frame!(vec![]);
                frame!(vec![egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers {
                        command: true,
                        ..egui::Modifiers::NONE
                    },
                }]);
                frame!(vec![egui::Event::Copy]).platform_output.commands
            }};
        }

        frame!(vec![]);
        let masked_center = rects.1.center();
        let masked_cmds = focus_select_copy!(masked_center);
        assert!(
            !masked_cmds
                .iter()
                .any(|c| matches!(c, egui::OutputCommand::CopyText(_))),
            "a masked field copies nothing: {masked_cmds:?}"
        );
        let plain_center = rects.0.center();
        let plain_cmds = focus_select_copy!(plain_center);
        assert!(
            plain_cmds
                .iter()
                .any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == "plain-text")),
            "the plain field next to it does copy: {plain_cmds:?}"
        );
    }

    #[test]
    fn welcome_screen_owns_keys_and_skip_closes_it() {
        let (mut wm, sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.show_welcome();
        assert!(wm.welcome_open() && wm.modal_open() && wm.list_open());
        sink.take();
        // Esc does not close the welcome screen; Ctrl+S is not a shortcut;
        // keys go to egui, never to local shortcuts or the KVM sink.
        assert!(wm.route_panel_key(true, false, Some(KeyCode::Escape), None, None));
        assert!(wm.welcome_open());
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyA), None, Some("a")));
        assert!(!wm.pending_egui_events.is_empty(), "keys reach egui text fields");
        assert_eq!(sink.take(), Vec::<Call>::new());
        // Start with nothing chosen does nothing.
        wm.apply_welcome_action(crate::welcome::WelcomeAction::Start);
        assert!(wm.welcome_save_rx.is_none());
        wm.apply_welcome_action(crate::welcome::WelcomeAction::Skip);
        assert!(!wm.welcome_open() && !wm.modal_open());
    }

    #[test]
    fn welcome_start_writes_first_config_and_requests_restart() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        let mut base = pouncelot_config::AppConfig::default();
        base.input.settings_key = "F11".to_string();
        wm.set_app_config(base);
        wm.set_config_path(path.clone(), Some(device_manager::fingerprint(&path)));
        wm.show_welcome();
        wm.welcome.remotes.push(crate::welcome::WelcomeRemote { kind: crate::welcome::WelcomeRemoteKind::GameStream, host: "192.168.1.20".to_string(), port: 47989 });
        wm.apply_welcome_action(crate::welcome::WelcomeAction::Start);
        assert!(wm.welcome.is_saving());
        // Skip is ignored while the first config is being written.
        wm.apply_welcome_action(crate::welcome::WelcomeAction::Skip);
        assert!(wm.welcome_open());
        for _ in 0..500 {
            wm.poll_welcome();
            if wm.welcome_save_rx.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(wm.welcome_save_rx.is_none(), "save worker reported");
        assert!(wm.welcome_open(), "the screen stays until the restart");
        let written = device_manager::load_config(path.to_str().expect("utf8")).expect("valid config written");
        assert_eq!(written.devices.len(), 1);
        assert_eq!(written.input.settings_key, "F11", "base settings kept");
        assert!(written.devices[0].gamestream.is_some());
        assert!(crate::config_save::restart_requested());
    }

    fn two_source_config() -> pouncelot_config::AppConfig {
        let mut cfg = pouncelot_config::AppConfig::default();
        cfg.devices = vec![
            pouncelot_config::ConfigDevice::with_defaults("A", "/dev/v4l/by-id/a"),
            pouncelot_config::ConfigDevice::with_defaults("B", "/dev/v4l/by-id/b"),
        ];
        cfg
    }

    /// Poll the save worker until it reports (bounded wait).
    fn wait_for_save(wm: &mut WindowManager) {
        for _ in 0..500 {
            wm.poll_save_result();
            if wm.save_rx.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("save worker did not report");
    }

    #[test]
    fn save_runs_on_worker_writes_file_and_reports_saved() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(two_source_config());
        wm.set_config_path(path.clone(), None);
        // The normal copy remembers the feed: its saves remap state.yaml
        // (a --source copy installs no saver and must not touch it).
        wm.set_state_saver(crate::state_saver::StateSaver::new(
            dir.path().join("state.yaml").to_string_lossy().into_owned(),
        ));
        wm.open_settings_panel(Section::Sources);
        wm.set_device_names(vec!["A".into(), "B".into()]);
        wm.settings_panel.working_mut().devices.swap(0, 1);
        wm.settings_panel.mark_edited();
        wm.active_feed = 1;

        wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
        assert!(wm.settings_panel.is_saving());
        wait_for_save(&mut wm);

        assert!(!wm.settings_panel.is_saving() && !wm.settings_panel.is_dirty());
        assert_eq!(wm.settings_panel.status(), Some(&Ok(())));
        // The reorder applies live: no restart is needed any more.
        assert!(!wm.settings_panel.restart_needed());
        assert_eq!(wm.settings_panel.apply_report().restart, Vec::<String>::new());
        assert_eq!(wm.settings_panel.apply_report().applied, vec!["Sources".to_string()]);
        // The runtime follows the saved order; active B moved from 1 to 0.
        assert_eq!(wm.device_names, vec!["B".to_string(), "A".to_string()]);
        assert_eq!(wm.active_feed(), 0);
        assert_eq!(wm.device_name, "B");
        assert_eq!(wm.full_config.devices[0].name, "B", "reopening shows the saved order");
        let loaded = device_manager::load_config(path.to_str().expect("utf8")).expect("load");
        assert_eq!(loaded.devices[0].name, "B");
        // Active feed B moved from 1 to 0: state.yaml follows.
        let state = dir.path().join("state.yaml");
        assert_eq!(device_manager::load_state(state.to_str().expect("utf8")), Some(0));
    }

    /// A config file on disk with a real fingerprint (the watcher's key).
    fn temp_config_file(dir: &tempfile::TempDir) -> (std::path::PathBuf, device_manager::ConfigFingerprint) {
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, "devices: []\n").expect("write config");
        let fp = device_manager::fingerprint(&path);
        (path, fp)
    }

    #[test]
    fn config_changed_on_disk_applies_hotkey_live() {
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        let mut cfg = pouncelot_config::AppConfig::default();
        cfg.input.settings_key = "F12".to_string();
        wm.set_app_config(cfg.clone());
        wm.running_config = cfg.clone();
        wm.full_config = cfg.clone();
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (path, fp) = temp_config_file(&dir);

        cfg.input.settings_key = "F7".to_string();
        wm.on_config_changed_on_disk(cfg, fp);

        // The hotkey applied live, exactly like a successful own save.
        assert_eq!(wm.settings_key_hint, "F7");
        assert_eq!(wm.full_config.input.settings_key, "F7");
        // The window now knows the new file: the watcher ignores its events.
        let snap = wm.current_snapshot().expect("snapshot recorded");
        assert!(!device_manager::changed_since(&path, &snap));
    }

    #[test]
    fn config_changed_on_disk_dirty_panel_keeps_edits_and_asks() {
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        let cfg = two_source_config();
        wm.set_app_config(cfg.clone());
        wm.running_config = cfg.clone();
        wm.full_config = cfg.clone();
        wm.open_settings_panel(Section::Sources);
        wm.set_device_names(vec!["A".into(), "B".into()]);
        wm.settings_panel.working_mut().devices[0].name = "mine".to_string();
        wm.settings_panel.mark_edited();
        assert!(wm.settings_panel.is_dirty());
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (_path, fp) = temp_config_file(&dir);

        let mut changed = cfg.clone();
        changed.input.settings_key = "F7".to_string();
        wm.on_config_changed_on_disk(changed, fp);

        // The edits stay and the prompt shows; the rest applied anyway.
        assert!(wm.settings_panel.is_external_prompt());
        assert_eq!(wm.settings_panel.working().devices[0].name, "mine");
        assert_eq!(wm.full_config.input.settings_key, "F7");
        // "Keep editing" dismisses the prompt and keeps the edits.
        wm.settings_panel.resolve_external(false);
        assert!(!wm.settings_panel.is_external_prompt());
        assert_eq!(wm.settings_panel.working().devices[0].name, "mine");
        assert!(wm.settings_panel.is_dirty());
    }

    #[test]
    fn config_changed_on_disk_clean_panel_reloads() {
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        let cfg = two_source_config();
        wm.set_app_config(cfg.clone());
        wm.running_config = cfg.clone();
        wm.full_config = cfg.clone();
        wm.open_settings_panel(Section::Sources);
        wm.set_device_names(vec!["A".into(), "B".into()]);
        assert!(!wm.settings_panel.is_dirty());
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (_path, fp) = temp_config_file(&dir);

        let mut changed = cfg.clone();
        changed.devices[0].name = "theirs".to_string();
        wm.on_config_changed_on_disk(changed, fp);

        // A clean panel adopts the new config without asking.
        assert!(!wm.settings_panel.is_external_prompt());
        assert!(!wm.settings_panel.is_dirty());
        assert_eq!(wm.settings_panel.working().devices[0].name, "theirs");
        assert_eq!(wm.full_config.devices[0].name, "theirs");
    }

    #[test]
    fn config_changed_on_disk_is_ignored_while_welcome_is_open() {
        // Ticket 12 review: while the welcome screen is open the watcher
        // cannot tell the welcome flow's own save from another window's edit,
        // and the welcome flow reports its own outcome — an external change
        // must be ignored entirely: no apply, no snapshot update.
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        let cfg = two_source_config();
        wm.set_app_config(cfg.clone());
        wm.running_config = cfg.clone();
        wm.full_config = cfg.clone();
        wm.show_welcome();
        assert!(wm.welcome_open());
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (path, fp) = temp_config_file(&dir);
        wm.set_config_path(path, Some(fp.clone()));

        // A different fingerprint than the known one, so only the welcome
        // guard can catch this event.
        let other_path = dir.path().join("other.yaml");
        std::fs::write(&other_path, "devices:\n  - name: theirs\n").expect("write other");
        let other_fp = device_manager::fingerprint(&other_path);

        let mut changed = cfg.clone();
        changed.devices[0].name = "theirs".to_string();
        wm.on_config_changed_on_disk(changed, other_fp);

        assert_eq!(wm.full_config.devices[0].name, "A", "nothing is applied");
        assert_eq!(wm.current_snapshot(), Some(fp), "the snapshot is not updated");
    }

    #[test]
    fn config_changed_on_disk_matching_the_known_fingerprint_is_ignored() {
        // Ticket 12 review: own-save race. The save worker records the new
        // fingerprint in the shared slot on its own thread, but the watcher
        // event may already be in flight. An event whose fingerprint equals
        // the snapshot this window knows is our own save (or a duplicate
        // event), not an external change — ignore it.
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        let cfg = two_source_config();
        wm.set_app_config(cfg.clone());
        wm.running_config = cfg.clone();
        wm.full_config = cfg.clone();
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (path, fp) = temp_config_file(&dir);
        wm.set_config_path(path, Some(fp.clone()));

        let mut changed = cfg.clone();
        changed.devices[0].name = "theirs".to_string();
        wm.on_config_changed_on_disk(changed, fp);

        assert_eq!(wm.full_config.devices[0].name, "A", "our own save is not re-applied");
    }

    #[test]
    fn second_save_before_restart_remaps_against_the_running_order() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        let mut cfg = two_source_config();
        cfg.devices.push(pouncelot_config::ConfigDevice::with_defaults("C", "/dev/v4l/by-id/c"));
        wm.set_app_config(cfg);
        wm.set_config_path(path.clone(), None);
        wm.set_device_names(vec!["A".into(), "B".into(), "C".into()]);
        wm.active_feed = 2; // running on C
        let state = dir.path().join("state.yaml");
        let stored = || device_manager::load_state(state.to_str().expect("utf8"));
        // The normal copy remembers the feed: its saves remap state.yaml.
        wm.set_state_saver(crate::state_saver::StateSaver::new(
            state.to_string_lossy().into_owned(),
        ));

        // First save: C, A, B.
        wm.open_settings_panel(Section::Sources);
        wm.settings_panel.working_mut().devices.rotate_right(1);
        wm.settings_panel.mark_edited();
        wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
        wait_for_save(&mut wm);
        assert_eq!(stored(), Some(0));
        assert_eq!(wm.full_config.devices[0].name, "C");

        // Second save before restart: B, C, A. Still running on C.
        wm.settings_panel.working_mut().devices.rotate_right(1);
        wm.settings_panel.mark_edited();
        let names: Vec<_> = wm.settings_panel.working().devices.iter().map(|d| d.name.clone()).collect();
        assert_eq!(names, ["B", "C", "A"].map(String::from), "setup: C is in the middle");
        wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
        wait_for_save(&mut wm);
        assert_eq!(stored(), Some(1), "state.yaml points at the running source C");
        assert_eq!(wm.full_config.devices[1].name, "C");
    }

    #[test]
    fn save_from_a_window_without_a_state_saver_does_not_write_state_yaml() {
        // Ticket 11 review: a --source copy installs no StateSaver, and its
        // settings save must not clobber the state.yaml the normal copy
        // remembers.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let state = dir.path().join("state.yaml");
        std::fs::write(&state, "active_feed: 1\n").expect("seed state");
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(two_source_config());
        wm.set_config_path(path, None);
        wm.open_settings_panel(Section::Sources);
        wm.set_device_names(vec!["A".into(), "B".into()]);
        wm.settings_panel.working_mut().devices.swap(0, 1);
        wm.settings_panel.mark_edited();
        wm.active_feed = 1;

        wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
        wait_for_save(&mut wm);

        assert_eq!(wm.settings_panel.status(), Some(&Ok(())));
        assert_eq!(
            device_manager::load_state(state.to_str().expect("utf8")),
            Some(1),
            "a --source copy's save must not remap the remembered feed"
        );
    }

    fn wm_running(cfg: pouncelot_config::AppConfig) -> WindowManager {
        let mut wm = wm_with_devices(cfg.devices.len());
        wm.set_app_config(cfg);
        wm
    }

    fn saved_with(edit: impl FnOnce(&mut pouncelot_config::AppConfig)) -> pouncelot_config::AppConfig {
        let mut cfg = two_source_config();
        edit(&mut cfg);
        cfg
    }

    fn key(code: KeyCode) -> Option<crate::input::ParsedKey> {
        Some(crate::input::ParsedKey { code, required_modifier: None })
    }

    fn pause_for_debounce() {
        std::thread::sleep(Duration::from_millis(60));
    }

    #[test]
    fn live_apply_hotkeys_replace_menu_keys_settings_key_and_hints() {
        let mut wm = wm_running(two_source_config());
        assert_eq!(wm.menu_keys.feeds, key(KeyCode::F2));
        let report = wm.apply_saved_config(&saved_with(|c| {
            c.input.feed_menu_key = "F4".into();
            c.input.app_menu_key = "F5".into();
            c.input.settings_key = "F6".into();
        }));
        assert_eq!(report.applied, vec!["hotkeys".to_string()]);
        assert!(report.restart.is_empty());
        assert_eq!(wm.menu_keys.feeds, key(KeyCode::F4));
        assert_eq!(wm.menu_keys.apps, key(KeyCode::F5));
        assert_eq!(wm.settings_key, key(KeyCode::F6));
        assert_eq!(
            (wm.feed_menu_key_hint.as_str(), wm.app_menu_key_hint.as_str(), wm.settings_key_hint.as_str()),
            ("F4", "F5", "F6")
        );
        assert!(wm.list_sections_dirty);
    }

    #[test]
    fn live_apply_unparseable_settings_key_disables_the_hotkey_without_panicking() {
        let mut wm = wm_running(two_source_config());
        wm.apply_saved_config(&saved_with(|c| c.input.settings_key = "NotAKey".into()));
        assert_eq!(wm.settings_key, None);
    }

    #[test]
    fn live_apply_input_routing_reaches_the_input_manager() {
        let mods = crate::input::ModifiersState::default();
        let mut wm = wm_running(two_source_config());
        assert_eq!(wm.input_manager.process_key(KeyCode::Tab, mods, None), Some(crate::input::InputEvent::CycleNext));

        let report = wm.apply_saved_config(&saved_with(|c| {
            c.input.cycling.next_key = "F9".into();
            c.input.numeric_keys.mapping.insert("x".into(), 3);
            c.input.edge_detection.sensitivity = 50;
        }));
        assert_eq!(report.applied, vec!["input routing".to_string()]);

        pause_for_debounce();
        assert_eq!(wm.input_manager.process_key(KeyCode::F9, mods, None), Some(crate::input::InputEvent::CycleNext));
        pause_for_debounce();
        assert_eq!(wm.input_manager.process_key(KeyCode::Tab, mods, None), None, "old cycling key released");
        pause_for_debounce();
        assert_eq!(
            wm.input_manager.process_key(KeyCode::KeyX, mods, Some("x")),
            Some(crate::input::InputEvent::FeedSwitch(3))
        );
        // Edge width 50: x = 40 is inside the left edge zone (default 20 is not).
        wm.input_manager.process_mouse_motion(40.0, 500.0, 1000.0, 1000.0);
        assert!(wm.input_manager.active_edges().contains(&Edge::Left));
    }

    #[test]
    fn live_apply_input_config_keeps_modifiers_and_active_edges() {
        let mut wm = wm_running(two_source_config());
        wm.input_manager.update_modifiers(crate::input::ModifiersState::new(true, false, false, false));
        wm.input_manager.process_mouse_motion(10.0, 500.0, 1000.0, 1000.0);
        assert!(wm.input_manager.active_edges().contains(&Edge::Left));
        wm.apply_saved_config(&saved_with(|c| c.input.edge_detection.sensitivity = 30));
        assert!(wm.input_manager.modifiers().shift_key());
        assert!(wm.input_manager.active_edges().contains(&Edge::Left));
    }

    #[test]
    fn live_apply_cursor_dot_flags() {
        let mut wm = wm_running(two_source_config());
        assert!(wm.cursor_dot.enabled && wm.cursor_dot.enabled_in_kvm);
        let report = wm.apply_saved_config(&saved_with(|c| c.input.cursor_dot = false));
        assert_eq!(report.applied, vec!["cursor dot".to_string()]);
        assert!(!wm.cursor_dot.enabled && wm.cursor_dot.enabled_in_kvm);
        wm.apply_saved_config(&saved_with(|c| {
            c.input.cursor_dot = false;
            c.input.cursor_dot_in_kvm = false;
        }));
        assert!(!wm.cursor_dot.enabled_in_kvm);
    }

    #[test]
    fn live_apply_screenshot_directory() {
        let mut wm = wm_running(two_source_config());
        assert_eq!(wm.config.screenshot_directory, None);
        let report = wm.apply_saved_config(&saved_with(|c| c.window.screenshot_directory = Some("/tmp/shots".into())));
        assert_eq!(report.applied, vec!["screenshot folder".to_string()]);
        assert_eq!(wm.config.screenshot_directory.as_deref(), Some("/tmp/shots"));
        // Cleared again.
        wm.apply_saved_config(&two_source_config());
        assert_eq!(wm.config.screenshot_directory, None);
    }

    #[test]
    fn live_apply_toggle_window_of_the_first_source() {
        let mut running = two_source_config();
        running.devices[0].kvm = Some(pouncelot_config::KvmConfig::default());
        let mut wm = wm_running(running.clone());
        let mut saved = running.clone();
        saved.devices[0].kvm.as_mut().unwrap().toggle_window = 2.5;
        let report = wm.apply_saved_config(&saved);
        assert_eq!(report.applied, vec!["Right Ctrl press window".to_string()]);
        assert_eq!(wm.gesture_detector.window_duration(), Duration::from_secs_f64(2.5));
        // Source 2 gains a KVM block with its own window.
        saved.devices[1].kvm = Some(pouncelot_config::KvmConfig { toggle_window: 9.0, ..Default::default() });
        let report = wm.apply_saved_config(&saved);
        // Adding a KVM block to source 2 is a port change (restart), not a toggle change.
        assert_eq!(wm.gesture_detector.window_duration(), Duration::from_secs_f64(2.5));
        assert_eq!(report.restart, vec!["Serial port of \"B\"".to_string()]);
    }

    #[test]
    fn live_apply_color_settings_rebuild_the_per_source_tables() {
        let mut wm = wm_running(two_source_config());
        wm.set_device_matrices(vec![device_manager::YuvColorMatrix::Bt601; 2]);
        wm.set_device_ranges(vec![device_manager::YuvColorRange::Full; 2]);
        let report = wm.apply_saved_config(&saved_with(|c| {
            c.devices[1].yuv_color_matrix = device_manager::YuvColorMatrix::Bt709;
            c.devices[1].yuv_color_range = device_manager::YuvColorRange::Limited;
        }));
        assert_eq!(report.applied, vec!["colour settings".to_string()]);
        assert!(report.restart.is_empty());
        assert_eq!(wm.device_matrices, vec![device_manager::YuvColorMatrix::Bt601, device_manager::YuvColorMatrix::Bt709]);
        assert_eq!(wm.device_ranges, vec![device_manager::YuvColorRange::Full, device_manager::YuvColorRange::Limited]);
    }

    #[test]
    fn live_apply_gamestream_source_colours_stay_forced() {
        let mut cfg = two_source_config();
        cfg.devices[1].by_id.clear();
        cfg.devices[1].gamestream = Some(pouncelot_config::GameStreamConfig { host: "h".into(), ..Default::default() });
        let mut wm = wm_running(cfg.clone());
        let mut saved = cfg;
        saved.devices[0].yuv_color_matrix = device_manager::YuvColorMatrix::Bt709;
        wm.apply_saved_config(&saved);
        assert_eq!(wm.device_matrices[1], device_manager::YuvColorMatrix::Bt709);
        assert_eq!(wm.device_ranges[1], device_manager::YuvColorRange::Limited);
    }

    #[test]
    fn live_apply_reports_restart_reasons_and_keeps_running_baseline() {
        let mut wm = wm_running(two_source_config());
        let report = wm.apply_saved_config(&saved_with(|c| {
            c.window.width = 800;
            c.input.feed_menu_key = "F4".into();
        }));
        assert_eq!(report.applied, vec!["hotkeys".to_string()]);
        assert_eq!(report.restart, vec!["window settings".to_string()]);
        // A later hotkey-only save still reports the pending window change.
        let report = wm.apply_saved_config(&saved_with(|c| {
            c.window.width = 800;
            c.input.feed_menu_key = "F7".into();
        }));
        assert_eq!(report.restart, vec!["window settings".to_string()]);
        assert_eq!(wm.menu_keys.feeds, key(KeyCode::F7));
        assert_eq!(wm.running_config.window.width, two_source_config().window.width);
    }

    #[test]
    fn live_apply_source_changes_apply_live() {
        let mut wm = wm_running(two_source_config());
        wm.set_device_names(vec!["A".into(), "B".into()]);
        wm.active_feed = 1;
        let report = wm.apply_saved_config(&saved_with(|c| {
            c.devices.reverse();
            c.devices.push(pouncelot_config::ConfigDevice::with_defaults("C", "/dev/v4l/by-id/c"));
        }));
        // The reorder applies live; only the new source's audio needs a
        // restart until the live path opens audio. The colour settings are
        // listed too: the per-source colour list changed length with the
        // new source (apply_sources rebuilds it again anyway).
        assert_eq!(report.restart, vec!["audio for new source \"C\"".to_string()]);
        assert_eq!(report.applied, vec!["colour settings".to_string(), "Sources".to_string()]);
        // The runtime follows the saved list: names, count, active by name.
        assert_eq!(wm.device_names, vec!["B".to_string(), "A".to_string(), "C".to_string()]);
        assert_eq!(wm.device_count, 3);
        // Active was B (index 1); B is now at index 0 and stays active.
        assert_eq!(wm.active_feed, 0);
        assert_eq!(wm.device_name, "B");
        // The merged baseline is the new list.
        let names: Vec<_> = wm.running_config.devices.iter().map(|d| d.name.clone()).collect();
        assert_eq!(names, vec!["B", "A", "C"]);
    }

    #[test]
    fn live_source_reorder_follows_active_by_name_and_notifies_capture() {
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(two_source_config());
        wm.set_device_names(vec!["A".into(), "B".into()]);
        wm.active_feed = 1; // running on B
        let (tx, rx) = crossbeam::channel::unbounded();
        wm.set_feed_switch_tx(tx);

        let report = wm.apply_saved_config(&saved_with(|c| c.devices.reverse()));

        assert_eq!(report.restart, Vec::<String>::new());
        assert_eq!(wm.active_feed(), 0, "active source B moved to index 0");
        assert_eq!(wm.device_name, "B");
        assert_eq!(wm.device_count, 2);
        match rx.try_recv() {
            Ok(crate::live_apply::CaptureCommand::ApplySources { epoch, devices, active }) => {
                assert_eq!(epoch, 1);
                let names: Vec<_> = devices.iter().map(|d| d.name.as_str()).collect();
                assert_eq!(names, ["B", "A"]);
                assert_eq!(active, Some(0));
            }
            other => panic!("expected ApplySources, got {other:?}"),
        }
    }

    #[test]
    fn live_source_removal_of_the_active_source_disarms_panel_resume() {
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(two_source_config());
        wm.set_device_names(vec!["A".into(), "B".into()]);
        wm.active_feed = 1; // running on B
        wm.panel_resume_kvm = true;
        wm.set_app_list(true, vec![crate::app_menu::AppMenuItem { app_id: 1, title: "Desktop".into() }], Some("Desktop".into()));
        let (tx, rx) = crossbeam::channel::unbounded();
        wm.set_feed_switch_tx(tx);

        let report = wm.apply_saved_config(&saved_with(|c| c.devices.retain(|d| d.name != "B")));
        assert!(!wm.app_menu.feed_active, "the removed host's app menu is cleared");
        assert_eq!(wm.app_menu.current, None);

        assert_eq!(report.restart, Vec::<String>::new());
        assert_eq!(wm.active_feed(), 0, "active falls back to feed 0");
        assert_eq!(wm.device_name, "A");
        assert!(!wm.panel_resume_kvm, "closing the panel must not re-enable KVM on a different PC");
        match rx.try_recv() {
            Ok(crate::live_apply::CaptureCommand::ApplySources { devices, active, .. }) => {
                let names: Vec<_> = devices.iter().map(|d| d.name.as_str()).collect();
                assert_eq!(names, ["A"]);
                assert_eq!(active, Some(0));
            }
            other => panic!("expected ApplySources, got {other:?}"),
        }
    }

    #[test]
    fn live_source_removal_of_all_clears_the_list() {
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(two_source_config());
        wm.set_device_names(vec!["A".into(), "B".into()]);
        wm.active_feed = 1;
        wm.last_frame = Some((1, 1, vec![0], vec![0]));
        let (tx, rx) = crossbeam::channel::unbounded();
        wm.set_feed_switch_tx(tx);

        let report = wm.apply_saved_config(&saved_with(|c| c.devices.clear()));

        assert_eq!(report.restart, Vec::<String>::new());
        assert_eq!(wm.device_count, 0);
        assert!(wm.last_frame.is_none(), "no frame survives the last source leaving");
        assert!(!wm.panel_resume_kvm);
        match rx.try_recv() {
            Ok(crate::live_apply::CaptureCommand::ApplySources { devices, active, .. }) => {
                assert!(devices.is_empty());
                assert_eq!(active, None);
            }
            other => panic!("expected ApplySources, got {other:?}"),
        }
    }

    #[test]
    fn pending_apply_sources_is_retried_from_the_event_loop() {
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(two_source_config());
        wm.set_device_names(vec!["A".into(), "B".into()]);
        // Bounded channel pre-filled: the apply cannot be sent right away.
        let (tx, rx) = crossbeam::channel::bounded(1);
        tx.try_send(crate::live_apply::CaptureCommand::Switch { feed: 0, seq: 0 }).expect("fill");
        wm.set_feed_switch_tx(tx);

        wm.apply_saved_config(&saved_with(|c| c.devices.reverse()));

        // The apply is kept pending, not dropped.
        assert!(matches!(
            wm.pending_capture_apply,
            Some(crate::live_apply::CaptureCommand::ApplySources { .. })
        ));
        // The older queued command is still first; the apply waits behind it.
        assert!(matches!(
            rx.try_recv(),
            Ok(crate::live_apply::CaptureCommand::Switch { feed: 0, .. })
        ));

        // The about_to_wait retry delivers it once the channel has room.
        wm.retry_pending_capture_apply();
        assert!(wm.pending_capture_apply.is_none());
        match rx.try_recv() {
            Ok(crate::live_apply::CaptureCommand::ApplySources { epoch, devices, active }) => {
                assert_eq!(epoch, 1);
                let names: Vec<_> = devices.iter().map(|d| d.name.as_str()).collect();
                assert_eq!(names, ["B", "A"]);
                assert_eq!(active, Some(1));
            }
            other => panic!("expected ApplySources, got {other:?}"),
        }
    }

    #[test]
    fn switch_feed_folds_into_a_pending_apply_instead_of_overtaking() {
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(two_source_config());
        wm.set_device_names(vec!["A".into(), "B".into()]);
        let (tx, rx) = crossbeam::channel::bounded(1);
        tx.try_send(crate::live_apply::CaptureCommand::Switch { feed: 0, seq: 0 }).expect("fill");
        wm.set_feed_switch_tx(tx);

        wm.apply_saved_config(&saved_with(|c| c.devices.reverse()));
        assert!(wm.pending_capture_apply.is_some());

        // Switch to feed 2 (index 1): the pending apply must not be overtaken;
        // the switch folds into its active index instead.
        wm.switch_feed(2);
        assert!(wm.pending_capture_apply.is_some(), "still pending");
        assert!(matches!(
            rx.try_recv(),
            Ok(crate::live_apply::CaptureCommand::Switch { feed: 0, .. })
        ));
        wm.retry_pending_capture_apply();
        match rx.try_recv() {
            Ok(crate::live_apply::CaptureCommand::ApplySources { active, .. }) => {
                assert_eq!(active, Some(1), "the switch folded into the pending apply");
            }
            other => panic!("expected ApplySources, got {other:?}"),
        }
        assert_eq!(wm.active_feed(), 1);
    }

    #[test]
    fn hotkey_only_save_applies_without_a_restart_prompt() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(two_source_config());
        wm.set_config_path(path.clone(), None);
        wm.open_settings_panel(Section::Sources);
        wm.settings_panel.working_mut().input.feed_menu_key = "F4".into();
        wm.settings_panel.mark_edited();
        wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
        wait_for_save(&mut wm);
        assert_eq!(wm.settings_panel.status(), Some(&Ok(())));
        assert!(!wm.settings_panel.restart_needed());
        assert_eq!(wm.settings_panel.apply_report().applied, vec!["hotkeys".to_string()]);
        assert_eq!(wm.menu_keys.feeds, key(KeyCode::F4), "live without restart");
    }

    #[test]
    fn window_save_lists_its_reason_and_a_later_hotkey_save_keeps_it() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(two_source_config());
        wm.set_config_path(path.clone(), None);
        wm.open_settings_panel(Section::Sources);

        wm.settings_panel.working_mut().window.width = 800;
        wm.settings_panel.mark_edited();
        wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
        wait_for_save(&mut wm);
        assert!(wm.settings_panel.restart_needed());
        assert_eq!(wm.settings_panel.apply_report().restart, vec!["window settings".to_string()]);

        wm.settings_panel.working_mut().input.feed_menu_key = "F4".into();
        wm.settings_panel.mark_edited();
        wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
        wait_for_save(&mut wm);
        assert_eq!(wm.settings_panel.apply_report().restart, vec!["window settings".to_string()]);
        assert_eq!(wm.settings_panel.apply_report().applied, vec!["hotkeys".to_string()]);
        assert_eq!(wm.menu_keys.feeds, key(KeyCode::F4));
    }

    #[test]
    fn save_with_validation_errors_never_starts_a_worker() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(two_source_config());
        wm.set_config_path(path.clone(), None);
        wm.open_settings_panel(Section::Sources);
        wm.settings_panel.working_mut().devices[0].name.clear();
        wm.settings_panel.mark_edited();
        wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
        assert!(wm.save_rx.is_none());
        assert!(matches!(wm.settings_panel.status(), Some(Err(_))));
        assert!(!path.exists());
    }

    #[test]
    fn external_edit_prompts_then_overwrite_saves() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, "devices: []\n").expect("write");
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.set_app_config(two_source_config());
        wm.set_config_path(path.clone(), Some(device_manager::fingerprint(&path)));
        wm.open_settings_panel(Section::Sources);
        std::fs::write(&path, "devices: []\n# hand edit\n").expect("edit");
        wm.settings_panel.working_mut().devices[0].enabled = false;
        wm.settings_panel.mark_edited();

        wm.apply_panel_action(crate::settings_panel::PanelAction::SaveRequested);
        wait_for_save(&mut wm);
        assert!(wm.settings_panel.is_conflict());
        assert!(wm.settings_panel.is_dirty());
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "devices: []\n# hand edit\n");

        let action = wm.settings_panel.resolve_conflict(true);
        assert_eq!(action, crate::settings_panel::PanelAction::SaveOverwriteRequested);
        wm.apply_panel_action(action);
        wait_for_save(&mut wm);
        assert_eq!(wm.settings_panel.status(), Some(&Ok(())));
        let loaded = device_manager::load_config(path.to_str().expect("utf8")).expect("load");
        assert!(!loaded.devices[0].enabled);
    }

    #[test]
    fn feeds_list_ends_with_the_add_sources_row_that_opens_settings() {
        use crate::feed_menu::{FeedInfo, FeedKind, ListAction, ListKind, ADD_SOURCES_LABEL};

        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        let feeds = ["A", "B"]
            .iter()
            .map(|n| FeedInfo { name: n.to_string(), kind: FeedKind::Capture })
            .collect();
        let (tx, rx) = crossbeam::channel::unbounded();
        wm.set_feeds(feeds, tx, rx);

        assert!(wm.apply_list_action(ListAction::Open(ListKind::Feeds)));
        let last = wm.list_sections_cache.last().and_then(|s| s.rows.last());
        assert_eq!(last.map(|r| r.label.as_str()), Some(ADD_SOURCES_LABEL));

        // Select the last row (A, B, add-sources) and pick it.
        assert!(wm.apply_list_action(ListAction::Move(-1)));
        assert!(wm.apply_list_action(ListAction::Pick));
        assert!(!wm.list_menu.is_open());
        assert!(wm.settings_panel_open());
        assert_eq!(wm.settings_panel.section(), Section::Sources);
    }

    #[test]
    fn feeds_list_with_no_feeds_still_offers_add_sources() {
        use crate::feed_menu::{ListAction, ListKind};
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = false;
        assert!(wm.apply_list_action(ListAction::Open(ListKind::Feeds)));
        assert!(wm.apply_list_action(ListAction::Pick));
        assert!(wm.settings_panel_open());
    }

    // ---- Plan E4: open settings while a feed waits for a password ----

    /// A WindowManager whose overlay carries `status`, with `cfg` as both
    /// the running and the full config, and KVM `kvm_active`.
    fn wm_with_status(
        cfg: pouncelot_config::AppConfig,
        status: NetworkFeedStatus,
        kvm_active: bool,
    ) -> WindowManager {
        let (mut wm, _sink) = wm_with_fake_sink();
        wm.kvm_active = kvm_active;
        wm.set_app_config(cfg);
        wm.overlay = Some(crate::overlay::Overlay::default());
        wm.set_network_status(Some(status));
        wm
    }

    /// Two sources, the first disabled: the runtime (enabled) list is
    /// ["Waiting"], so active feed 0 is the second row of the full config.
    fn cfg_with_disabled_source_before() -> pouncelot_config::AppConfig {
        let mut cfg = pouncelot_config::AppConfig::default();
        cfg.devices = vec![
            pouncelot_config::ConfigDevice::with_defaults("Old", "/dev/v4l/by-id/old"),
            pouncelot_config::ConfigDevice::with_defaults("Waiting", "/dev/v4l/by-id/wait"),
        ];
        cfg.devices[0].enabled = false;
        cfg.devices[1].id = Some("wait-1".to_string());
        cfg
    }

    #[test]
    fn open_settings_panel_selects_the_waiting_source() {
        // Plan E4: the user came to enter the password, so the panel opens
        // on the source that needs it — found by id, with a disabled
        // source before it in the list.
        let mut wm = wm_with_status(
            cfg_with_disabled_source_before(),
            NetworkFeedStatus::PasswordNeeded,
            false,
        );
        wm.active_feed = 0;
        wm.open_settings_panel(crate::settings_panel::Section::Sources);
        assert_eq!(wm.settings_panel.selected_source(), 1);
    }

    #[test]
    fn open_settings_panel_selects_the_waiting_source_without_ids() {
        // Plan E4: old configs carry no ids — the lookup falls back to
        // the name (`saved_source_is_current` would refuse an idless
        // source, so it is deliberately not used).
        let mut cfg = cfg_with_disabled_source_before();
        cfg.devices[1].id = None;
        let mut wm = wm_with_status(cfg, NetworkFeedStatus::PasswordNeeded, false);
        wm.active_feed = 0;
        wm.open_settings_panel(crate::settings_panel::Section::Sources);
        assert_eq!(wm.settings_panel.selected_source(), 1);
    }

    // --- R4: the id pass runs before the name pass ----------------------

    /// The exact list from the review: a disabled source with the same
    /// name and no id, listed first, used to win the selection over the
    /// id match behind it.
    #[test]
    fn open_settings_panel_prefers_the_id_match_over_an_earlier_namesake() {
        let mut cfg = pouncelot_config::AppConfig::default();
        cfg.devices = vec![
            pouncelot_config::ConfigDevice::with_defaults("Waiting", "/dev/v4l/by-id/stale"),
            pouncelot_config::ConfigDevice::with_defaults("Waiting", "/dev/v4l/by-id/wait"),
        ];
        cfg.devices[0].enabled = false; // the disabled namesake carries no id
        cfg.devices[1].id = Some("wait-1".to_string());
        let mut wm = wm_with_status(cfg, NetworkFeedStatus::PasswordNeeded, false);
        wm.active_feed = 0;
        wm.open_settings_panel(crate::settings_panel::Section::Sources);
        assert_eq!(
            wm.settings_panel.selected_source(),
            1,
            "the id match must win over an earlier same-named row"
        );
    }

    /// Names differ but the ids match: the id pass still finds the row —
    /// a source renamed in the config selects by its id.
    #[test]
    fn open_settings_panel_matches_by_id_when_the_names_differ() {
        let mut cfg = pouncelot_config::AppConfig::default();
        cfg.devices = vec![
            pouncelot_config::ConfigDevice::with_defaults("Waiting", "/dev/v4l/by-id/wait"),
            pouncelot_config::ConfigDevice::with_defaults("Other", "/dev/v4l/by-id/other"),
        ];
        cfg.devices[0].id = Some("wait-1".to_string());
        cfg.devices[1].id = Some("other-1".to_string());
        let mut wm = wm_with_status(cfg, NetworkFeedStatus::PasswordNeeded, false);
        // The running config still carries the old name for the same id.
        wm.running_config.devices[0].name = "Old name".to_string();
        wm.active_feed = 0;
        wm.open_settings_panel(crate::settings_panel::Section::Sources);
        assert_eq!(wm.settings_panel.selected_source(), 0);
    }

    /// No ids anywhere: the name pass takes an enabled row over a
    /// disabled namesake listed earlier.
    #[test]
    fn open_settings_panel_prefers_an_enabled_row_when_matching_by_name() {
        let mut cfg = pouncelot_config::AppConfig::default();
        cfg.devices = vec![
            pouncelot_config::ConfigDevice::with_defaults("Waiting", "/dev/v4l/by-id/stale"),
            pouncelot_config::ConfigDevice::with_defaults("Waiting", "/dev/v4l/by-id/wait"),
        ];
        cfg.devices[0].enabled = false; // both rows stay idless
        let mut wm = wm_with_status(cfg, NetworkFeedStatus::PasswordNeeded, false);
        wm.active_feed = 0;
        wm.open_settings_panel(crate::settings_panel::Section::Sources);
        assert_eq!(
            wm.settings_panel.selected_source(),
            1,
            "the enabled row the feed actually runs must win"
        );
    }

    #[test]
    fn open_settings_panel_keeps_the_first_source_when_not_found() {
        // Plan E4: the active source is not among the panel's rows — the
        // first source, as today.
        let mut cfg = pouncelot_config::AppConfig::default();
        cfg.devices = vec![
            pouncelot_config::ConfigDevice::with_defaults("A", "/dev/v4l/by-id/a"),
            pouncelot_config::ConfigDevice::with_defaults("B", "/dev/v4l/by-id/b"),
        ];
        let mut wm = wm_with_status(cfg, NetworkFeedStatus::PasswordNeeded, false);
        // The runtime list diverged from the config: the active device is
        // not in the full config.
        wm.running_config.devices[0].name = "Ghost".to_string();
        wm.active_feed = 0;
        wm.open_settings_panel(crate::settings_panel::Section::Sources);
        assert_eq!(wm.settings_panel.selected_source(), 0);
    }

    #[test]
    fn open_settings_panel_does_not_select_in_another_status() {
        // Plan E4: only while the feed waits for a password. A refused
        // login keeps today's behaviour: the first source.
        let mut wm = wm_with_status(
            cfg_with_disabled_source_before(),
            NetworkFeedStatus::LoginRefused,
            false,
        );
        wm.active_feed = 0;
        wm.open_settings_panel(crate::settings_panel::Section::Sources);
        assert_eq!(wm.settings_panel.selected_source(), 0);
    }

    #[test]
    fn open_settings_panel_does_not_select_another_section() {
        // Plan E4: only the Sources section carries the selection.
        let mut wm = wm_with_status(
            cfg_with_disabled_source_before(),
            NetworkFeedStatus::PasswordNeeded,
            false,
        );
        wm.active_feed = 0;
        wm.open_settings_panel(crate::settings_panel::Section::Advanced);
        assert_eq!(wm.settings_panel.selected_source(), 0);
    }

    #[test]
    fn open_settings_panel_keeps_the_selection_when_already_open() {
        // Plan E4: an already open panel keeps its selection — re-opening
        // (F12 again) must not yank the row out from under the user.
        let mut wm = wm_with_status(
            cfg_with_disabled_source_before(),
            NetworkFeedStatus::PasswordNeeded,
            false,
        );
        wm.active_feed = 0;
        wm.open_settings_panel(crate::settings_panel::Section::Sources);
        assert_eq!(wm.settings_panel.selected_source(), 1);
        wm.settings_panel.select_source(0);
        wm.open_settings_panel(crate::settings_panel::Section::Sources);
        assert_eq!(wm.settings_panel.selected_source(), 0);
    }

    #[test]
    fn settings_key_opens_with_kvm_on_while_waiting_for_a_password() {
        // Plan E4: with KVM forwarding on the settings key belongs to the
        // target — except while the feed waits for a password, where the
        // key would go to an offline sink. The routing decision is
        // `settings_key_opens` (tested in settings_panel.rs); this checks
        // the flag the window feeds it.
        let wm = wm_with_status(
            cfg_with_disabled_source_before(),
            NetworkFeedStatus::PasswordNeeded,
            true,
        );
        assert!(wm.overlay_waiting_for_password());
        let wm = wm_with_status(
            cfg_with_disabled_source_before(),
            NetworkFeedStatus::LoginRefused,
            true,
        );
        assert!(!wm.overlay_waiting_for_password());
    }

    // --- R5: the real key path, KVM on -----------------------------------
    //
    // `handle_keyboard_input` and winit's `KeyEvent` are both unreachable
    // from tests (the fields are crate-private), so these drive the
    // handler's own hotkey leg — `settings_hotkey`, the function the
    // handler calls — with the same pieces it reads off the event.

    /// R5: the settings key through the real key path with KVM forwarding
    /// on. While the feed waits for a password the key opens the panel (it
    /// would otherwise go to the offline sink).
    #[test]
    fn settings_key_opens_through_the_key_handler_while_waiting() {
        let mut app = WindowAppHandler::new(wm_with_status(
            cfg_with_disabled_source_before(),
            NetworkFeedStatus::PasswordNeeded,
            true, // KVM on
        ));
        assert!(
            app.settings_hotkey(Some(winit::keyboard::KeyCode::F12), true),
            "the hotkey leg must consume the press"
        );
        assert!(
            app.wm.modal_open(),
            "F12 with KVM on must open the panel while the feed waits"
        );
    }

    /// R5: and with KVM on a refused login keeps the key with the target —
    /// the key path must not open the panel.
    #[test]
    fn settings_key_does_not_open_through_the_key_handler_on_refusal() {
        let mut app = WindowAppHandler::new(wm_with_status(
            cfg_with_disabled_source_before(),
            NetworkFeedStatus::LoginRefused,
            true, // KVM on
        ));
        assert!(
            !app.settings_hotkey(Some(winit::keyboard::KeyCode::F12), true),
            "the hotkey leg must leave the press to the target"
        );
        assert!(
            !app.wm.modal_open(),
            "with KVM on a refusal keeps the settings key with the target"
        );
    }

    // --- top bar buttons ---

    fn rect(x0: f32, x1: f32) -> Option<egui::Rect> {
        Some(egui::Rect::from_min_max(egui::pos2(x0, 0.0), egui::pos2(x1, 64.0)))
    }

    /// Bar areas as the overlay reports them: feeds, a gap, then the buttons.
    fn test_bar_hits() -> crate::overlay::BarHits {
        crate::overlay::BarHits {
            bar: rect(0.0, 1000.0),
            feeds: rect(0.0, 200.0),
            control: rect(500.0, 600.0),
            settings: rect(700.0, 800.0),
            fullscreen: rect(800.0, 900.0),
            quit: rect(900.0, 1000.0),
            ..Default::default()
        }
    }

    fn app_with_bar() -> WindowAppHandler {
        let (mut wm, _) = wm_with_fake_sink();
        wm.kvm_active = false;
        wm.bar_hits = test_bar_hits();
        wm.overlay = Some(crate::overlay::Overlay::default());
        WindowAppHandler::new(wm)
    }

    #[test]
    fn bar_action_follows_the_drawn_areas() {
        let hits = test_bar_hits();
        let at = |x: f32| super::bar_action_at(&hits, egui::pos2(x, 30.0));
        assert_eq!(at(550.0), Some(super::BarAction::Control));
        assert_eq!(at(850.0), Some(super::BarAction::Fullscreen));
        assert_eq!(at(950.0), Some(super::BarAction::Quit));
        assert_eq!(at(750.0), None);
        assert_eq!(at(400.0), None);
        assert_eq!(super::bar_action_at(&hits, egui::pos2(950.0, 100.0)), None);
    }

    #[test]
    fn control_click_starts_control_only_with_nothing_in_the_way() {
        let control = egui::pos2(550.0, 30.0);
        let mut app = app_with_bar();
        app.handle_list_click(None, Some(control));
        assert!(app.wm.kvm_active_state());
        assert!(!app.handle_bar_click(egui::pos2(950.0, 30.0)), "during control the bar is dead");

        let mut app = app_with_bar();
        app.wm.apply_list_action(crate::feed_menu::ListAction::Open(crate::feed_menu::ListKind::Feeds));
        assert!(!app.handle_bar_click(control));
        assert!(!app.wm.kvm_active_state());

        let mut app = app_with_bar();
        app.wm.open_settings_panel(Section::Sources);
        assert!(!app.handle_bar_click(control));
    }

    #[test]
    fn saved_gesture_reaches_the_overlay_texts() {
        let mut wm = wm_running(two_source_config());
        wm.overlay = Some(crate::overlay::Overlay::default());
        wm.apply_saved_config(&saved_with(|c| {
            c.input.kvm_gesture = pouncelot_config::KvmGesture::HoldMouseButtons;
            c.input.kvm_hold_seconds = 2.5;
        }));
        assert_eq!(wm.control_gesture, (pouncelot_config::KvmGesture::HoldMouseButtons, 2.5));
    }

    // --- full screen ---

    #[test]
    fn fullscreen_key_needs_exactly_its_own_modifier() {
        let none = crate::input::ModifiersState::default();
        let with = |state| crate::input::ModifiersState::from_winit(&state);
        let shift = with(winit::keyboard::ModifiersState::SHIFT);
        let ctrl = with(winit::keyboard::ModifiersState::CONTROL);
        let f = Some(KeyCode::KeyF);
        assert!(super::exact_key_match(key(KeyCode::KeyF), f, none));
        assert!(!super::exact_key_match(key(KeyCode::KeyF), f, ctrl));
        assert!(!super::exact_key_match(key(KeyCode::KeyF), f, shift));
        assert!(!super::exact_key_match(key(KeyCode::KeyF), Some(KeyCode::KeyG), none));
        assert!(!super::exact_key_match(None, f, none));
        let shifted = crate::input::parse_key_name("Shift+F");
        assert!(super::exact_key_match(shifted, f, shift));
        assert!(!super::exact_key_match(shifted, f, none));
        let both = with(winit::keyboard::ModifiersState::SHIFT | winit::keyboard::ModifiersState::CONTROL);
        assert!(!super::exact_key_match(shifted, f, both));
    }

    #[test]
    fn letter_keys_count_by_what_they_type() {
        let typed = |c: &str| winit::keyboard::Key::Character(c.into());
        let at = |code, c| super::hotkey_code(Some(code), &typed(c));
        // Dvorak: F is typed at the Y position, and the F position types U.
        assert_eq!(at(KeyCode::KeyY, "f"), Some(KeyCode::KeyF));
        assert_eq!(at(KeyCode::KeyY, "F"), Some(KeyCode::KeyF));
        assert_eq!(at(KeyCode::KeyF, "u"), Some(KeyCode::KeyU));
        assert_eq!(at(KeyCode::Semicolon, "s"), Some(KeyCode::KeyS));
        // Cyrillic and Greek type no ASCII letter: the position counts.
        assert_eq!(at(KeyCode::KeyF, "\u{430}"), Some(KeyCode::KeyF));
        assert_eq!(at(KeyCode::KeyF, "\u{3c6}"), Some(KeyCode::KeyF));
        let named = winit::keyboard::Key::Named(winit::keyboard::NamedKey::F2);
        assert_eq!(super::hotkey_code(Some(KeyCode::F2), &named), Some(KeyCode::F2));
        assert_eq!(super::hotkey_code(None, &named), None);
    }

    #[test]
    fn a_captured_letter_is_the_typed_one() {
        let mut wm = wm_running(two_source_config());
        wm.open_settings_panel(Section::InputHotkeys);
        wm.settings_panel.arm_capture(crate::settings_sections::Binding::AppMenu);
        let f = winit::keyboard::Key::Character("f".into());
        assert!(wm.route_panel_key(true, false, Some(KeyCode::KeyY), Some(&f), Some("f")));
        assert_eq!(wm.settings_panel.working().input.app_menu_key, "F");
    }

    #[test]
    fn a_held_fullscreen_key_switches_only_once() {
        use winit::keyboard::PhysicalKey::Code;
        let f = Code(KeyCode::KeyF);
        let t = Instant::now();
        let ms = |ms| t + Duration::from_millis(ms);
        let held = || {
            let mut app = app_with_bar();
            app.fullscreen_key_held = Some((f, t));
            app
        };
        // Repeats that look like fresh presses: each one keeps it held.
        let mut app = held();
        for at in [700, 1400, 2100] {
            assert!(app.fullscreen_key_still_held(f, true, ms(at)), "{at}");
        }
        assert!(!app.fullscreen_key_still_held(Code(KeyCode::KeyG), true, ms(2101)), "another key");
        // Its release frees it.
        assert!(!app.fullscreen_key_still_held(f, false, ms(2110)));
        assert!(!app.fullscreen_key_still_held(f, true, ms(2120)));
        // And so does silence, when the release was lost.
        assert!(!held().fullscreen_key_still_held(f, true, ms(1000)));
        // During control the key is the source's.
        let mut app = held();
        app.wm.kvm_active = true;
        assert!(!app.fullscreen_key_still_held(f, true, ms(10)));
    }

    #[test]
    fn fullscreen_key_works_only_with_nothing_in_the_way() {
        let f = Some(KeyCode::KeyF);
        let mut app = app_with_bar();
        assert!(app.fullscreen_hotkey(f, true));
        assert!(!app.fullscreen_hotkey(f, false), "a release or repeat");

        app.wm.kvm_active = true;
        assert!(!app.fullscreen_hotkey(f, true), "control on");
        app.wm.kvm_active = false;

        app.wm.apply_list_action(crate::feed_menu::ListAction::Open(crate::feed_menu::ListKind::Feeds));
        assert!(!app.fullscreen_hotkey(f, true), "list open");
        app.wm.close_list();

        app.wm.show_welcome();
        assert!(!app.fullscreen_hotkey(f, true), "welcome page");

        let mut app = app_with_bar();
        app.wm.open_settings_panel(Section::Sources);
        assert!(!app.fullscreen_hotkey(f, true), "settings panel");

        // A focused text field takes the letter.
        let mut app = app_with_bar();
        let mut text = String::new();
        for _ in 0..2 {
            let _ = app.egui_ctx.clone().run_ui(egui::RawInput::default(), |ui| {
                ui.text_edit_singleline(&mut text).request_focus();
            });
        }
        assert!(!app.fullscreen_hotkey(f, true), "text field");
    }

    #[test]
    fn double_click_switches_full_screen_only_on_the_empty_bar() {
        let empty = Some(egui::pos2(300.0, 30.0));
        let mut app = app_with_bar();
        assert!(app.handle_bar_double_click(empty));
        assert!(!app.handle_bar_double_click(Some(egui::pos2(100.0, 30.0))), "feed name");
        assert!(!app.handle_bar_double_click(Some(egui::pos2(950.0, 30.0))), "a button");
        assert!(!app.handle_bar_double_click(Some(egui::pos2(300.0, 200.0))), "the picture");
        assert!(!app.handle_bar_double_click(None));
        app.wm.kvm_active = true;
        assert!(!app.handle_bar_double_click(empty));
    }

    #[test]
    fn fullscreen_key_applies_live_and_gives_way() {
        let mut wm = wm_running(two_source_config());
        assert_eq!((wm.fullscreen_key, wm.fullscreen_key_hint.as_str()), (key(KeyCode::KeyF), "F"));
        wm.apply_saved_config(&saved_with(|c| c.input.fullscreen_key = "F11".into()));
        assert_eq!((wm.fullscreen_key, wm.fullscreen_key_hint.as_str()), (key(KeyCode::F11), "F11"));
        wm.apply_saved_config(&saved_with(|c| c.input.cycling.next_key = "F".into()));
        assert_eq!((wm.fullscreen_key, wm.fullscreen_key_hint.as_str()), (None, ""));
    }

    // --- notice after switching source ---

    #[test]
    fn source_notice_follows_first_picture_and_switches() {
        let repaint = |wm: &mut WindowManager| {
            wm.sync_top_bar();
            wm.overlay.as_ref().is_some_and(|o| o.needs_repaint())
        };
        let frame = || crate::window::IncomingFrame { width: 1, height: 1, y_plane: vec![0; 4], uv_plane: Vec::new() };
        let mut wm = wm_with_devices(2);
        wm.overlay = Some(crate::overlay::Overlay::default());
        assert!(!repaint(&mut wm), "nothing before the first picture");
        wm.handle_frame(frame());
        assert!(repaint(&mut wm));
        // Later pictures do not bring it back.
        wm.overlay = Some(crate::overlay::Overlay::default());
        wm.handle_frame(frame());
        assert!(!repaint(&mut wm));

        // A rejected switch leaves no notice behind.
        wm.switch_feed(2);
        assert!(repaint(&mut wm));
        wm.overlay = Some(crate::overlay::Overlay::default());
        if let Some(overlay) = wm.overlay.as_mut() {
            overlay.show_source_notice();
        }
        assert!(wm.on_switch_rejected(0, wm.switch_seq, wm.capture_epoch));
        assert!(!repaint(&mut wm));
    }

    // --- dragging the window by the bar ---

    const EMPTY: egui::Pos2 = egui::pos2(300.0, 30.0);

    #[test]
    fn drag_starts_only_after_four_points_on_the_empty_bar() {
        let mut wm = app_with_bar().wm;
        assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(50.0, 0.0)), "no press");
        wm.track_bar_press(true, true, EMPTY);
        assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(4.0, 0.0)));
        assert!(wm.bar_drag_starts(EMPTY + egui::vec2(3.0, 3.0)));
        assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(50.0, 0.0)), "starts once");

        for (x, y) in [(100.0, 30.0), (550.0, 30.0), (750.0, 30.0), (950.0, 30.0), (300.0, 200.0)] {
            let pos = egui::pos2(x, y);
            wm.track_bar_press(true, true, pos);
            assert!(!wm.bar_drag_starts(pos + egui::vec2(50.0, 0.0)), "{pos:?}");
        }
        // Released, or a second button pressed, before moving.
        wm.track_bar_press(true, true, EMPTY);
        wm.track_bar_press(true, false, EMPTY);
        assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(50.0, 0.0)));
        wm.track_bar_press(true, true, EMPTY);
        wm.track_bar_press(false, true, EMPTY);
        assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(50.0, 0.0)));
    }

    #[test]
    fn nothing_drags_during_control_or_with_a_list_or_panel_open() {
        let far = EMPTY + egui::vec2(50.0, 0.0);
        let mut wm = app_with_bar().wm;
        wm.track_bar_press(true, true, EMPTY);
        wm.kvm_active = true;
        assert!(!wm.bar_drag_starts(far), "control began during the press");
        wm.kvm_active = false;
        assert!(!wm.bar_drag_starts(far), "and the press is forgotten");

        wm.apply_list_action(crate::feed_menu::ListAction::Open(crate::feed_menu::ListKind::Feeds));
        wm.track_bar_press(true, true, EMPTY);
        assert!(!wm.bar_drag_starts(far));
        wm.close_list();
        wm.open_settings_panel(Section::Sources);
        wm.track_bar_press(true, true, EMPTY);
        assert!(!wm.bar_drag_starts(far));
    }

    /// Runs the queued events through egui like `render`; returns whether a
    /// click and a double click came of them.
    fn clicks(wm: &mut WindowManager, ctx: &egui::Context, time: f64) -> (bool, bool) {
        let raw = egui::RawInput {
            time: Some(time),
            events: std::mem::take(&mut wm.pending_egui_events),
            ..Default::default()
        };
        let mut seen = (false, false);
        let _ = ctx.run_ui(raw, |ui| {
            seen = ui.ctx().input(|i| {
                (i.pointer.primary_clicked(), i.pointer.button_double_clicked(egui::PointerButton::Primary))
            });
        });
        seen
    }

    fn button(wm: &mut WindowManager, pressed: bool, pos: egui::Pos2) {
        wm.track_bar_press(true, pressed, pos);
        wm.push_egui_button(egui::PointerButton::Primary, pressed, pos);
    }

    #[test]
    fn releases_after_stopping_control_with_both_buttons_are_no_click() {
        let quit = egui::pos2(950.0, 30.0);
        let ctx = egui::Context::default();
        let mut wm = app_with_bar().wm;
        // A click before control, so egui knows the place.
        button(&mut wm, true, quit);
        button(&mut wm, false, quit);
        assert_eq!(clicks(&mut wm, &ctx, 0.0), (true, false));
        // Both buttons go down during control: they are the source's, and
        // their releases come after control stopped.
        wm.set_kvm_state(KvmState::Active);
        wm.set_kvm_state(KvmState::Passive);
        for b in [egui::PointerButton::Primary, egui::PointerButton::Secondary] {
            assert!(!wm.push_egui_button(b, false, quit));
        }
        assert!(wm.pending_egui_events.is_empty());
        assert_eq!(clicks(&mut wm, &ctx, 0.1), (false, false));
        button(&mut wm, true, quit);
        button(&mut wm, false, quit);
        assert_eq!(clicks(&mut wm, &ctx, 5.0), (true, false), "the next click works");
    }

    #[test]
    fn no_drag_with_the_right_button_down_and_a_drag_ends_the_mouse_hold() {
        let far = EMPTY + egui::vec2(50.0, 0.0);
        let mut wm = app_with_bar().wm;
        wm.focused = true;
        let mut input = AppConfig::default();
        input.kvm_gesture = KvmGesture::HoldMouseButtons;
        wm.apply_input_config(&input);
        let t = Instant::now();
        wm.hold_gesture.on_mouse_button(MouseButton::Right, true, None, true, t);
        wm.track_bar_press(true, true, EMPTY);
        assert!(!wm.bar_drag_starts(far));
        wm.hold_gesture.on_mouse_button(MouseButton::Right, false, None, true, t);

        // The left release of a drag never arrives: a right press alone
        // must not be a hold then.
        wm.hold_gesture.on_mouse_button(MouseButton::Left, true, None, true, t);
        wm.track_bar_press(true, true, EMPTY);
        assert!(wm.bar_drag_starts(far));
        wm.hold_gesture.on_mouse_button(MouseButton::Right, true, None, true, t);
        assert!(!hold_fires(&mut wm, t + HOLD));
    }

    #[test]
    fn losing_focus_forgets_a_press_on_the_bar() {
        let ctx = egui::Context::default();
        let mut wm = app_with_bar().wm;
        wm.set_focused(true);
        button(&mut wm, true, EMPTY);
        wm.set_focused(false);
        assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(50.0, 0.0)));
        assert_eq!(clicks(&mut wm, &ctx, 0.0), (false, false));
        assert!(!ctx.input(|i| i.pointer.any_down()), "egui has no button down");
        // A release that still arrives is no click.
        button(&mut wm, false, EMPTY);
        assert_eq!(clicks(&mut wm, &ctx, 0.1), (false, false));
    }

    #[test]
    fn second_click_on_control_stays_away_from_the_source() {
        let mut app = app_with_bar();
        assert!(app.handle_bar_click(egui::pos2(550.0, 30.0)));
        let now = Instant::now();
        assert!(!app.wm.swallow_second_click(false, true, now), "right button");
        assert!(app.wm.swallow_second_click(true, true, now));
        assert!(app.wm.swallow_second_click(true, false, now + Duration::from_secs(1)), "with its release");
        assert!(!app.wm.swallow_second_click(true, true, now), "only one");
        assert!(!app.wm.swallow_second_click(true, false, now));

        let mut app = app_with_bar();
        assert!(app.handle_bar_click(egui::pos2(550.0, 30.0)));
        let late = Instant::now() + Duration::from_millis(300);
        assert!(!app.wm.swallow_second_click(true, true, late));
        assert!(!app.wm.swallow_second_click(true, false, late));
    }

    #[test]
    fn only_a_second_click_on_control_is_swallowed() {
        let clicked = |down_again: bool| {
            let mut app = app_with_bar();
            app.wm.last_mouse_pos = Some((550.0, 30.0));
            app.wm.egui_buttons_down[egui::PointerButton::Primary as usize] = down_again;
            assert!(app.handle_bar_click(egui::pos2(550.0, 30.0)));
            app.wm
        };
        let now = Instant::now();
        // Already pressed again when control began: a third click is real.
        let mut wm = clicked(true);
        assert!(wm.swallow_second_click(true, false, now));
        assert!(!wm.swallow_second_click(true, true, now));
        // Elsewhere, or after control stopped, it is a click of its own.
        let mut wm = clicked(false);
        wm.last_mouse_pos = Some((550.0, 300.0));
        assert!(!wm.swallow_second_click(true, true, now));
        let mut wm = clicked(false);
        wm.set_kvm_state(KvmState::Passive);
        assert!(!wm.swallow_second_click(true, true, now));
        assert!(!wm.swallow_second_click(true, false, now));
    }

    #[test]
    fn losing_focus_forgets_a_press_anywhere() {
        let ctx = egui::Context::default();
        let mut wm = app_with_bar().wm;
        wm.set_focused(true);
        let quit = egui::pos2(950.0, 30.0);
        button(&mut wm, true, quit);
        wm.set_focused(false);
        wm.set_focused(true);
        button(&mut wm, false, quit);
        assert_eq!(clicks(&mut wm, &ctx, 0.0), (false, false));
        assert!(!ctx.input(|i| i.pointer.any_down()));
    }

    #[test]
    fn a_drag_is_no_click_and_the_next_clicks_work() {
        let ctx = egui::Context::default();
        for late_release in [false, true] {
            let mut wm = app_with_bar().wm;
            let start = if late_release { 100.0 } else { 0.0 };
            button(&mut wm, true, EMPTY);
            assert_eq!(clicks(&mut wm, &ctx, start), (false, false));
            assert!(wm.bar_drag_starts(EMPTY + egui::vec2(5.0, 0.0)));
            assert_eq!(clicks(&mut wm, &ctx, start + 0.1), (false, false));
            if late_release {
                button(&mut wm, false, EMPTY);
                assert_eq!(clicks(&mut wm, &ctx, start + 0.15), (false, false), "late release");
            }
            // A click, then a second one: click and double click still work,
            // also with a small wobble.
            button(&mut wm, true, EMPTY);
            assert!(!wm.bar_drag_starts(EMPTY + egui::vec2(2.0, 0.0)));
            button(&mut wm, false, EMPTY + egui::vec2(2.0, 0.0));
            assert_eq!(clicks(&mut wm, &ctx, start + 0.2), (true, false));
            button(&mut wm, true, EMPTY);
            button(&mut wm, false, EMPTY);
            assert_eq!(clicks(&mut wm, &ctx, start + 0.3), (true, true));
        }
    }
}
