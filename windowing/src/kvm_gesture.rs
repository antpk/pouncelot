//! KVM toggle-control gestures: hold Right Ctrl, hold both mouse buttons,
//! or press Right Ctrl three times.
//!
//! [`HoldGesture`] tracks the two hold gestures with caller-supplied
//! timestamps — it never reads the clock, so tests drive it with synthetic
//! times and the event loop supplies the real clock from its wake-up tick.
//! [`CtrlGestureDetector`] tracks the triple-Ctrl press: three separate Ctrl
//! key-down events within a configurable time window. Both toggle the KVM
//! forwarding state (passive ↔ active) when their gesture completes.
//!
//! Auto-repeat events are ignored by both detectors — only distinct key-down
//! presses advance the gesture.

use std::time::{Duration, Instant};

use input_forwarder::protocol::InputKey;
use log::{debug, error, info, warn};
use pouncelot_config::{KvmGesture, KVM_HOLD_SECONDS_RANGE};
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

// ============================================================
// KVM State
// ============================================================

/// The KVM (keyboard/video/mouse) forwarding state of a target system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvmState {
    /// Local keyboard and mouse control.
    Passive,
    /// Remote keyboard and mouse control forwarded to CH9329.
    Active,
}

impl Default for KvmState {
    fn default() -> Self { KvmState::Passive }
}

// ============================================================
// Triple-Ctrl Gesture Detector
// ============================================================

/// Triple-Ctrl gesture detector.
///
/// Tracks a sequence of Ctrl key-presses and toggles KVM state when
/// three presses occur within the configured time window.
pub struct CtrlGestureDetector {
    /// When the first Ctrl press of the current sequence started.
    sequence_start: Option<Instant>,
    /// Number of Ctrl presses so far in the current sequence (0-2).
    /// 0 means no active sequence.
    press_count: u8,
    /// Timeout window for the full three-press sequence.
    timeout: Duration,
}

impl CtrlGestureDetector {
    /// Create a new gesture detector with the given timeout window.
    pub fn new(timeout: Duration) -> Self {
        Self {
            sequence_start: None,
            press_count: 0,
            timeout,
        }
    }

    /// The current timeout window for three-press detection.
    pub fn window_duration(&self) -> Duration {
        self.timeout
    }

    /// Set the timeout window for three-press detection.
    pub fn set_window_duration(&mut self, duration: Duration) {
        self.timeout = duration;
    }

    /// Handle a Ctrl key press.
    ///
    /// Returns the new KVM state if a triple-press completes, or `None` otherwise.
    pub fn on_ctrl_press(&mut self, current_state: KvmState) -> Option<KvmState> {
        let now = Instant::now();

        match (self.sequence_start, self.press_count) {
            // No active sequence — start one.
            (None, _) => {
                self.sequence_start = Some(now);
                self.press_count = 1;
            }
            // First press received.
            (Some(start), 1) if now.duration_since(start) <= self.timeout => {
                self.press_count = 2;
            }
            (Some(_start), 1) => {
                // Timeout expired — reset.
                self.sequence_start = Some(now);
                self.press_count = 1;
            }
            // Second press received.
            (Some(start), 2) if now.duration_since(start) <= self.timeout => {
                // Triple press complete! Toggle KVM state and reset the counter.
                let new_state = match current_state {
                    KvmState::Passive => KvmState::Active,
                    KvmState::Active => KvmState::Passive,
                };
                self.press_count = 0;
                self.sequence_start = None;
                return Some(new_state);
            }
            (Some(_start), 2) => {
                // Timeout expired — reset.
                self.sequence_start = Some(now);
                self.press_count = 1;
            }
            // Should never happen, but be safe.
            (_, _) => {
                self.sequence_start = Some(now);
                self.press_count = 1;
            }
        }

        None
    }
}

// ============================================================
// Hold Gesture Detector
// ============================================================

/// The configured hold time, clamped: seconds outside
/// [`KVM_HOLD_SECONDS_RANGE`] (or NaN) become 1.0.
pub(crate) fn sanitize_hold_seconds(secs: f64) -> f64 {
    if KVM_HOLD_SECONDS_RANGE.contains(&secs) {
        secs
    } else {
        1.0
    }
}

/// Hold-to-toggle gesture detector: hold Right Ctrl or both mouse buttons
/// for the configured time, then toggle KVM state.
///
/// A pure detector: every method takes the caller's `Instant`, so tests
/// drive it with synthetic timestamps. `TripleRightCtrl` needs no hold
/// tracking ([`CtrlGestureDetector`] handles it) and is ignored here.
pub struct HoldGesture {
    gesture: KvmGesture,
    hold: Duration,
    started: Option<Instant>,
    /// The hold time was up at the last poll; the next one fires.
    due: bool,
    /// Pointer position (physical pixels) where a mouse hold began.
    start_pos: Option<(f32, f32)>,
    left_down: bool,
    right_down: bool,
}

impl HoldGesture {
    /// Create a detector for `gesture`. `hold_seconds` outside
    /// [`KVM_HOLD_SECONDS_RANGE`] (or NaN) becomes 1.0.
    pub fn new(gesture: KvmGesture, hold_seconds: f64) -> Self {
        Self {
            gesture,
            hold: Duration::from_secs_f64(sanitize_hold_seconds(hold_seconds)),
            started: None,
            due: false,
            start_pos: None,
            left_down: false,
            right_down: false,
        }
    }

    /// Switch gesture and hold time; any in-progress hold is cancelled.
    pub fn configure(&mut self, gesture: KvmGesture, hold_seconds: f64) {
        self.gesture = gesture;
        self.hold = Duration::from_secs_f64(sanitize_hold_seconds(hold_seconds));
        self.cancel();
    }

    /// Whether the detector already runs with `gesture` and `hold_seconds`
    /// (after clamping). Saving a config that changes nothing else must not
    /// reconfigure — that would cancel an in-progress hold.
    pub fn matches(&self, gesture: KvmGesture, hold_seconds: f64) -> bool {
        self.gesture == gesture
            && self.hold == Duration::from_secs_f64(sanitize_hold_seconds(hold_seconds))
    }

    /// The configured gesture.
    pub fn gesture(&self) -> KvmGesture {
        self.gesture
    }

    /// Cancel an in-progress hold. The button flags stay: they mirror the
    /// physical buttons, not the gesture.
    pub fn cancel(&mut self) {
        self.started = None;
        self.due = false;
        self.start_pos = None;
    }

    /// Whether the right mouse button is down.
    pub fn right_button_down(&self) -> bool {
        self.right_down
    }

    /// Full stop (window focus loss): cancel and forget the button flags.
    pub fn reset(&mut self) {
        self.cancel();
        self.left_down = false;
        self.right_down = false;
    }

    /// Feed a key event. `may_start` is whether a gesture may begin right
    /// now (window focused, no list open, control available).
    pub fn on_key(&mut self, code: Option<KeyCode>, pressed: bool, may_start: bool, now: Instant) {
        match self.gesture {
            KvmGesture::HoldRightCtrl => {
                if pressed {
                    if code == Some(KeyCode::ControlRight) {
                        if may_start {
                            self.started = Some(now);
                            self.due = false;
                        }
                    } else {
                        // Any other key press interrupts the hold.
                        self.cancel();
                    }
                } else if code == Some(KeyCode::ControlRight) {
                    // Letting go of Right Ctrl ends the hold; releases of
                    // other keys do nothing.
                    self.cancel();
                }
            }
            KvmGesture::HoldMouseButtons => {
                if pressed {
                    // Any key press interrupts the mouse hold.
                    self.cancel();
                }
            }
            KvmGesture::TripleRightCtrl => {}
        }
    }

    /// Feed a mouse button event. The button flags update for every
    /// gesture; the gesture logic only runs for the mouse hold.
    pub fn on_mouse_button(
        &mut self,
        button: MouseButton,
        pressed: bool,
        pos: Option<(f32, f32)>,
        may_start: bool,
        now: Instant,
    ) {
        match button {
            MouseButton::Left => self.left_down = pressed,
            MouseButton::Right => self.right_down = pressed,
            _ => {}
        }
        match self.gesture {
            KvmGesture::HoldMouseButtons => {
                if pressed {
                    if matches!(button, MouseButton::Left | MouseButton::Right) {
                        // The second button down completes the gesture.
                        if self.left_down && self.right_down && may_start {
                            self.started = Some(now);
                            self.due = false;
                            self.start_pos = pos;
                        }
                    } else {
                        // Any other button press interrupts the hold.
                        self.cancel();
                    }
                } else if matches!(button, MouseButton::Left | MouseButton::Right) {
                    // Letting go of either button ends the hold.
                    self.cancel();
                }
            }
            KvmGesture::HoldRightCtrl => {
                if pressed {
                    // A mouse press interrupts the Ctrl hold.
                    self.cancel();
                }
            }
            KvmGesture::TripleRightCtrl => {}
        }
    }

    /// Scrolling ends any hold.
    pub fn on_wheel(&mut self) {
        self.cancel();
    }

    /// Feed a pointer move (physical pixels). Only a running mouse hold
    /// cares: moving farther than `max_distance` from where the hold began
    /// cancels it; a hold that began without position info adopts this one.
    pub fn on_pointer_moved(&mut self, pos: (f32, f32), max_distance: f32) {
        if self.gesture != KvmGesture::HoldMouseButtons || self.started.is_none() {
            return;
        }
        match self.start_pos {
            Some((sx, sy)) => {
                let dx = pos.0 - sx;
                let dy = pos.1 - sy;
                if (dx * dx + dy * dy).sqrt() > max_distance {
                    self.cancel();
                }
            }
            None => self.start_pos = Some(pos),
        }
    }

    /// Check the hold time. Returns `true` ONCE when a hold reached its
    /// time, and cancels — a new press is needed before it can fire again.
    ///
    /// The first poll past the time only marks the hold as due and the next
    /// one fires: after a blocked event loop the release may still be unread,
    /// and it is read between two polls.
    pub fn poll(&mut self, now: Instant) -> bool {
        if self.due {
            self.cancel();
            return true;
        }
        self.due = self.started.is_some_and(|started| now.saturating_duration_since(started) >= self.hold);
        false
    }
}

// ============================================================
// Keyboard Forwarding
// ============================================================

/// Forward a single keyboard press to the CH9329 target.
///
/// Returns `true` only when the press report was ACCEPTED by the worker's
/// channel — i.e. it replaced the chip's latched keyboard state. Callers use
/// this to decide whether a still-pending key release is superseded (see
/// `apply_key_press_supersede` in window.rs). Skipped keys (Unknown,
/// CapsLock/ScrollLock) and failed sends (Full/Disconnected) return `false`:
/// no report reached the chip, so pending releases stay valid.
pub fn forward_keyboard_input(
    code: &winit::keyboard::KeyCode,
    mod_byte: u8,
    tx: &crossbeam_channel::Sender<input_forwarder::CH9329Message>,
) -> bool {
    let input_key = keycode_to_input_key(code);
    if input_key == InputKey::Unknown {
        warn!("KVM forward: KeyCode {:?} mapped to Unknown — key not forwarded", code);
        return false;
    }

    // Skip only the keys that have no meaning on the target
    // (toggle/functional keys like CapsLock, ScrollLock)
    if input_key == InputKey::CapsLock || input_key == InputKey::ScrollLock {
        debug!("KVM forward: skipping functional key {:?} (input_key={:?})", code, input_key);
        return false;
    }

    let hid_code = input_key.hid_scan_code();
    info!("KVM forward: KeyCode={:?} InputKey HID scan code=0x{:02X} mod=0x{:02X}", code, hid_code, mod_byte);
    match tx.try_send(input_forwarder::CH9329Message {
        id: 0,
        command: input_forwarder::Command::SendKeys {
            key_code: hid_code,
            modifier: mod_byte,
        },
    }) {
        Ok(()) => {
            debug!("KVM forward sent: code={:?} hid=0x{:02X} mod=0x{:02X}", code, hid_code, mod_byte);
            true
        }
        Err(crossbeam_channel::TrySendError::Full(_)) => {
            warn!("KVM forward: channel FULL — dropped key {:?} (hid=0x{:02X}, mod=0x{:02X}). KVM may be overloaded.", code, hid_code, mod_byte);
            false
        }
        Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
            error!("KVM forward: channel DISCONNECTED — worker thread dead? key {:?} dropped", code);
            false
        }
    }
}

/// Convert a winit KeyCode to an InputKey.
fn keycode_to_input_key(code: &winit::keyboard::KeyCode) -> InputKey {
    use winit::keyboard::KeyCode;
    match code {
        KeyCode::Backquote => InputKey::Grave,
        KeyCode::Digit1 => InputKey::Digit1,
        KeyCode::Digit2 => InputKey::Digit2,
        KeyCode::Digit3 => InputKey::Digit3,
        KeyCode::Digit4 => InputKey::Digit4,
        KeyCode::Digit5 => InputKey::Digit5,
        KeyCode::Digit6 => InputKey::Digit6,
        KeyCode::Digit7 => InputKey::Digit7,
        KeyCode::Digit8 => InputKey::Digit8,
        KeyCode::Digit9 => InputKey::Digit9,
        KeyCode::Digit0 => InputKey::Digit0,
        KeyCode::KeyA => InputKey::KeyA,
        KeyCode::KeyB => InputKey::KeyB,
        KeyCode::KeyC => InputKey::KeyC,
        KeyCode::KeyD => InputKey::KeyD,
        KeyCode::KeyE => InputKey::KeyE,
        KeyCode::KeyF => InputKey::KeyF,
        KeyCode::KeyG => InputKey::KeyG,
        KeyCode::KeyH => InputKey::KeyH,
        KeyCode::KeyI => InputKey::KeyI,
        KeyCode::KeyJ => InputKey::KeyJ,
        KeyCode::KeyK => InputKey::KeyK,
        KeyCode::KeyL => InputKey::KeyL,
        KeyCode::KeyM => InputKey::KeyM,
        KeyCode::KeyN => InputKey::KeyN,
        KeyCode::KeyO => InputKey::KeyO,
        KeyCode::KeyP => InputKey::KeyP,
        KeyCode::KeyQ => InputKey::KeyQ,
        KeyCode::KeyR => InputKey::KeyR,
        KeyCode::KeyS => InputKey::KeyS,
        KeyCode::KeyT => InputKey::KeyT,
        KeyCode::KeyU => InputKey::KeyU,
        KeyCode::KeyV => InputKey::KeyV,
        KeyCode::KeyW => InputKey::KeyW,
        KeyCode::KeyX => InputKey::KeyX,
        KeyCode::KeyY => InputKey::KeyY,
        KeyCode::KeyZ => InputKey::KeyZ,
        KeyCode::Tab => InputKey::Tab,
        KeyCode::Enter => InputKey::Return,
        KeyCode::Space => InputKey::Space,
        KeyCode::Backspace => InputKey::Backspace,
        KeyCode::Escape => InputKey::Escape,
        KeyCode::Insert => InputKey::Insert,
        KeyCode::Delete => InputKey::Delete,
        KeyCode::Home => InputKey::Home,
        KeyCode::End => InputKey::End,
        KeyCode::PageUp => InputKey::PageUp,
        KeyCode::PageDown => InputKey::PageDown,
        KeyCode::ArrowUp => InputKey::UpArrow,
        KeyCode::ArrowDown => InputKey::DownArrow,
        KeyCode::ArrowLeft => InputKey::LeftArrow,
        KeyCode::ArrowRight => InputKey::RightArrow,
        KeyCode::F1 => InputKey::F1,
        KeyCode::F2 => InputKey::F2,
        KeyCode::F3 => InputKey::F3,
        KeyCode::F4 => InputKey::F4,
        KeyCode::F5 => InputKey::F5,
        KeyCode::F6 => InputKey::F6,
        KeyCode::F7 => InputKey::F7,
        KeyCode::F8 => InputKey::F8,
        KeyCode::F9 => InputKey::F9,
        KeyCode::F10 => InputKey::F10,
        KeyCode::F11 => InputKey::F11,
        KeyCode::F12 => InputKey::F12,
        KeyCode::PrintScreen => InputKey::PrintScreen,
        KeyCode::ScrollLock => InputKey::ScrollLock,
        // CapsLock has an InputKey variant so the functional-key skip in
        // forward_keyboard_input applies to it; without this arm it would
        // fall through to Unknown and log a spurious warning.
        KeyCode::CapsLock => InputKey::CapsLock,
        KeyCode::Comma => InputKey::Comma,
        KeyCode::Period => InputKey::Period,
        KeyCode::Slash => InputKey::Slash,
        KeyCode::Semicolon => InputKey::Semicolon,
        KeyCode::Minus => InputKey::Minus,
        KeyCode::Equal => InputKey::Equals,
        KeyCode::BracketLeft => InputKey::LeftBracket,
        KeyCode::BracketRight => InputKey::RightBracket,
        KeyCode::Backslash => InputKey::Backslash,
        KeyCode::Quote => InputKey::SingleQuote,
        _ => InputKey::Unknown,
    }
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ---- HoldGesture ----

    /// Base time for the synthetic clock; the detector never reads the real
    /// one, so every test uses `base + Duration` offsets.
    fn base() -> Instant {
        Instant::now()
    }

    fn press_ctrl(d: &mut HoldGesture, may_start: bool, at: Instant) {
        d.on_key(Some(KeyCode::ControlRight), true, may_start, at);
    }

    #[test]
    fn hold_right_ctrl_fires_once_at_the_hold_time() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        press_ctrl(&mut d, true, t);
        // Just short of the hold time: nothing.
        assert!(!fires(&mut d, t + Duration::from_millis(999)));
        // At the hold time: fires, once.
        assert!(fires(&mut d, t + Duration::from_secs(1)));
        // No second fire without a new press.
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
        press_ctrl(&mut d, true, t + Duration::from_secs(6));
        assert!(fires(&mut d, t + Duration::from_secs(7)));
    }

    /// Whether the hold fires at `now`: due at one poll, fired at the next.
    fn fires(d: &mut HoldGesture, now: Instant) -> bool {
        d.poll(now) || d.poll(now)
    }

    #[test]
    fn a_release_still_unread_when_the_time_is_up_stops_the_hold() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        press_ctrl(&mut d, true, t);
        // Drawing blocked the loop for two seconds; the poll comes first.
        let late = t + Duration::from_secs(2);
        assert!(!d.poll(late));
        d.on_key(Some(KeyCode::ControlRight), false, true, late);
        assert!(!d.poll(late) && !d.poll(late));
        // Without a release it fires, and a new press starts from zero.
        press_ctrl(&mut d, true, t);
        assert!(!d.poll(late) && d.poll(late));
        press_ctrl(&mut d, true, late);
        assert!(!d.poll(late) && !d.poll(late));
    }

    #[test]
    fn hold_right_ctrl_needs_may_start() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        press_ctrl(&mut d, false, t);
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn hold_right_ctrl_release_cancels() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        press_ctrl(&mut d, true, t);
        d.on_key(Some(KeyCode::ControlRight), false, true, t + Duration::from_millis(500));
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn hold_right_ctrl_other_key_press_cancels() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        press_ctrl(&mut d, true, t);
        d.on_key(Some(KeyCode::KeyA), true, true, t + Duration::from_millis(100));
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn hold_right_ctrl_other_key_release_does_nothing() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        press_ctrl(&mut d, true, t);
        d.on_key(Some(KeyCode::KeyA), false, true, t + Duration::from_millis(100));
        // The hold survived the unrelated release.
        assert!(fires(&mut d, t + Duration::from_secs(1)));
    }

    #[test]
    fn mouse_hold_fires_when_both_buttons_go_down() {
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        let t = base();
        d.on_mouse_button(MouseButton::Left, true, Some((10.0, 10.0)), true, t);
        // One button is not a hold.
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
        d.on_mouse_button(MouseButton::Right, true, Some((10.0, 10.0)), true, t);
        assert!(fires(&mut d, t + Duration::from_secs(1)));
        assert!(!fires(&mut d, t + Duration::from_secs(5)), "fires once");
    }

    #[test]
    fn mouse_hold_release_early_cancels() {
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        let t = base();
        d.on_mouse_button(MouseButton::Left, true, Some((0.0, 0.0)), true, t);
        d.on_mouse_button(MouseButton::Right, true, Some((0.0, 0.0)), true, t);
        d.on_mouse_button(MouseButton::Left, false, None, true, t + Duration::from_millis(500));
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn mouse_hold_other_button_press_cancels() {
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        let t = base();
        d.on_mouse_button(MouseButton::Left, true, Some((0.0, 0.0)), true, t);
        d.on_mouse_button(MouseButton::Right, true, Some((0.0, 0.0)), true, t);
        d.on_mouse_button(MouseButton::Middle, true, None, true, t + Duration::from_millis(100));
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn mouse_hold_needs_may_start() {
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        let t = base();
        d.on_mouse_button(MouseButton::Left, true, Some((0.0, 0.0)), false, t);
        d.on_mouse_button(MouseButton::Right, true, Some((0.0, 0.0)), false, t);
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn any_key_press_cancels_the_mouse_hold() {
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        let t = base();
        d.on_mouse_button(MouseButton::Left, true, Some((0.0, 0.0)), true, t);
        d.on_mouse_button(MouseButton::Right, true, Some((0.0, 0.0)), true, t);
        d.on_key(Some(KeyCode::ControlRight), true, true, t + Duration::from_millis(100));
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn mouse_press_cancels_the_ctrl_hold() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        press_ctrl(&mut d, true, t);
        d.on_mouse_button(MouseButton::Left, true, None, true, t + Duration::from_millis(100));
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn wheel_cancels_any_hold() {
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        let t = base();
        d.on_mouse_button(MouseButton::Left, true, Some((0.0, 0.0)), true, t);
        d.on_mouse_button(MouseButton::Right, true, Some((0.0, 0.0)), true, t);
        d.on_wheel();
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn pointer_move_far_cancels_the_mouse_hold() {
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        let t = base();
        d.on_mouse_button(MouseButton::Left, true, Some((100.0, 100.0)), true, t);
        d.on_mouse_button(MouseButton::Right, true, Some((100.0, 100.0)), true, t);
        // A small move keeps the hold.
        d.on_pointer_moved((105.0, 103.0), 12.0);
        // Farther than max_distance cancels it.
        d.on_pointer_moved((100.0 + 12.1, 100.0), 12.0);
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn pointer_move_near_keeps_the_mouse_hold() {
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        let t = base();
        d.on_mouse_button(MouseButton::Left, true, Some((100.0, 100.0)), true, t);
        d.on_mouse_button(MouseButton::Right, true, Some((100.0, 100.0)), true, t);
        d.on_pointer_moved((105.0, 108.0), 12.0);
        assert!(fires(&mut d, t + Duration::from_secs(1)));
    }

    #[test]
    fn pointer_move_adopts_a_missing_start_pos() {
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        let t = base();
        // The hold began without position info (no CursorMoved yet).
        d.on_mouse_button(MouseButton::Left, true, None, true, t);
        d.on_mouse_button(MouseButton::Right, true, None, true, t);
        // The first move adopts the position instead of cancelling.
        d.on_pointer_moved((50.0, 50.0), 12.0);
        assert!(fires(&mut d, t + Duration::from_secs(1)));
    }

    #[test]
    fn pointer_move_is_ignored_for_a_ctrl_hold() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        press_ctrl(&mut d, true, t);
        d.on_pointer_moved((1000.0, 1000.0), 12.0);
        assert!(fires(&mut d, t + Duration::from_secs(1)));
    }

    #[test]
    fn pointer_move_is_ignored_when_no_mouse_hold_runs() {
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        let t = base();
        // Nothing pressed: moves change nothing.
        d.on_pointer_moved((1000.0, 1000.0), 12.0);
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn cancel_keeps_the_button_flags_reset_clears_them() {
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        let t = base();
        d.on_mouse_button(MouseButton::Left, true, Some((0.0, 0.0)), true, t);
        d.on_mouse_button(MouseButton::Right, true, Some((0.0, 0.0)), true, t);
        d.cancel();
        assert!(d.left_down && d.right_down, "cancel keeps the physical button state");
        assert!(d.started.is_none() && d.start_pos.is_none());
        d.reset();
        assert!(!d.left_down && !d.right_down, "reset forgets the button flags");
    }

    #[test]
    fn configure_switches_gesture_and_cancels() {
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        let t = base();
        d.on_mouse_button(MouseButton::Left, true, Some((0.0, 0.0)), true, t);
        d.on_mouse_button(MouseButton::Right, true, Some((0.0, 0.0)), true, t);
        d.configure(KvmGesture::HoldRightCtrl, 2.0);
        assert!(!fires(&mut d, t + Duration::from_secs(5)), "configure cancels the in-progress hold");
        press_ctrl(&mut d, true, t + Duration::from_secs(6));
        assert!(!fires(&mut d, t + Duration::from_secs(7)), "the new hold time applies");
        assert!(fires(&mut d, t + Duration::from_secs(8)));
    }

    #[test]
    fn hold_seconds_out_of_range_or_nan_become_one() {
        assert_eq!(HoldGesture::new(KvmGesture::HoldRightCtrl, 0.0).hold, Duration::from_secs(1));
        assert_eq!(HoldGesture::new(KvmGesture::HoldRightCtrl, 5.1).hold, Duration::from_secs(1));
        assert_eq!(HoldGesture::new(KvmGesture::HoldMouseButtons, f64::NAN).hold, Duration::from_secs(1));
        // The range endpoints are kept.
        assert_eq!(HoldGesture::new(KvmGesture::HoldRightCtrl, 0.3).hold, Duration::from_secs_f64(0.3));
        assert_eq!(HoldGesture::new(KvmGesture::HoldRightCtrl, 5.0).hold, Duration::from_secs(5));
    }

    #[test]
    fn matches_compares_gesture_and_clamped_seconds() {
        let d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        assert!(d.matches(KvmGesture::HoldRightCtrl, 1.0));
        assert!(!d.matches(KvmGesture::HoldMouseButtons, 1.0));
        assert!(!d.matches(KvmGesture::HoldRightCtrl, 2.0));
        // An out-of-range value clamps to 1.0 — it matches the running hold.
        assert!(d.matches(KvmGesture::HoldRightCtrl, 99.0));
        assert!(d.matches(KvmGesture::HoldRightCtrl, f64::NAN));
    }

    #[test]
    fn triple_right_ctrl_ignores_holds() {
        let mut d = HoldGesture::new(KvmGesture::TripleRightCtrl, 1.0);
        let t = base();
        press_ctrl(&mut d, true, t);
        d.on_mouse_button(MouseButton::Left, true, Some((0.0, 0.0)), true, t);
        d.on_mouse_button(MouseButton::Right, true, Some((0.0, 0.0)), true, t);
        d.on_key(Some(KeyCode::ControlRight), true, true, t);
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    // ---- CtrlGestureDetector ----

    #[test]
    fn test_single_press_does_not_toggle() {
        let mut detector = CtrlGestureDetector::new(Duration::from_secs(1));
        assert!(detector.on_ctrl_press(KvmState::Passive).is_none());
        assert!(detector.on_ctrl_press(KvmState::Active).is_none());
    }

    #[test]
    fn test_keycode_to_input_key_mappings() {
        use winit::keyboard::KeyCode;
        // Regression: KeyCode::Minus used to fall through to InputKey::Unknown,
        // so '-' was never forwarded to the CH9329 target (HID 0x2D).
        assert_eq!(keycode_to_input_key(&KeyCode::Minus), InputKey::Minus);
        // Backquote maps to Grave (HID 0x35) — the US-layout backtick key.
        assert_eq!(keycode_to_input_key(&KeyCode::Backquote), InputKey::Grave);
        // CapsLock has an InputKey variant so the functional-key skip applies
        // instead of an Unknown-key warning.
        assert_eq!(keycode_to_input_key(&KeyCode::CapsLock), InputKey::CapsLock);
        // Keys without a HID counterpart must not map to GUI — the Super/Meta
        // keys (winit names them SuperLeft/SuperRight) are deliberately
        // left unmapped.
        assert_eq!(keycode_to_input_key(&KeyCode::SuperLeft), InputKey::Unknown);
        assert_eq!(keycode_to_input_key(&KeyCode::SuperRight), InputKey::Unknown);
    }

    #[test]
    fn test_forward_keyboard_input_accepted_returns_true() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let accepted = forward_keyboard_input(&winit::keyboard::KeyCode::KeyA, 0x02, &tx);
        assert!(
            accepted,
            "a press accepted by an open channel must report accepted"
        );
        match rx.try_recv() {
            Ok(msg) => match msg.command {
                input_forwarder::Command::SendKeys { key_code, modifier } => {
                    assert_eq!(key_code, InputKey::KeyA.hid_scan_code());
                    assert_eq!(modifier, 0x02);
                }
                _ => panic!("expected a SendKeys command"),
            },
            Err(_) => panic!("expected a message on the channel"),
        }
    }

    #[test]
    fn test_forward_keyboard_input_full_returns_false() {
        // Bounded channel with room for one message, filled: the next press
        // hits Full. An unaccepted press must NOT supersede a pending
        // release — the chip never saw the press.
        let (tx, _rx) = crossbeam_channel::bounded(1);
        let filler = input_forwarder::CH9329Message {
            id: 0,
            command: input_forwarder::Command::ReleaseAll,
        };
        assert!(tx.try_send(filler).is_ok());
        assert!(!forward_keyboard_input(&winit::keyboard::KeyCode::KeyA, 0, &tx));
    }

    #[test]
    fn test_forward_keyboard_input_skipped_key_returns_false() {
        // CapsLock is deliberately skipped: no report is sent, so the chip
        // state is unchanged and a pending release stays valid.
        let (tx, rx) = crossbeam_channel::unbounded();
        assert!(!forward_keyboard_input(
            &winit::keyboard::KeyCode::CapsLock,
            0,
            &tx
        ));
        assert!(rx.is_empty(), "a skipped key must not send anything");
    }
}
