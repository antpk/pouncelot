/// Window management using winit + wgpu.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam::channel::Receiver;
use crossbeam_channel::Sender as ChannelSender;
use log::{debug, error, info, warn};
use winit::{
    application::ApplicationHandler,
    event::{StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    keyboard::{Key, PhysicalKey},
    window::{CursorGrabMode, WindowId},
};

use crate::config::{InputConfig as AppConfig, WindowConfig};
use crate::input::{InputEvent, InputManager};
use crate::kvm_gesture::{CtrlGestureDetector, KvmState, forward_keyboard_input};
use crate::kvm_manager::KvmManager;
use crate::overlay::{ErrorState, Overlay, TOGGLE_INDICATOR_DURATION_MS};
use crate::renderer::Renderer;
use crate::telemetry::{Stage, TelemetryRecorder};
use crate::trigger_latency::TriggerLatencyTracker;
use crate::DeviceStateRequest;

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
    SwitchFeed(usize),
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
    feed_switch_tx: Option<crossbeam::channel::Sender<usize>>,
    /// Number of configured capture devices (for cycling bounds).
    device_count: usize,
    /// Whether the cursor is currently visible.
    cursor_visible: bool,
    /// Time when the cursor was last in an edge zone.
    last_edge_time: Option<Instant>,
    /// Cursor hide timeout - cursor hides after this duration without edge proximity.
    cursor_hide_timeout_ms: u64,
    /// Last known mouse position (for egui event forwarding).
    last_mouse_pos: Option<(f32, f32)>,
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
    /// Channel sender for sending CH9329 mouse commands to the input_forwarder worker.
    /// None means KVM forwarding is not wired (backward compatible, deprecated).
    #[allow(deprecated)]
    kvm_sender: Option<ChannelSender<input_forwarder::CH9329Message>>,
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
    /// ReleaseAll commands that could not be flushed to an OLD target during
    /// a feed switch (its channel was Full). Each entry is that old target's
    /// sender; retried every tick until delivered or the channel disconnects,
    /// so a held key is never left stuck on the old target. Independent of the
    /// current target's pending flags and of kvm_target_unavailable.
    pending_old_target_releases: Vec<ChannelSender<input_forwarder::CH9329Message>>,
    /// Set to true when the KVM target is disconnected; stops retrying pending commands.
    kvm_target_unavailable: bool,
    /// Current KVM toggle state (passive ↔ active). Set by triple-Ctrl gesture.
    /// Legacy: deprecated, use kvm_manager for per-target state tracking.
    /// KVM toggle state — legacy backing field.
    #[allow(deprecated)]
    kvm_state: KvmState,
    /// Triple-Ctrl gesture detector for toggling KVM state.
    gesture_detector: CtrlGestureDetector,
    /// Whether the Project X window currently has focus.
    /// The toggle gesture only fires when this is true.
    focused: bool,
}

impl WindowManager {
    pub fn new(config: WindowConfig, input_config: AppConfig, yuv_color_range: device_manager::YuvColorRange, brightness_offset: f32, contrast: f32, device_count: usize) -> Self {
        Self::new_with_toggle_window(config, input_config, yuv_color_range, brightness_offset, contrast, device_count, Duration::from_secs_f64(1.0))
    }

    pub fn new_with_toggle_window(config: WindowConfig, input_config: AppConfig, yuv_color_range: device_manager::YuvColorRange, brightness_offset: f32, contrast: f32, device_count: usize, toggle_window: Duration) -> Self {
        debug!("Creating WindowManager with config: {:?}, input_config: {:?}, yuv_color_range: {:?}, brightness: {}, contrast: {}", config, input_config, yuv_color_range, brightness_offset, contrast);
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
            visible: false,
            event_loop_proxy: None,
            frame_receiver: None,
            device_state_receiver: None,
            device_matrices: Vec::new(),
            device_ranges: Vec::new(),
            last_frame: None,
            drop_counter: None,
            feed_switch_tx: None,
            device_count,
            cursor_visible: true,
            last_edge_time: None,
            cursor_hide_timeout_ms: 500,
            last_mouse_pos: None,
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
            pending_old_target_releases: Vec::new(),
            kvm_target_unavailable: false,
            kvm_state: KvmState::Passive,
            gesture_detector: CtrlGestureDetector::new(toggle_window),
            focused: false,
        }
    }

    /// Set the feed switch sender for communicating with the capture thread.
    pub fn set_feed_switch_tx(&mut self, tx: crossbeam::channel::Sender<usize>) {
        self.feed_switch_tx = Some(tx);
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
            self.kvm_sender = Some(tx);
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

    /// Get the CH9329 sender for input forwarding, preferring kvm_manager
    /// but falling back to legacy single-sender.
    fn get_kvm_sender(&self) -> Option<&ChannelSender<input_forwarder::CH9329Message>> {
        // Prefer kvm_manager's active target sender
        if let Some(ref manager) = self.kvm_manager {
            if let Some(sender) = manager.active_sender() {
                return Some(sender);
            }
        }
        // Fall back to legacy single-sender
        #[allow(deprecated)]
        self.kvm_sender.as_ref()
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
    }

    /// Transition to Active: enable forwarding and notify the input forwarder.
    fn toggle_to_active(&mut self) {
        // Re-activating KVM clears the disconnect latch: one stale failure
        // must not disable KVM forever.
        self.kvm_target_unavailable = false;
        // Pending must-deliver releases belong to the PREVIOUS Active
        // session: toggle_to_passive already sent (or latched for retry) a
        // ReleaseAll for it. Carrying them into the new session could
        // release keys the user is holding right after re-activating.
        self.pending_release_all = false;
        self.pending_key_release = false;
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
            let _ = window.set_cursor_grab(CursorGrabMode::Confined);
            window.set_cursor_visible(false);
        }
        // Send ToggleForward(true) to the CH9329 worker thread (from active target).
        // If the channel is full, remember the value for retry in about_to_wait;
        // dropping it would leave the target with forwarding disabled.
        if let Some(ref tx) = self.get_kvm_sender() {
            info!("KVM: sent ToggleForward(true) via sender");
            match tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::ToggleForward(true),
            }) {
                Ok(()) => {
                    self.pending_toggle_forward = None;
                }
                Err(crossbeam_channel::TrySendError::Full(_)) => {
                    debug!("KVM: ToggleForward(true) channel FULL — will retry");
                    self.pending_toggle_forward = Some(true);
                }
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.pending_toggle_forward = None;
                    self.kvm_target_unavailable = true;
                }
            }
        } else {
            warn!("KVM: no sender available for ToggleForward(true) — forwarding cannot be enabled");
        }
        // Green pulse overlay to confirm active state.
        if let Some(ref mut overlay) = self.overlay {
            overlay.show_pulse(crate::overlay::FeedbackColor::Green);
            overlay.show_toggle_indicator(true);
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
            window.set_cursor_visible(true);
        }
        // Send ToggleForward(false) to stop relaying input to target.
        // If the channel is full, remember the value for retry in about_to_wait.
        if let Some(ref tx) = self.get_kvm_sender() {
            match tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::ToggleForward(false),
            }) {
                Ok(()) => {
                    self.pending_toggle_forward = None;
                }
                Err(crossbeam_channel::TrySendError::Full(_)) => {
                    debug!("KVM: ToggleForward(false) channel FULL — will retry");
                    self.pending_toggle_forward = Some(false);
                }
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.pending_toggle_forward = None;
                    self.kvm_target_unavailable = true;
                }
            }
        }
        // Send ReleaseAll to clear any stuck keys on the target (safety net).
        // This is a must-deliver command: if Full, set pending flag for retry.
        if let Some(ref tx) = self.get_kvm_sender() {
            match tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::ReleaseAll,
            }) {
                Ok(()) => {
                    debug!("KVM: ReleaseAll sent on toggle to passive");
                }
                Err(crossbeam_channel::TrySendError::Full(_)) => {
                    debug!("KVM: ReleaseAll channel FULL — will retry");
                    self.pending_release_all = true;
                }
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.kvm_target_unavailable = true;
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
        let Some(tx) = self.get_kvm_sender() else {
            return;
        };
        // Keep headroom for must-deliver commands (key releases, ReleaseAll):
        // only send while the channel is less than half full — unless forced.
        let capacity = tx.capacity().unwrap_or(32);
        if !force && !mouse_send_allowed(tx.len(), capacity) {
            debug!("KVM mouse channel {} nearly full — deferring mouse flush", tx.len());
            return;
        }
        let Some((dx, dy, remainder_dx, remainder_dy)) = next_mouse_report(pending_dx, pending_dy) else {
            return;
        };
        // Motion must carry the mask the TARGET already holds: if a button
        // report is pending retry, the newer kvm_mouse_buttons has not been
        // accepted yet and must not ride along on motion (the target would
        // see a drag with a press it has not registered).
        let buttons = self.kvm_delivered_buttons;
        let send_result = tx.try_send(input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::SendMouse {
                buttons,
                dx,
                dy,
                wheel: 0,
            },
        });
        // Apply the outcome after the sender borrow ends.
        match send_result {
            Ok(()) => {
                debug!("KVM mouse sent");
                self.kvm_pending_mouse_dx = remainder_dx;
                self.kvm_pending_mouse_dy = remainder_dy;
                // NOTE: the report carried the last-delivered mask, so a
                // pending button report is still undelivered and stays armed;
                // the about_to_wait retry is its only delivery path.
            }
            Err(crossbeam_channel::TrySendError::Full(_)) => {
                // Channel filled between the headroom check and the send:
                // leave pending untouched so nothing is lost; retried later.
                debug!("KVM mouse channel FULL — will retry");
            }
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                warn!("KVM mouse channel DISCONNECTED — target unavailable");
                self.kvm_target_unavailable = true;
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
        let Some(tx) = self.get_kvm_sender() else {
            return;
        };
        let Some((dx_rep, dy_rep, remainder_dx, remainder_dy)) = next_mouse_report(dx, dy) else {
            return;
        };
        let buttons = self.kvm_delivered_buttons;
        let send_result = tx.try_send(input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::SendMouse {
                buttons,
                dx: dx_rep,
                dy: dy_rep,
                wheel: 0,
            },
        });
        // The sender borrow ends with try_send; the match arms may mutate self.
        match send_result {
            Ok(()) => {
                debug!("KVM: pre-click motion sent");
                self.pre_click_motion = (remainder_dx, remainder_dy);
            }
            Err(crossbeam_channel::TrySendError::Full(_)) => {
                debug!("KVM: pre-click motion channel FULL — will retry");
            }
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                warn!("KVM: pre-click motion channel DISCONNECTED — target unavailable");
                self.kvm_target_unavailable = true;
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
        let Some(tx) = self.get_kvm_sender() else {
            return;
        };
        let send_result = tx.try_send(input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::SendMouse {
                buttons: self.kvm_delivered_buttons,
                dx: 0,
                dy: 0,
                wheel: self.pending_wheel,
            },
        });
        // The sender borrow ends with try_send; the match arms may mutate self.
        match send_result {
            Ok(()) => {
                debug!("KVM: deferred wheel delivered");
                self.pending_wheel = 0;
            }
            Err(crossbeam_channel::TrySendError::Full(_)) => {
                debug!("KVM: deferred wheel channel FULL — will retry");
            }
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                warn!("KVM: deferred wheel channel DISCONNECTED — target unavailable");
                self.kvm_target_unavailable = true;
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
        if let Some(ref tx) = self.get_kvm_sender() {
            let buttons = self.kvm_mouse_buttons;
            match tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::SendMouse {
                    buttons,
                    dx: 0,
                    dy: 0,
                    wheel: 0,
                },
            }) {
                Ok(()) => {
                    // The target now holds this mask. (The queue was empty
                    // on this path — the guard above enqueued instead.)
                    self.kvm_delivered_buttons = buttons;
                }
                Err(crossbeam_channel::TrySendError::Full(_)) => {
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
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.clear_pending_button_queue();
                    self.pre_click_motion = (0, 0);
                    self.kvm_target_unavailable = true;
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
        self.pending_old_target_releases.retain(|tx| {
            match tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::ReleaseAll,
            }) {
                Ok(()) => {
                    debug!("KVM: old-target ReleaseAll retry succeeded");
                    false
                }
                // Still full — keep it pending and retry next tick.
                Err(crossbeam_channel::TrySendError::Full(_)) => true,
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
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
        // Clone the sender out so the borrow of self ends: the mouse-motion
        // flush must run BETWEEN the must-deliver releases and the pending
        // button retry, and flush_kvm_mouse needs &mut self.
        let sender = self.get_kvm_sender().cloned();

        // Retry the pending ToggleForward FIRST: the forwarding state
        // gates every other command, so it must not wait behind them.
        if let Some(value) = pending_toggle {
            if let Some(ref tx) = sender {
                match tx.try_send(input_forwarder::CH9329Message {
                    id: 0,
                    command: input_forwarder::Command::ToggleForward(value),
                }) {
                    Ok(()) => {
                        debug!("KVM: retry ToggleForward({}) succeeded", value);
                        pending_toggle = None;
                    }
                    Err(crossbeam_channel::TrySendError::Full(_)) => {
                        // Still full, will retry next cycle
                    }
                    Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                        warn!("KVM: channel DISCONNECTED — target unavailable, giving up on ToggleForward retry");
                        got_disconnected = true;
                        pending_toggle = None;
                    }
                }
            }
        }

        if should_retry_release_all || should_retry_key_release || self.pending_button_len > 0 {
            if let Some(ref tx) = sender {
                // Retry pending ReleaseAll (highest priority)
                if should_retry_release_all {
                    match tx.try_send(input_forwarder::CH9329Message {
                        id: 0,
                        command: input_forwarder::Command::ReleaseAll,
                    }) {
                        Ok(()) => {
                            debug!("KVM: retry ReleaseAll succeeded");
                            should_retry_release_all = false;
                        }
                        Err(crossbeam_channel::TrySendError::Full(_)) => {
                            // Still full, will retry next cycle
                        }
                        Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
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
                    match tx.try_send(input_forwarder::CH9329Message {
                        id: 0,
                        command: input_forwarder::Command::ReleaseKeys,
                    }) {
                        Ok(()) => {
                            debug!("KVM: retry ReleaseKeys succeeded");
                            should_retry_key_release = false;
                        }
                        Err(crossbeam_channel::TrySendError::Full(_)) => {
                            // Still full, will retry next cycle
                        }
                        Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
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
                            match tx.try_send(input_forwarder::CH9329Message {
                                id: 0,
                                command: input_forwarder::Command::SendMouse {
                                    buttons: mask,
                                    dx: 0, dy: 0, wheel: 0,
                                },
                            }) {
                                Ok(()) => {
                                    debug!("KVM: retry mouse button report succeeded");
                                    self.dequeue_pending_button_mask();
                                    // The target now holds this mask.
                                    self.kvm_delivered_buttons = mask;
                                }
                                Err(crossbeam_channel::TrySendError::Full(_)) => {
                                    // Still full: keep the rest queued and
                                    // continue from the same entry next tick.
                                    break;
                                }
                                Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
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
            self.kvm_target_unavailable = true;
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
        // Clone the sender handle (an Rc-like bump) so the borrow of `self`
        // ends here — the match arms below assign pending flags.
        let Some(tx) = self.get_kvm_sender().cloned() else {
            return;
        };
        if self.pending_release_all {
            match tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::ReleaseAll,
            }) {
                Ok(()) => {
                    debug!("KVM: pending ReleaseAll flushed before key press");
                    self.pending_release_all = false;
                }
                Err(crossbeam_channel::TrySendError::Full(_)) => {
                    debug!("KVM: pending ReleaseAll still FULL — leaving for about_to_wait retry");
                }
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.kvm_target_unavailable = true;
                    self.pending_release_all = false;
                    self.pending_key_release = false;
                }
            }
        }
        if self.pending_key_release {
            match tx.try_send(input_forwarder::CH9329Message {
                id: 0,
                command: input_forwarder::Command::ReleaseKeys,
            }) {
                Ok(()) => {
                    debug!("KVM: pending ReleaseKeys flushed before key press");
                    self.pending_key_release = false;
                }
                Err(crossbeam_channel::TrySendError::Full(_)) => {
                    debug!("KVM: pending ReleaseKeys still FULL — leaving for about_to_wait retry");
                }
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.kvm_target_unavailable = true;
                    self.pending_release_all = false;
                    self.pending_key_release = false;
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

    pub fn active_feed(&self) -> usize { self.active_feed }

    pub fn switch_feed(&mut self, feed: usize) {
        // `feed` is a user-facing feed number (1-based). Convert to device index (0-based).
        let device_index = if feed >= 1 && feed <= self.device_count { feed - 1 } else { return };
        if device_index != self.active_feed {
            let now = Instant::now();
            debug!("Switching feed: {} → {} (device index {})", self.active_feed + 1, feed, device_index);

            // Ordering fix: the pending must-deliver flags (ReleaseAll /
            // ReleaseKeys / mouse-button resend) belong to the OLD target,
            // and any key/button still held was pressed on the OLD target.
            // Best-effort flush a ReleaseAll to the current sender NOW —
            // while get_kvm_sender() still points at the old target.
            // This used to be gated on the pending flags alone: a key or
            // button held WITHOUT a pending flag stayed stuck down on the
            // OLD target, and the tracked button mask leaked into the NEW
            // target's first report. A retry after the switch would deliver
            // a stale release to the NEW target, which never saw the key
            // presses, so nothing is re-armed here.
            let kvm_busy = self.kvm_active_state()
                || self.kvm_mouse_buttons != 0
                || self.pending_release_all
                || self.pending_key_release
                || self.pending_button_len > 0;
            if kvm_busy {
                // Clone the sender out so the old-target release can be kept
                // pending without a borrow conflict on self.
                let old_sender = self.get_kvm_sender().cloned();
                if let Some(ref tx) = old_sender {
                    match tx.try_send(input_forwarder::CH9329Message {
                        id: 0,
                        command: input_forwarder::Command::ReleaseAll,
                    }) {
                        Ok(()) => {
                            debug!("KVM: feed switch — ReleaseAll flushed to old target");
                        }
                        Err(crossbeam_channel::TrySendError::Full(_)) => {
                            // Do NOT drop it: a held key would stay stuck on
                            // the old target. Keep the release for the OLD
                            // target's sender and retry it every tick until
                            // it is delivered or that channel disconnects.
                            warn!("KVM: feed switch — channel FULL, old-target ReleaseAll kept pending for retry");
                            // One entry per channel: repeated switches away
                            // from a still-Full target must not stack copies.
                            if !self
                                .pending_old_target_releases
                                .iter()
                                .any(|p| p.same_channel(tx))
                            {
                                self.pending_old_target_releases.push(tx.clone());
                            }
                        }
                        Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                            warn!("KVM: feed switch — channel DISCONNECTED, old-target release dropped");
                        }
                    }
                }
            }
            // Always drop every pending flag and reset tracked mouse state,
            // even when nothing was pending: a held key/button carries no
            // flag of its own, and the old target's masks must not survive
            // the switch.
            self.pending_release_all = false;
            self.pending_key_release = false;
            self.clear_pending_button_queue();
            self.pending_toggle_forward = None;
            self.reset_kvm_mouse_state();
            // Switch KVM target (per-target CH9329 management — Story F.1).
            if let Some(ref mut manager) = self.kvm_manager {
                if let Err(e) = manager.switch_target(device_index) {
                    warn!("KVM switch failed: {}", e);
                }
            }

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
            if let Some(new_tx) = self.get_kvm_sender().cloned() {
                let before = self.pending_old_target_releases.len();
                self.pending_old_target_releases
                    .retain(|p| !p.same_channel(&new_tx));
                if self.pending_old_target_releases.len() != before {
                    self.pending_release_all = true;
                }
            }

            // Target changed: clear accumulated mouse state (the stale
            // position and pending deltas belong to the previous target) and
            // reset the disconnect latch so the new target can be used again.
            self.kvm_pending_mouse_dx = 0;
            self.kvm_pending_mouse_dy = 0;
            self.kvm_last_mouse_pos = None;
            self.kvm_target_unavailable = false;

            self.active_feed = device_index;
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
            // Flash feed ID in overlay (display as 1-based number)
            if let Some(ref mut overlay) = self.overlay {
                overlay.flash_feed_id(feed);
                overlay.show_pulse(crate::overlay::FeedbackColor::Green);
                overlay.show_osd();
            }
            // Update KVM connection status in overlay for the new target
            self.update_kvm_connection_status();
            // Send feed switch command to capture thread (non-blocking - drop if channel full)
            if let Some(ref tx) = self.feed_switch_tx {
                let _ = tx.try_send(device_index);
            }
        }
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

        let mut handler = WindowAppHandler::new(self);
        event_loop.run_app(&mut handler)?;
        info!("Event loop exited");
        Ok(())
    }
}

/// Simple wgpu-based overlay renderer that draws colored rectangles on top of video.
/// Avoids egui-wgpu's incompatible Rgb10a2Unorm pipeline by using our own shader + pipeline
/// with the actual surface format. Shows feed info, status indicators as solid-colored rects.
/// Max overlay rects per frame. Fixed pool so the hot path never allocates;
/// worst case per frame is ~14 rects (OSD 2 + flash 1 + KVM toggle 1 +
/// error 5 + telemetry 1 + instability 4).
const MAX_RECTS: usize = 16;
/// Bytes per uniform slot — must be a multiple of wgpu's
/// minUniformBufferOffsetAlignment (256) for dynamic uniform offsets.
const RECT_UNIFORM_SLOT: u64 = 256;
/// Bytes the overlay shader actually reads per rect (`vec4<f32>` color).
/// The dynamic-offset binding must be this size, not the whole buffer:
/// wgpu requires `offset + binding_size <= buffer_size`, so a full-buffer
/// binding fails validation for every slot past 0.
const RECT_UNIFORM_SIZE: u64 = 16;
/// Bytes per vertex slot: 4 verts × 2 × f32.
const RECT_VERT_SLOT: u64 = 32;

/// Vertex-buffer offset for a rect slot.
fn rect_vert_offset(slot: usize) -> u64 {
    slot as u64 * RECT_VERT_SLOT
}

/// Uniform-buffer offset for a rect slot — also the dynamic offset passed to
/// `set_bind_group`.
fn rect_uniform_offset(slot: usize) -> u64 {
    slot as u64 * RECT_UNIFORM_SLOT
}

struct OverlayRenderer {
    /// Shader: simple solid color with optional alpha (no texture sampling)
    shader: wgpu::ShaderModule,
    /// Render pipeline
    pipeline: wgpu::RenderPipeline,
    /// Pooled quad vertex buffer — MAX_RECTS slots of RECT_VERT_SLOT bytes,
    /// written per rect via `queue.write_buffer` at the slot offset.
    vertex_buffer: wgpu::Buffer,
    /// Pooled color uniform buffer — MAX_RECTS slots of RECT_UNIFORM_SLOT
    /// bytes; the bind group selects the slot via a dynamic offset.
    color_buffer: wgpu::Buffer,
    /// Index buffer
    index_buffer: wgpu::Buffer,
    /// Number of indices per quad
    index_count: usize,
    /// Bind group layout for color uniform
    bind_group_layout: wgpu::BindGroupLayout,
    /// Cached bind group bound to `color_buffer`; created lazily, dropped and
    /// recreated when `ensure_pipeline` replaces the bind group layout.
    bind_group: Option<wgpu::BindGroup>,
    /// Next free rect slot in the pool; reset by `begin_frame` each frame.
    next_rect_slot: usize,
    /// Device (for creating temporary buffers)
    device: wgpu::Device,
    /// Queue (for writing buffer data)
    queue: wgpu::Queue,
    /// Surface format - pipeline must match actual swap chain texture format.
    /// Can change after a compositor switch / display reconfiguration.
    surface_format: wgpu::TextureFormat,
}

impl OverlayRenderer {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, surface_format: wgpu::TextureFormat) -> Self {
        let device = device.clone();
        let queue = queue.clone();
        let indices: &[u16] = &[0, 1, 2, 1, 3, 2];

        // Pooled buffers: one slot per rect per frame, no per-frame allocation.
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay-vertex-buffer"),
            size: (MAX_RECTS * RECT_VERT_SLOT as usize) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay-index-buffer"),
            size: (indices.len() * std::mem::size_of::<u16>()) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&index_buffer, 0, bytemuck::cast_slice(indices));

        // Pooled color uniform buffer — draw_rect writes one 16-byte color
        // per 256-byte slot; slots are selected via a dynamic offset.
        let color_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay-color-uniform"),
            size: MAX_RECTS as u64 * RECT_UNIFORM_SLOT,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay-shader"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(r#"
                struct VertexInput {
                    @location(0) pos: vec2<f32>,  // screen-space (0..1)
                }
                struct VertexOutput {
                    @builtin(position) clip_pos: vec4<f32>,
                    @location(0) frag_color: vec4<f32>,
                }
                @vertex
                fn vs(input: VertexInput) -> VertexOutput {
                    var out: VertexOutput;
                    // Convert from screen-space (0..1, y-down) to clip-space (-1..1, y-up)
                    let screen = input.pos * 2.0 - 1.0;
                    out.clip_pos = vec4<f32>(screen.x, -screen.y, 0.0, 1.0);
                    out.frag_color = vec4<f32>(1.0, 1.0, 1.0, 1.0);
                    return out;
                }
                @group(0) @binding(0) var<uniform> color: vec4<f32>;
                @fragment
                fn fs(@location(0) frag_color: vec4<f32>) -> @location(0) vec4<f32> {
                    return color;
                }
            "#)),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("overlay-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(RECT_UNIFORM_SIZE),
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("overlay-ppl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("overlay-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: 2 * std::mem::size_of::<f32>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x2 },
                    ],
                }],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::SrcAlpha, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
                        alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            cache: None,
            multiview_mask: None,
        });

        Self {
            shader,
            pipeline,
            vertex_buffer,
            color_buffer,
            index_buffer,
            index_count: indices.len(),
            bind_group_layout,
            bind_group: None,
            next_rect_slot: 0,
            device,
            queue,
            surface_format,
        }
    }

    /// Reset the rect slot pool. Call once per frame, before the first
    /// draw_rect of that frame.
    fn begin_frame(&mut self) {
        self.next_rect_slot = 0;
    }

    /// Ensure the overlay pipeline matches the actual swap chain texture format.
    /// Recreates the pipeline if the format changed (e.g., after compositor switch).
    fn ensure_pipeline(&mut self, view_format: wgpu::TextureFormat) {
        // Only recreate if the actual pixel format and sRGB flag match.
        // The overlay pipeline is created with Rgba8Unorm (linear), but
        // swap chain textures can be Rgba8UnormSrgb - these are NOT
        // render-pass-compatible even though memory layout is identical.
        let needs_recreate = self.surface_format != view_format;
        if !needs_recreate {
            return;
        }
        debug!("Overlay pipeline format mismatch: expected {:?}, got {:?} - recreating", self.surface_format, view_format);
        self.surface_format = view_format;

        // The cached bind group was built against the old layout — drop it so
        // draw_rect recreates it against the replacement below.
        self.bind_group = None;

        let bind_group_layout = self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("overlay-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(RECT_UNIFORM_SIZE),
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("overlay-ppl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        self.pipeline = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("overlay-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: 2 * std::mem::size_of::<f32>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x2 },
                    ],
                }],
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: view_format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::SrcAlpha, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
                        alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            cache: None,
            multiview_mask: None,
        });

        // Store the replacement layout so subsequent bind groups match the
        // new pipeline (the old code dropped it on the floor).
        self.bind_group_layout = bind_group_layout;
    }

    /// Draw a colored rectangle at the given screen position with size.
    /// pos/size are in pixels. Takes ownership of encoder and returns it.
    fn draw_rect(&mut self, mut encoder: wgpu::CommandEncoder,
                 surface_format: wgpu::TextureFormat,
                 view: &wgpu::TextureView,
                 pos: (f32, f32), size: (f32, f32), color: [f32; 4], screen_size: (f32, f32)) -> wgpu::CommandEncoder {
        // Ensure overlay pipeline matches actual swap chain texture format.
        // This handles compositor switches / display reconfigurations.
        self.ensure_pipeline(surface_format);

        let x = pos.0 / screen_size.0;
        let y = pos.1 / screen_size.1;
        let w = size.0 / screen_size.0;
        let h = size.1 / screen_size.1;

        // Transform vertices to clip space for this specific rect
        let quad_verts: &[f32] = &[
            x, y,           // top-left
            x + w, y,       // top-right
            x, y + h,       // bottom-left
            x + w, y + h,   // bottom-right
        ];

        // Take the next slot from the fixed pool — no per-rect allocation.
        // queue.write_buffer applies at submit time, so every rect in a frame
        // needs its own slot; sharing one buffer would render all rects with
        // the last rect's vertices/color.
        let slot = self.next_rect_slot;
        if slot >= MAX_RECTS {
            warn!("Overlay rect pool exhausted (MAX_RECTS={}) — skipping rect", MAX_RECTS);
            return encoder;
        }
        self.next_rect_slot = slot + 1;

        let vert_off = rect_vert_offset(slot);
        let uniform_off = rect_uniform_offset(slot);
        self.queue.write_buffer(&self.vertex_buffer, vert_off, bytemuck::cast_slice(quad_verts));
        self.queue.write_buffer(&self.color_buffer, uniform_off, bytemuck::cast_slice(&color));

        // Bind group is created once and reused; ensure_pipeline clears it
        // when the layout changes. The per-rect uniform slot is selected via
        // a dynamic offset at set_bind_group time.
        let bg = self
            .bind_group
            .get_or_insert_with(|| {
                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("overlay-bg"),
                    layout: &self.bind_group_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &self.color_buffer,
                            offset: 0,
                            size: wgpu::BufferSize::new(RECT_UNIFORM_SIZE),
                        }),
                    }],
                })
            })
            .clone();

        {
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("overlay-rect"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&self.pipeline);
            rp.set_bind_group(0, &bg, &[uniform_off as u32]);
            rp.set_vertex_buffer(0, self.vertex_buffer.slice(vert_off..vert_off + RECT_VERT_SLOT));
            rp.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
            rp.draw_indexed(0..self.index_count as u32, 0, 0..1);
            // rp dropped here, releasing borrow on encoder
        }
        encoder
    }
}

struct WindowAppHandler {
    wm: WindowManager,
    /// egui context for processing keyboard events (Tab cycling, number keys).
    egui_ctx: egui::Context,
    /// Simple wgpu overlay renderer (draws textured quad on top of video).
    overlay_renderer: Option<OverlayRenderer>,
    /// Track whether we have a new frame to render - skip render pass if nothing changed.
    frame_dirty: bool,
    /// Timestamp of the last 'Q' key press - used for double-tap quit (within 500ms).
    last_q_press: Instant,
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
            overlay_renderer: None,
            frame_dirty: false,
            last_q_press: Instant::now() - Duration::from_secs(10), // Ensure first 'q' is never a double-tap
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

        // Create instance - use env-based config (display handle tricky with Arc)
        let desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        let instance = wgpu::Instance::new(desc);
        let window = Arc::new(window);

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
                    label: Some("project-x-window"),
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

        // Create simple wgpu overlay renderer (draws colored rects on top of video).
        // Use a fallback format - the pipeline will be recreated at render time
        // if the actual swap chain texture format differs (handles compositor switches).
        // Linear (no auto-gamma) - overlay UI elements are solid colors, no sRGB needed
        let overlay_format = wgpu::TextureFormat::Rgba8Unorm;
        self.overlay_renderer = Some(OverlayRenderer::new(&renderer.device, &renderer.queue, overlay_format));

        self.wm.window = Some(window);
        self.wm.renderer = Some(renderer);
        self.wm.overlay = Some(Overlay::default());
        self.wm.visible = true;

        info!("Renderer initialized successfully - window visible, surface configured");
        Ok(())
    }

    fn render(&mut self) {
        // Module-level frame counter - incremented for metrics; actual logging done in callers.
        static FRAME_COUNTER: AtomicU64 = AtomicU64::new(0);
        let _ = FRAME_COUNTER.fetch_add(1, Ordering::Relaxed) + 1;

        if let (Some(window), Some(renderer)) = (&self.wm.window, &mut self.wm.renderer) {
            let size = window.inner_size();
            if size.width == 0 || size.height == 0 { return; }

            // Update persistent frame texture(s) if new frame available.
            // YUV path: uv_plane non-empty → two-plane upload + GPU-side conversion.
            // RGBA fallback: uv_plane empty → existing single-texture upload.
            let use_yuv_path = if let Some((_, _, _, ref uv)) = self.wm.last_frame {
                !uv.is_empty()
            } else {
                false
            };

            // Phase 1: Texture upload timing
            let t_upload = std::time::Instant::now();
            if let Some((width, height, ref y_data, ref uv_data)) = self.wm.last_frame {
                if use_yuv_path {
                    renderer.update_frame_yuv(width, height, y_data, uv_data);
                } else {
                    renderer.update_frame_texture(width, height, y_data);
                }
            }
            let upload_elapsed = t_upload.elapsed();

            // Acquire surface texture ONCE per frame - must present before next acquire.
            // Every failure mode gets an explicit recovery path: a swallowed
            // Outdated/Lost used to freeze video until the user manually resized.
            // (wgpu 29 has no OutOfMemory variant; the closest recovery for a
            // surface in trouble is reconfigure + redraw below.)
            let mut reconfigure_after_present = false;
            let surface_texture = match renderer.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(t) => t,
                // Texture is usable, but surface config drifted (e.g. scale
                // change). Present this frame, then reconfigure.
                wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                    reconfigure_after_present = true;
                    t
                }
                // Nothing to draw this frame; a new frame or unocclusion
                // will trigger another redraw.
                wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                    return;
                }
                // Surface config is stale (compositor reconfiguration). The old
                // code returned here, freezing video until a manual resize.
                wgpu::CurrentSurfaceTexture::Outdated => {
                    warn!("Surface outdated — reconfiguring to {}x{}", size.width, size.height);
                    renderer.resize(size.width, size.height);
                    window.request_redraw();
                    return;
                }
                // Surface is gone (device reset, Wayland session change).
                // Reconfigure alone cannot fix a lost surface — recreate it.
                wgpu::CurrentSurfaceTexture::Lost => {
                    warn!("Surface lost — recreating");
                    renderer.recreate_surface(window);
                    window.request_redraw();
                    return;
                }
                // Validation error was caught and reported via the error scope;
                // ask for another frame and hope the condition cleared.
                wgpu::CurrentSurfaceTexture::Validation => {
                    error!("Surface validation error during acquire — requesting redraw");
                    window.request_redraw();
                    return;
                }
            };
            let output_view = surface_texture.texture.create_view(&wgpu::TextureViewDescriptor::default());

            // Only do full render work if we have a new frame or the overlay changed.
            // Otherwise just present the existing surface to maintain vsync.
            if self.frame_dirty {
                // Phase 2: Process egui keyboard events + render overlay with our wgpu renderer.
                // Forward mouse position from winit → egui so interactive elements can respond.
                let mut raw_input = egui::RawInput::default();
                if let Some((mx, my)) = self.wm.last_mouse_pos {
                    raw_input.events.push(egui::Event::MouseMoved(egui::vec2(mx, my)));
                }
                let _full_output = self.egui_ctx.run_ui(raw_input, |ctx| {
                    if let Some(ref overlay) = self.wm.overlay {
                        overlay.render(ctx);
                    }
                });

                // Render edge zone indicators (cyan lines along active edges).
                // Done separately from overlay.render() to avoid borrow conflicts
                // with the wgpu render pass encoder.
                if !self.wm.input_manager.active_edges().is_empty() {
                    let viewport = egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::Vec2::new(size.width as f32, size.height as f32),
                    );
                    if let Some(ref overlay) = self.wm.overlay {
                        overlay.render_active_edges(&self.egui_ctx, viewport, self.wm.input_manager.active_edges());
                    }
                }

                // Tessellate egui shapes and render with our own wgpu pipeline.
                // (egui-wgpu uses an incompatible Rgb10a2Unorm pipeline - we use the actual surface format.)
                // Tessellation not used - we render egui shapes via custom renderer (Phase 3).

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

                    // Render video frame if available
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
                            render_pass.set_pipeline(renderer.active_pipeline());
                            render_pass.set_bind_group(0, bg, &[]);
                            render_pass.set_vertex_buffer(0, renderer.vertex_buffer.slice(..));
                            render_pass.set_index_buffer(renderer.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
                            render_pass.draw_indexed(0..renderer.index_count as u32, 0, 0..1);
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
                        render_pass.set_pipeline(&renderer.pipeline);
                        render_pass.set_bind_group(0, bg, &[]);
                        render_pass.set_vertex_buffer(0, renderer.vertex_buffer.slice(..));
                        render_pass.set_index_buffer(renderer.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
                        render_pass.draw_indexed(0..renderer.index_count as u32, 0, 0..1);
                    }

                    // Render overlay on top of video frame using OverlayRenderer pipeline.
                    let has_frame_data = !self.wm.last_frame.as_ref().map_or(false, |(_, _, y, uv)| y.is_empty() && uv.is_empty());
                    if let Some(mut overlay) = self.overlay_renderer.take() {
                        overlay.begin_frame();
                        let sw = size.width as f32;
                        let sh = size.height as f32;

                        // 1. Feed info bar (top-right, semi-transparent dark bar).
                        if self.wm.overlay.as_ref().map_or(false, |o| o.is_osd_visible()) {
                            encoder = overlay.draw_rect(
                                encoder, surface_texture.texture.format(), &output_view,
                                (sw - 280.0, 4.0), (280.0, 48.0), [0.0, 0.0, 0.0, 0.5], (sw, sh));
                            let dot_color = if has_frame_data {
                                [0.0, 1.0, 0.0, 1.0]  // green
                            } else {
                                [1.0, 0.0, 0.0, 1.0]  // red
                            };
                            encoder = overlay.draw_rect(
                                encoder, surface_texture.texture.format(), &output_view,
                                (sw - 272.0, 8.0), (12.0, 12.0), dot_color, (sw, sh));
                        }

                        // 2. Feed switch flash - centered semi-transparent white rectangle.
                        if self.wm.overlay.as_ref().map_or(false, |o| o.has_feed_flash()) {
                            encoder = overlay.draw_rect(
                                encoder, surface_texture.texture.format(), &output_view,
                                (sw * 0.3, sh * 0.3), (sw * 0.4, sh * 0.4), [1.0, 1.0, 1.0, 0.15], (sw, sh));
                        }

                        // 2b. KVM toggle flash — thin colored bar at top-center on KVM state change.
                        if let Some((color, elapsed)) = self.wm.overlay.as_ref().and_then(|o| o.get_kvm_toggle_flash()) {
                            if elapsed < Duration::from_millis(TOGGLE_INDICATOR_DURATION_MS) {
                                // Compute alpha with fast fade-in (30ms), full opacity (1400ms), quick fade-out (70ms)
                                let fade_in_dur = Duration::from_millis(30);
                                let visible_dur = Duration::from_millis(1400);
                                let w: f32;
                                let alpha_f32: f32;
                                if elapsed < fade_in_dur {
                                    alpha_f32 = (elapsed.as_millis() as f32 * 0.8 / 30.0).min(1.0);
                                } else if elapsed < fade_in_dur + visible_dur {
                                    alpha_f32 = 1.0;
                                } else {
                                    let fade_out = elapsed - (fade_in_dur + visible_dur);
                                    alpha_f32 = (1.0 - (fade_out.as_millis() as f32 / 70.0)).max(0.0);
                                }
                                // Map FeedbackColor to wgpu [r, g, b, a]
                                let (rc, gc, bc) = match color {
                                    crate::overlay::FeedbackColor::Green => (0.0, 1.0, 0.0),
                                    crate::overlay::FeedbackColor::Red => (1.0, 0.0, 0.0),
                                    crate::overlay::FeedbackColor::Yellow => (1.0, 0.5, 0.0),
                                    crate::overlay::FeedbackColor::White => (1.0, 1.0, 1.0),
                                };
                                let color = [rc, gc, bc, alpha_f32];
                                // Thin bar: 10% of width, centered, 8px tall
                                w = sw * 0.10;
                                encoder = overlay.draw_rect(
                                    encoder, surface_texture.texture.format(), &output_view,
                                    (sw * 0.45, 2.0), (w, 8.0), color, (sw, sh));
                            }
                        }

                        // 3. Error overlay - dark fill + red border on edges.
                        if self.wm.overlay.as_ref().map_or(false, |o| o.get_error_state() != crate::overlay::ErrorState::None) {
                            info!("OVERLAY: error overlay active (state={:?})", self.wm.overlay.as_ref().unwrap().get_error_state());
                            encoder = overlay.draw_rect(
                                encoder, surface_texture.texture.format(), &output_view,
                                (0.0, 0.0), (sw, sh), [0.0, 0.0, 0.0, 0.5], (sw, sh));
                            let border = 4.0;
                            encoder = overlay.draw_rect(encoder, surface_texture.texture.format(), &output_view, (0.0, 0.0), (sw, border), [1.0, 0.0, 0.0, 0.8], (sw, sh));
                            encoder = overlay.draw_rect(encoder, surface_texture.texture.format(), &output_view, (0.0, 0.0), (border, sh), [1.0, 0.0, 0.0, 0.8], (sw, sh));
                            encoder = overlay.draw_rect(encoder, surface_texture.texture.format(), &output_view, (sw - border, 0.0), (border, sh), [1.0, 0.0, 0.0, 0.8], (sw, sh));
                        }

                        // 4. Telemetry strip - left-side dark bar when telemetry is active.
                        if self.wm.overlay.as_ref().map_or(false, |o| o.has_telemetry()) {
                            encoder = overlay.draw_rect(
                                encoder, surface_texture.texture.format(), &output_view,
                                (0.0, sh - 120.0), (60.0, 120.0), [0.0, 0.0, 0.0, 0.5], (sw, sh));
                        }

                        // 5. Instability indicator - yellow border on all edges.
                        if self.wm.overlay.as_ref().map_or(false, |o| o.get_instability()) {
                            let border = 4.0;
                            encoder = overlay.draw_rect(encoder, surface_texture.texture.format(), &output_view, (0.0, 0.0), (sw, border), [1.0, 1.0, 0.0, 0.8], (sw, sh));
                            encoder = overlay.draw_rect(encoder, surface_texture.texture.format(), &output_view, (0.0, 0.0), (border, sh), [1.0, 1.0, 0.0, 0.8], (sw, sh));
                            encoder = overlay.draw_rect(encoder, surface_texture.texture.format(), &output_view, (sw - border, 0.0), (border, sh), [1.0, 1.0, 0.0, 0.8], (sw, sh));
                            encoder = overlay.draw_rect(encoder, surface_texture.texture.format(), &output_view, (0.0, sh - border), (sw, border), [1.0, 1.0, 0.0, 0.8], (sw, sh));
                        }

                        // Put the renderer back.
                        self.overlay_renderer = Some(overlay);
                    }

                    encoders.push(encoder.finish());
                }

                // Phase 4: Submit + present timing
                let encode_elapsed = t_encode.elapsed();
                let t_submit = std::time::Instant::now();
                renderer.queue.submit(encoders.into_iter());

                surface_texture.present();
                let submit_elapsed = t_submit.elapsed();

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
            } else {
                // No new frame - just present the existing surface (vsync only, minimal GPU work)
                surface_texture.present();
            }
            // Single present call - matches the single get_current_texture() above.
            // (handled above inside if/else)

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
    }

    fn handle_window_command(&mut self, cmd: WindowCommand) {
        match cmd {
            WindowCommand::Frame(frame) => { self.wm.handle_frame(frame); }
            WindowCommand::SetDeviceStatus(status) => { self.wm.set_device_status(status); }
            WindowCommand::SwitchFeed(feed) => { self.wm.switch_feed(feed); }
            WindowCommand::Hide => { self.wm.hide(); }
            WindowCommand::Show => { self.wm.show(); }
            // RedrawRequested: capture thread woke us up - process frames and render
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
                let handle_elapsed = t_handle_start.elapsed();

                // Mark dirty only if we actually received frames
                self.frame_dirty = collected_count > 0;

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

    fn handle_keyboard_input(&mut self, event: &winit::event::KeyEvent) {
        // Skip auto-repeat events — they are not distinct presses.
        if event.repeat {
            return;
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

        // Triple-Ctrl gesture detection: check for Ctrl key before the egui guard.
        // Only count on KeyDown (Pressed) — KeyUp events are ignored to avoid
        // double-counting each physical press.
        if self.wm.is_focused() {
            if event.state == winit::event::ElementState::Pressed {
                let is_ctrl = match event.physical_key {
                    PhysicalKey::Code(winit::keyboard::KeyCode::ControlLeft) => true,
                    PhysicalKey::Code(winit::keyboard::KeyCode::ControlRight) => true,
                    _ => false,
                };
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
        // an action (one tap of Q used to trigger the double-tap quit) — and never
        // while KVM is Active, so those keys reach the target instead.
        if local_shortcut_allowed(event.state, egui_wants_keyboard, kvm_is_active) {
            if let winit::keyboard::Key::Character(ch) = &event.logical_key {
                // Double-tap 'Q' within 500ms → shutdown (backup quit method)
                // Case-insensitive so Shift+Q also works.
                if ch.eq_ignore_ascii_case("q") {
                    let now = Instant::now();
                    if now.duration_since(self.last_q_press) < Duration::from_millis(500) {
                        info!("Double-tap Q detected - triggering graceful shutdown");
                        if let Some(proxy) = &self.wm.event_loop_proxy {
                            let _ = proxy.send_event(WindowCommand::Shutdown);
                        }
                        return;
                    }
                    self.last_q_press = now;
                    debug!("Single Q press - waiting for double-tap (500ms window)");
                    return;
                }
                // Ctrl+C to shutdown (when window has focus)
                if ch.as_str() == "c" && self.wm.input_manager.modifiers().control_key() {
                    if let Some(proxy) = &self.wm.event_loop_proxy {
                        let _ = proxy.send_event(WindowCommand::Shutdown);
                    }
                    return;
                }
            }

            // Escape key → graceful shutdown (primary quit method)
            if matches!(event.physical_key, PhysicalKey::Code(winit::keyboard::KeyCode::Escape)) {
                info!("Escape key pressed - triggering graceful shutdown");
                if let Some(proxy) = &self.wm.event_loop_proxy {
                    let _ = proxy.send_event(WindowCommand::Shutdown);
                }
                return;
            }

            if let Some(code) = physical_key {
                // Get the current modifier state from the input manager
                // (updated by ModifiersChanged events above)
                let modifiers = self.wm.input_manager.modifiers();

                // Check for Ctrl+S shortcut → screenshot
                if code == winit::keyboard::KeyCode::KeyS && modifiers.control_key() {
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
                        .unwrap_or_else(|| "/tmp".to_string());
                    let path = format!("{}/project-x-screenshot-{}.png", dir, ts);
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
                if let Some(input_event) = self.wm.input_manager_mut().process_key(code, modifiers, text) {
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
                    // Ordering fix: a pending ReleaseAll/ReleaseKeys refers to
                    // the PREVIOUS key state. Flush it to the target BEFORE
                    // the new press goes out, so the target sees
                    // release-then-press and a late retry in about_to_wait
                    // can never release the key the user is now holding.
                    self.wm.flush_pending_key_releases();
                    let mut press_accepted = false;
                    if let Some(sender) = self.wm.get_kvm_sender() {
                        let mod_byte = self.wm.input_manager.modifiers().to_mod_byte();
                        press_accepted = forward_keyboard_input(&code, mod_byte, sender);
                    }
                    // An ACCEPTED press report replaced the chip's keyboard
                    // state, so any release still pending is stale: supersede
                    // it (see apply_key_press_supersede for the rule).
                    let (release_all, key_release, mouse_buttons) = apply_key_press_supersede(
                        press_accepted,
                        self.wm.pending_release_all,
                        self.wm.pending_key_release,
                    );
                    self.wm.pending_release_all = release_all;
                    self.wm.pending_key_release = key_release;
                    if mouse_buttons {
                        // The superseded ReleaseAll also owned the mouse-button
                        // release: re-send the (now all-up) button mask so the
                        // target's mouse buttons are not left stuck down.
                        // Enqueued on the pending button queue — the retry
                        // path in about_to_wait sends it in order.
                        self.wm.enqueue_pending_button_mask();
                    }
                } else {
                    // KeyUp — send a release to clear the CH9329's latched key state.
                    // This is a must-deliver command: if Full, set pending flag for retry.
                    if let Some(ref tx) = self.wm.get_kvm_sender() {
                        match tx.try_send(input_forwarder::CH9329Message {
                            id: 0,
                            command: input_forwarder::Command::ReleaseKeys,
                        }) {
                            Ok(()) => {
                                debug!("KVM: ReleaseKeys sent on key up");
                            }
                            Err(crossbeam_channel::TrySendError::Full(_)) => {
                                debug!("KVM: ReleaseKeys channel FULL — will retry");
                                self.wm.pending_key_release = true;
                            }
                            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                                warn!("KVM: channel DISCONNECTED — target unavailable");
                                self.wm.kvm_target_unavailable = true;
                            }
                        }
                    }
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
                let handle_elapsed = t_handle_start.elapsed();

                // Mark dirty only if we actually received frames
                self.frame_dirty = collected_count > 0;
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
                // Track whether the Project X window has focus.
                // The triple-Ctrl gesture only fires when this is true.
                debug!("Window focused: {}", focused);
                
                // Bug 3: Release keys on focus loss while KVM is Active to prevent stuck modifiers.
                if !*focused && self.wm.kvm_active_state() {
                    debug!("KVM: focus lost while Active — queuing ReleaseAll to prevent stuck keys");
                    if let Some(ref tx) = self.wm.get_kvm_sender() {
                        match tx.try_send(input_forwarder::CH9329Message {
                            id: 0,
                            command: input_forwarder::Command::ReleaseAll,
                        }) {
                            Ok(()) => {
                                debug!("KVM: ReleaseAll sent on focus loss");
                            }
                            Err(crossbeam_channel::TrySendError::Full(_)) => {
                                debug!("KVM: ReleaseAll channel FULL — will retry");
                                self.wm.pending_release_all = true;
                            }
                            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                                warn!("KVM: channel DISCONNECTED — target unavailable");
                                self.wm.kvm_target_unavailable = true;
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
                
                self.wm.focused = *focused;
            }
            WindowEvent::Resized(size) => {
                if let Some(renderer) = &mut self.wm.renderer {
                    renderer.resize(size.width, size.height);
                }
            }
            WindowEvent::Destroyed => {
                // Bug 3: Best-effort ReleaseAll on exit to prevent stuck keys on target.
                if self.wm.kvm_active_state() {
                    debug!("KVM: app exiting — best-effort ReleaseAll to prevent stuck keys");
                    if let Some(ref tx) = self.wm.get_kvm_sender() {
                        let _ = tx.try_send(input_forwarder::CH9329Message {
                            id: 0,
                            command: input_forwarder::Command::ReleaseAll,
                        });
                    }
                }
                event_loop.exit();
            }
            // Forward mouse events for edge detection, cursor visibility, and egui.
            WindowEvent::CursorMoved { device_id: _, position } => {
                // KVM cursor tracking and forwarding (only when active + window has focus).
                // Cursor moves relative to the last position, forwarded to target system.
                // Coalescing: accumulate the delta into pending fields, then flush in
                // clamped i8 steps while the channel has headroom for must-deliver commands.
                // Skip tracking/flushing entirely once the target is gone:
                // no point accumulating deltas for a dead channel.
                if self.wm.kvm_active_state() && !self.wm.kvm_target_unavailable {
                    let px = position.x as i32;
                    let py = position.y as i32;
                    if let Some((old_x, old_y)) = self.wm.kvm_last_mouse_pos {
                        self.wm.kvm_pending_mouse_dx += px - old_x;
                        self.wm.kvm_pending_mouse_dy += py - old_y;
                    }
                    self.wm.kvm_last_mouse_pos = Some((px, py));
                    self.wm.flush_kvm_mouse(false);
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
                // Show OSD when cursor enters edge zone
                if !self.wm.input_manager.active_edges().is_empty() {
                    if let Some(ref mut overlay) = self.wm.overlay {
                        overlay.show_osd();
                    }
                }
                // Store for egui forwarding
                self.wm.last_mouse_pos = Some((position.x as f32, position.y as f32));
            }
            WindowEvent::MouseInput { device_id: _, state, button, .. } => {
                // KVM mouse button forwarding (always when active — regardless of focus).
                // KVM consumes clicks on the target system; don't forward to egui.
                if self.wm.kvm_active_state() {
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

                let pos = self.wm.last_mouse_pos.unwrap_or((0.0, 0.0));
                let button_map = match button {
                    winit::event::MouseButton::Left => Some(egui::PointerButton::Primary),
                    winit::event::MouseButton::Right => Some(egui::PointerButton::Secondary),
                    winit::event::MouseButton::Middle => Some(egui::PointerButton::Middle),
                    _ => None,
                };
                if let Some(egui_button) = button_map {
                    let pressed = matches!(state, winit::event::ElementState::Pressed);
                    self.egui_ctx.input_mut(|input| {
                        input.events.push(egui::Event::PointerButton {
                            pos: egui::pos2(pos.0, pos.1),
                            button: egui_button,
                            pressed,
                            modifiers: egui::Modifiers::default(),
                        });
                    });
                }
            }
            WindowEvent::MouseWheel { device_id: _, delta, .. } => {
                // KVM scroll wheel forwarding (always when active — regardless of focus).
                if self.wm.kvm_active_state() {
                    let wheel_val = match delta {
                        winit::event::MouseScrollDelta::LineDelta(_, dy) => {
                            // Scale line delta to CH9329 mouse report units
                            (*dy as i32 * 4).max(-127_i32).min(127) as i8
                        }
                        winit::event::MouseScrollDelta::PixelDelta(pos) => {
                            // Pixel delta: scale by factor to approximate scroll magnitude
                            (pos.y as i32 * 4).max(-127_i32).min(127) as i8
                        }
                    };
                    self.wm.send_kvm_wheel(wheel_val);
                    // KVM consumes the scroll — don't pass to egui
                    return;
                }

                #[allow(unused_assignments)]
                let mut x = 0.0;
                #[allow(unused_assignments)]
                let mut y = 0.0;
                match delta {
                    winit::event::MouseScrollDelta::LineDelta(dx, dy) => {
                        // Approximate line scroll as ~40px per line
                        x = dx * 40.0;
                        y = dy * 40.0;
                    }
                    winit::event::MouseScrollDelta::PixelDelta(pos) => {
                        x = pos.x as f32;
                        y = pos.y as f32;
                    }
                }
                self.egui_ctx.input_mut(|input| {
                    input.events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: egui::vec2(x, y),
                        phase: egui::TouchPhase::Move,
                        modifiers: egui::Modifiers::default(),
                    });
                });
            }
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, cmd: WindowCommand) {
        match cmd {
            WindowCommand::Shutdown => {
                // Best-effort KVM cleanup before exit: release any keys the
                // user may still be holding down and stop forwarding on the
                // current target. Errors are ignored (the app is exiting);
                // never block the event loop — try_send only.
                if self.wm.kvm_active_state() {
                    if let Some(ref tx) = self.wm.get_kvm_sender() {
                        let _ = tx.try_send(input_forwarder::CH9329Message {
                            id: 0,
                            command: input_forwarder::Command::ReleaseAll,
                        });
                        let _ = tx.try_send(input_forwarder::CH9329Message {
                            id: 0,
                            command: input_forwarder::Command::ToggleForward(false),
                        });
                        debug!("KVM: Shutdown — best-effort ReleaseAll + ToggleForward(false) sent");
                    }
                }
                _event_loop.exit();
            }
            _ => { self.handle_window_command(cmd); }
        }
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

        // Retry pending must-deliver KVM commands (key releases, ReleaseAll,
        // mouse button reports) and leftover coalesced mouse motion. These are
        // critical and must not be dropped; retry until successful or
        // disconnected.
        self.wm.retry_pending_kvm_must_deliver();

        // Update instability indicator based on recent frame drop rate
        self.wm.update_instability_indicator();

        // Set the next wake-up time to ~16ms from now (one frame at 60fps).
        // This ensures the event loop sleeps when idle but wakes periodically
        // to check for pending frames. If a redraw is requested via the proxy,
        // it will wake immediately.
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

    /// Apply cursor visibility to the winit window.
    fn apply_cursor_visibility(&mut self) {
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
        let mut attrs = winit::window::WindowAttributes::default()
            .with_title(&self.config.title)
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

/// Decide whether a keyboard event should trigger a local app shortcut
/// (q double-tap quit, Ctrl+C, Escape, Ctrl+S screenshot, digit feed select,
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

/// Whether a best-effort mouse report may be sent given the channel's current
/// length and capacity. Must-deliver commands (key releases, ReleaseAll)
/// need headroom, so motion is only sent while the channel is less than half
/// full — with a floor of 1 so a capacity-1 channel can still send when empty.
/// Pure helper — no state, unit-testable in isolation.
fn mouse_send_allowed(len: usize, capacity: usize) -> bool {
    let limit = std::cmp::max(1, capacity / 2);
    len < limit
}

#[cfg(test)]
mod tests {
    use super::{

        apply_key_press_supersede, clamp_to_i8_with_remainder, cycle_feed_index,
        local_shortcut_allowed, mouse_send_allowed, next_mouse_report, rect_uniform_offset,
        rect_vert_offset, AppConfig, WindowConfig, WindowManager, MAX_RECTS, RECT_UNIFORM_SLOT,
        RECT_VERT_SLOT,
    };

    /// Regression: the overlay uniform binding must be RECT_UNIFORM_SIZE, not
    /// the whole pool buffer. With a full-buffer binding, any dynamic offset
    /// past slot 0 fails wgpu validation (`offset + size > buffer size`),
    /// which panics (abort in release) as soon as a frame draws 2+ rects.
    /// Uses a real adapter; skips when the host has none.
    #[test]
    fn test_overlay_multiple_rects_pass_wgpu_validation() {
        let instance = wgpu::Instance::default();
        let adapter = match futures::executor::block_on(
            instance.request_adapter(&wgpu::RequestAdapterOptions::default()),
        ) {
            Ok(a) => a,
            Err(_) => {
                eprintln!("no wgpu adapter on this host — skipping");
                return;
            }
        };
        let (device, queue) = futures::executor::block_on(
            adapter.request_device(&wgpu::DeviceDescriptor::default()),
        )
        .expect("request_device");

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("overlay-test-target"),
            size: wgpu::Extent3d { width: 64, height: 64, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());

        let mut overlay = super::OverlayRenderer::new(&device, &queue, format);
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        overlay.begin_frame();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        for i in 0..3 {
            encoder = overlay.draw_rect(
                encoder,
                format,
                &view,
                (i as f32 * 10.0, 0.0),
                (8.0, 8.0),
                [1.0, 0.0, 0.0, 1.0],
                (64.0, 64.0),
            );
        }
        queue.submit(Some(encoder.finish()));
        let err = futures::executor::block_on(scope.pop());
        assert!(err.is_none(), "overlay rects failed wgpu validation: {err:?}");
    }
    use winit::event::ElementState;

    #[test]
    fn test_rect_slot_pool_offsets() {
        // OverlayRenderer's fixed pool: each rect gets its own vertex slot and
        // 256-byte-aligned uniform slot so queue.write_buffer updates at submit
        // time don't clobber earlier rects in the same frame.
        assert_eq!(rect_vert_offset(0), 0);
        assert_eq!(rect_vert_offset(1), 32);
        assert_eq!(rect_vert_offset(MAX_RECTS - 1), 15 * 32);
        assert_eq!(rect_uniform_offset(0), 0);
        assert_eq!(rect_uniform_offset(1), 256);
        assert_eq!(rect_uniform_offset(MAX_RECTS - 1), 15 * 256);
        // Uniform slots must satisfy wgpu's 256-byte dynamic-offset alignment.
        for slot in 0..MAX_RECTS {
            assert_eq!(rect_uniform_offset(slot) % 256, 0);
        }
        // Pool size covers every slot exactly.
        assert_eq!(MAX_RECTS as u64 * RECT_VERT_SLOT, 512);
        assert_eq!(MAX_RECTS as u64 * RECT_UNIFORM_SLOT, 4096);
        assert!(rect_vert_offset(MAX_RECTS) >= MAX_RECTS as u64 * RECT_VERT_SLOT);
        assert!(rect_uniform_offset(MAX_RECTS) >= MAX_RECTS as u64 * RECT_UNIFORM_SLOT);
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
        wm.pending_old_target_releases.push(full_tx);
        wm.pending_old_target_releases.push(dead_tx);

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
}


