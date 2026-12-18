//! Triple-Ctrl gesture detection for KVM toggle control.
//!
//! Detects three separate Ctrl key-down events within a configurable time window,
//! then toggles the KVM forwarding state (passive ↔ active).
//!
//! Both LeftCtrl and RightCtrl count toward the gesture. Auto-repeat events
//! are ignored — only distinct key-down presses advance the counter.

use std::time::{Duration, Instant};

use input_forwarder::protocol::InputKey;
use log::{debug, error, info, warn};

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
