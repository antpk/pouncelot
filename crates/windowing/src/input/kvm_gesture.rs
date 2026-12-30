//! KVM toggle-control gestures: hold Right Ctrl, hold both mouse buttons,
//! or press Right Ctrl three times. And quitting: hold Esc or Q.
//!
//! [`HoldGesture`] tracks everything that is held with caller-supplied
//! timestamps — it never reads the clock, so tests drive it with synthetic
//! times and the event loop supplies the real clock from its wake-up tick.
//! [`CtrlGestureDetector`] tracks the triple-Ctrl press: three separate Ctrl
//! key-down events within a configurable time window. The control gestures
//! toggle the KVM forwarding state (passive ↔ active) when their gesture completes.
//!
//! Auto-repeat events are ignored by both detectors — only distinct key-down
//! presses advance the gesture.

use std::time::{Duration, Instant};

use input_forwarder::protocol::InputKey;
use log::{debug, error, info, warn};
use pouncelot_config::{KvmGesture, KVM_HOLD_SECONDS_RANGE};
use winit::event::MouseButton;
use winit::keyboard::{KeyCode, PhysicalKey};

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

/// A key that quits when held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitKey {
    Esc,
    Q,
}

impl QuitKey {
    /// The key's name as the notices show it.
    pub fn name(self) -> &'static str {
        match self {
            QuitKey::Esc => "Esc",
            QuitKey::Q => "Q",
        }
    }
}

/// What a hold does when its time is up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// Starts or stops control.
    Control,
    /// Closes the app.
    Quit(QuitKey),
}

/// What letting go of a quit key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LetGo {
    /// Too early to quit: a tap.
    Tapped(QuitKey),
    /// The hold time was up: quit.
    Quit(QuitKey),
}

/// The hold in progress.
#[derive(Debug, Clone, Copy)]
struct Hold {
    what: Held,
    started: Instant,
    /// The time was up at the last poll; the next one completes the hold.
    due: bool,
    /// A completed quit hold: letting go of the key quits.
    complete: bool,
    /// The key held, by position: its release may type something else.
    key: Option<KeyCode>,
    /// Pointer position (physical pixels) where a mouse hold began.
    start_pos: Option<(f32, f32)>,
}

/// Hold detector: Right Ctrl or both mouse buttons held for the configured
/// time toggle KVM state, Esc or Q held as long quit. Only one hold runs at
/// a time.
///
/// A pure detector: every method takes the caller's `Instant`, so tests
/// drive it with synthetic timestamps. `TripleRightCtrl` needs no hold
/// tracking ([`CtrlGestureDetector`] handles it), so only quitting is a hold
/// then.
pub struct HoldGesture {
    gesture: KvmGesture,
    hold: Duration,
    running: Option<Hold>,
    left_down: bool,
    right_down: bool,
    /// Keys the caller reported down, by physical key.
    keys_down: Vec<PhysicalKey>,
    /// When a Right Ctrl press was blocked by another key being down.
    blocked: Option<Instant>,
}

impl HoldGesture {
    /// Create a detector for `gesture`. `hold_seconds` outside
    /// [`KVM_HOLD_SECONDS_RANGE`] (or NaN) becomes 1.0.
    pub fn new(gesture: KvmGesture, hold_seconds: f64) -> Self {
        Self {
            gesture,
            hold: Duration::from_secs_f64(sanitize_hold_seconds(hold_seconds)),
            running: None,
            left_down: false,
            right_down: false,
            keys_down: Vec::with_capacity(16),
            blocked: None,
        }
    }

    /// Remember a key the caller saw go down or up, by physical key.
    /// A press adds the key if it is not there; a release removes it.
    pub fn note_key(&mut self, key: PhysicalKey, pressed: bool) {
        if pressed {
            if !self.keys_down.contains(&key) {
                self.keys_down.push(key);
            }
        } else {
            self.keys_down.retain(|k| *k != key);
        }
    }

    /// Forget every counted key: they may have been lost with the window.
    pub fn forget_keys(&mut self) {
        self.keys_down.clear();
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

    /// How long a hold takes.
    pub fn hold_time(&self) -> Duration {
        self.hold
    }

    /// The hold in progress and when it began.
    pub fn running(&self) -> Option<(Held, Instant)> {
        self.running.map(|hold| (hold.what, hold.started))
    }

    /// Whether the right mouse button is down.
    pub fn right_button_down(&self) -> bool {
        self.right_down
    }

    /// Cancel an in-progress hold. The button flags stay: they mirror the
    /// physical buttons, not the gesture.
    pub fn cancel(&mut self) {
        self.running = None;
        self.blocked = None;
    }

    /// Full stop (window focus loss): cancel and forget the button flags.
    pub fn reset(&mut self) {
        self.cancel();
        self.left_down = false;
        self.right_down = false;
    }

    fn start(&mut self, what: Held, key: Option<KeyCode>, start_pos: Option<(f32, f32)>, now: Instant) {
        self.running = Some(Hold { what, started: now, due: false, complete: false, key, start_pos });
    }

    /// Feed a key event. `may_start` is whether a control gesture may begin
    /// right now (window focused, no list open, control available). A press
    /// ends whatever was held. Letting go of a quit key returns what that
    /// does. Quitting waits for it: with the window gone, the repeats of a
    /// key still down would be typed into the next app.
    pub fn on_key(&mut self, code: Option<KeyCode>, pressed: bool, may_start: bool, now: Instant) -> Option<LetGo> {
        if pressed {
            self.cancel();
            if self.gesture == KvmGesture::HoldRightCtrl && code == Some(KeyCode::ControlRight) && may_start {
                // Another key down first: no hold, but remember the block.
                let other_down = self
                    .keys_down
                    .iter()
                    .any(|k| *k != PhysicalKey::Code(KeyCode::ControlRight));
                if other_down {
                    self.blocked = Some(now);
                } else {
                    self.start(Held::Control, code, None, now);
                }
            }
            return None;
        }
        // A Right Ctrl release ends a blocked press: after a full blocked
        // hold the counted keys may be stale, so forget them.
        if self.gesture == KvmGesture::HoldRightCtrl && code == Some(KeyCode::ControlRight) {
            if let Some(blocked_at) = self.blocked.take() {
                if now.saturating_duration_since(blocked_at) >= self.hold {
                    self.forget_keys();
                }
            }
        }
        // Releases of other keys do nothing. A mouse hold has no key.
        let hold = self.running.filter(|hold| hold.key == code && !hold.is_mouse_hold(self.gesture))?;
        self.cancel();
        match hold.what {
            Held::Quit(key) if hold.complete => Some(LetGo::Quit(key)),
            Held::Quit(key) => Some(LetGo::Tapped(key)),
            Held::Control => None,
        }
    }

    /// Begin holding a quit key. The caller has fed the press to
    /// [`Self::on_key`] and knows the key is free to quit.
    pub fn start_quit(&mut self, key: QuitKey, code: Option<KeyCode>, now: Instant) {
        self.start(Held::Quit(key), code, None, now);
    }

    /// Feed a mouse button event. The button flags update for every
    /// gesture. A press ends whatever was held; the second of left and right
    /// going down begins the mouse hold.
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
        let left_or_right = matches!(button, MouseButton::Left | MouseButton::Right);
        if pressed {
            self.cancel();
            let both = left_or_right && self.left_down && self.right_down;
            if self.gesture == KvmGesture::HoldMouseButtons && both && may_start {
                self.start(Held::Control, None, pos, now);
            }
        } else if left_or_right && self.running.is_some_and(|hold| hold.is_mouse_hold(self.gesture)) {
            // Letting go of either button ends the hold.
            self.cancel();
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
        let gesture = self.gesture;
        let Some(hold) = self.running.as_mut().filter(|hold| hold.is_mouse_hold(gesture)) else {
            return;
        };
        let (sx, sy) = *hold.start_pos.get_or_insert(pos);
        if (pos.0 - sx).hypot(pos.1 - sy) > max_distance {
            self.cancel();
        }
    }

    /// Check the hold time. Returns true ONCE when a control hold reached its
    /// time, and cancels — a new press is needed before it can fire again. A
    /// quit hold never fires here: it waits for [`Self::on_key`] to let go.
    ///
    /// The first poll past the time only marks the hold as due and the next
    /// one completes it: after a blocked event loop the release may still be unread,
    /// and it is read between two polls.
    pub fn poll(&mut self, now: Instant) -> bool {
        let Some(hold) = self.running.as_mut() else {
            return false;
        };
        if !hold.due {
            hold.due = now.saturating_duration_since(hold.started) >= self.hold;
            return false;
        }
        if hold.what == Held::Control {
            self.cancel();
            return true;
        }
        hold.complete = true;
        false
    }
}

impl Hold {
    /// Whether both mouse buttons are what is held.
    fn is_mouse_hold(&self, gesture: KvmGesture) -> bool {
        self.what == Held::Control && gesture == KvmGesture::HoldMouseButtons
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

    fn release_ctrl(d: &mut HoldGesture, at: Instant) {
        d.on_key(Some(KeyCode::ControlRight), false, true, at);
    }

    fn pk(code: KeyCode) -> PhysicalKey {
        PhysicalKey::Code(code)
    }

    #[test]
    fn right_ctrl_alone_starts_the_hold() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        press_ctrl(&mut d, true, t);
        assert!(fires(&mut d, t + Duration::from_secs(1)));
    }

    #[test]
    fn a_key_down_before_right_ctrl_blocks_the_hold() {
        for blocker in [KeyCode::KeyA, KeyCode::ControlLeft] {
            let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
            let t = base();
            d.note_key(pk(blocker), true);
            press_ctrl(&mut d, true, t);
            assert_eq!(d.running(), None, "no hold runs while {:?} is down", blocker);
            assert!(!fires(&mut d, t + Duration::from_secs(5)), "poll never fires");
        }
    }

    #[test]
    fn a_key_released_before_right_ctrl_does_not_block() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        d.note_key(pk(KeyCode::KeyA), true);
        d.note_key(pk(KeyCode::KeyA), false);
        press_ctrl(&mut d, true, t);
        assert!(fires(&mut d, t + Duration::from_secs(1)));
    }

    #[test]
    fn a_lost_release_is_forgotten_after_a_full_blocked_hold() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        d.note_key(pk(KeyCode::KeyA), true);
        press_ctrl(&mut d, true, t); // blocked
        release_ctrl(&mut d, t + Duration::from_secs(1)); // full blocked hold
        // The second try starts even though KeyA's release never arrived.
        press_ctrl(&mut d, true, t + Duration::from_secs(2));
        assert!(fires(&mut d, t + Duration::from_secs(3)));
    }

    #[test]
    fn a_short_blocked_tap_keeps_the_keys_counted() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        d.note_key(pk(KeyCode::KeyA), true);
        press_ctrl(&mut d, true, t);
        release_ctrl(&mut d, t + Duration::from_millis(500)); // short tap
        press_ctrl(&mut d, true, t + Duration::from_secs(1));
        assert_eq!(d.running(), None, "still blocked next time");
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn another_action_ends_a_blocked_press_without_forgetting() {
        let t = base();
        let ends: [fn(&mut HoldGesture, Instant); 3] = [
            |d, now| {
                d.note_key(pk(KeyCode::KeyB), true);
                d.on_key(Some(KeyCode::KeyB), true, true, now);
            },
            |d, _| d.on_wheel(),
            |d, _| d.cancel(),
        ];
        for end in ends {
            let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
            d.note_key(pk(KeyCode::KeyA), true);
            press_ctrl(&mut d, true, t);
            end(&mut d, t + Duration::from_millis(100));
            release_ctrl(&mut d, t + Duration::from_secs(2)); // after the hold time
            press_ctrl(&mut d, true, t + Duration::from_secs(3));
            assert_eq!(d.running(), None, "still blocked after {:?}", end);
            assert!(!fires(&mut d, t + Duration::from_secs(5)));
        }
    }

    #[test]
    fn forget_keys_unblocks_the_next_hold() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        d.note_key(pk(KeyCode::KeyA), true);
        press_ctrl(&mut d, true, t);
        release_ctrl(&mut d, t + Duration::from_millis(500)); // short tap
        d.forget_keys();
        press_ctrl(&mut d, true, t + Duration::from_secs(1));
        assert!(fires(&mut d, t + Duration::from_secs(2)));
    }

    #[test]
    fn the_mouse_gesture_is_not_blocked_by_keys() {
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        let t = base();
        d.note_key(pk(KeyCode::KeyA), true);
        d.on_mouse_button(MouseButton::Left, true, None, true, t);
        d.on_mouse_button(MouseButton::Right, true, None, true, t);
        assert!(fires(&mut d, t + Duration::from_secs(1)));
    }

    // ---- Review gaps (Helium, T12d): V3, V4, V5, V7 ----

    #[test]
    fn right_ctrl_already_noted_down_does_not_block_its_own_hold() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        // A repeated Right Ctrl press may be noted down before the hold
        // press: it must not count as "another key".
        d.note_key(pk(KeyCode::ControlRight), true);
        press_ctrl(&mut d, true, t);
        assert!(fires(&mut d, t + Duration::from_secs(1)));
    }

    #[test]
    fn an_unnamed_physical_key_counts_as_down() {
        // winit cannot name some keys; their physical key still blocks.
        let unnamed = PhysicalKey::Unidentified(winit::keyboard::NativeKeyCode::Xkb(99));
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        d.note_key(unnamed, true);
        press_ctrl(&mut d, true, t);
        assert_eq!(d.running(), None, "no hold while the unnamed key is down");
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn repeated_notes_of_one_key_are_counted_once() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        // Repeats and duplicates note the key once; one release removes it.
        d.note_key(pk(KeyCode::KeyA), true);
        d.note_key(pk(KeyCode::KeyA), true);
        d.note_key(pk(KeyCode::KeyA), true);
        d.note_key(pk(KeyCode::KeyA), false);
        press_ctrl(&mut d, true, t);
        assert!(fires(&mut d, t + Duration::from_secs(1)));
    }

    #[test]
    fn a_press_that_could_not_start_needs_no_forgetting() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        d.note_key(pk(KeyCode::KeyA), true);
        // may_start false: no hold and no block mark, so the late release
        // must not forget the counted keys.
        press_ctrl(&mut d, false, t);
        release_ctrl(&mut d, t + Duration::from_secs(2));
        press_ctrl(&mut d, true, t + Duration::from_secs(3));
        assert_eq!(d.running(), None, "KeyA still blocks the next hold");
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn a_second_release_after_a_short_tap_forgets_nothing() {
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        let t = base();
        d.note_key(pk(KeyCode::KeyA), true);
        press_ctrl(&mut d, true, t);
        release_ctrl(&mut d, t + Duration::from_millis(500)); // short tap
        // The first release consumed the block mark; this late second one
        // must not forget the counted keys.
        release_ctrl(&mut d, t + Duration::from_secs(2));
        press_ctrl(&mut d, true, t + Duration::from_secs(3));
        assert_eq!(d.running(), None, "KeyA still blocks the next hold");
        assert!(!fires(&mut d, t + Duration::from_secs(5)));
    }

    #[test]
    fn a_key_down_does_not_block_the_quit_hold() {
        for (key, code) in [(QuitKey::Esc, Some(KeyCode::Escape)), (QuitKey::Q, Some(KeyCode::KeyQ))] {
            let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
            let t = base();
            d.note_key(pk(KeyCode::KeyA), true);
            // The quit hold is not the control hold: counted keys do not
            // touch it.
            assert_eq!(d.on_key(code, true, true, t), None);
            d.start_quit(key, code, t);
            assert!(!fires(&mut d, t + Duration::from_secs(2)));
            assert_eq!(
                d.on_key(code, false, true, t + Duration::from_secs(2)),
                Some(LetGo::Quit(key))
            );
        }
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

    /// What fires at `now`: due at one poll, fired at the next.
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
        assert!(!fires(&mut d, late));
        // Without a release it fires, and a new press starts from zero.
        press_ctrl(&mut d, true, t);
        assert_eq!((d.poll(late), d.poll(late)), (false, true));
        press_ctrl(&mut d, true, late);
        assert!(!fires(&mut d, late));
        // The same for a tapped quit key: it does not quit.
        d.start_quit(QuitKey::Q, Some(KeyCode::KeyQ), t);
        assert!(!d.poll(late));
        assert_eq!(d.on_key(Some(KeyCode::KeyQ), false, true, late), Some(LetGo::Tapped(QuitKey::Q)));
    }

    #[test]
    fn quit_keys_quit_when_let_go_after_the_hold_time() {
        let t = base();
        let ms = |ms| t + Duration::from_millis(ms);
        for gesture in [KvmGesture::HoldRightCtrl, KvmGesture::HoldMouseButtons, KvmGesture::TripleRightCtrl] {
            for (key, code) in [(QuitKey::Esc, Some(KeyCode::Escape)), (QuitKey::Q, Some(KeyCode::KeyA))] {
                let start = || {
                    let mut d = HoldGesture::new(gesture, 1.0);
                    assert_eq!(d.on_key(code, true, true, t), None);
                    d.start_quit(key, code, t);
                    d
                };
                let mut d = start();
                assert!(!fires(&mut d, ms(999)));
                assert_eq!(d.on_key(code, false, true, ms(999)), Some(LetGo::Tapped(key)));

                let mut d = start();
                assert!(!fires(&mut d, ms(1000)), "waits for the release");
                assert!(!fires(&mut d, ms(5000)), "however long it takes");
                assert_eq!(d.on_key(code, false, true, ms(5000)), Some(LetGo::Quit(key)));
                assert_eq!(d.on_key(code, false, true, ms(5000)), None, "only once");

                let mut d = start();
                assert_eq!(d.on_key(Some(KeyCode::KeyX), false, true, ms(50)), None, "another key's release");
                d.on_pointer_moved((500.0, 500.0), 12.0);
                d.on_mouse_button(MouseButton::Left, false, None, true, ms(50));
                assert_eq!(d.on_key(code, false, true, ms(100)), Some(LetGo::Tapped(key)));

                // Whatever cancels the hold, also a completed one, makes its
                // release do nothing.
                let cancels: [fn(&mut HoldGesture, Instant); 4] = [
                    |d, now| assert_eq!(d.on_key(Some(KeyCode::KeyX), true, true, now), None),
                    |d, now| d.on_mouse_button(MouseButton::Left, true, None, true, now),
                    |d, _| d.on_wheel(),
                    |d, _| d.reset(),
                ];
                for cancel in cancels {
                    for held_until in [ms(100), ms(1000)] {
                        let mut d = start();
                        assert!(!fires(&mut d, held_until));
                        cancel(&mut d, held_until);
                        assert!(!fires(&mut d, ms(5000)));
                        assert_eq!(d.on_key(code, false, true, ms(5000)), None);
                    }
                }
            }
        }
    }

    #[test]
    fn only_one_hold_runs_at_a_time() {
        let t = base();
        let half = t + Duration::from_millis(500);
        let end = t + Duration::from_secs(1);
        // Esc during a Right Ctrl hold: only quitting counts, from its press.
        let mut d = HoldGesture::new(KvmGesture::HoldRightCtrl, 1.0);
        press_ctrl(&mut d, true, t);
        d.on_key(Some(KeyCode::Escape), true, true, half);
        d.start_quit(QuitKey::Esc, Some(KeyCode::Escape), half);
        assert_eq!(d.running(), Some((Held::Quit(QuitKey::Esc), half)));
        assert_eq!(d.on_key(Some(KeyCode::ControlRight), false, true, half), None);
        assert!(!fires(&mut d, end));
        // And the other way round.
        press_ctrl(&mut d, true, end);
        assert_eq!(d.running(), Some((Held::Control, end)));
        assert_eq!(d.on_key(Some(KeyCode::Escape), false, true, end), None, "not a tap");
        assert!(fires(&mut d, end + Duration::from_secs(1)));
        // The mouse buttons take over from a quit key.
        let mut d = HoldGesture::new(KvmGesture::HoldMouseButtons, 1.0);
        d.on_mouse_button(MouseButton::Left, true, None, true, t);
        d.start_quit(QuitKey::Q, Some(KeyCode::KeyQ), t);
        d.on_mouse_button(MouseButton::Right, true, None, true, half);
        assert_eq!(d.running(), Some((Held::Control, half)));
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
        assert!(d.running.is_none());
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
