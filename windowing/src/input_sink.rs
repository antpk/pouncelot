//! Destination for forwarded keyboard/mouse input.
//!
//! [`InputSink`] is the seam between the KVM event handling in `window.rs` /
//! `kvm_manager.rs` and the transport that delivers input to a target.
//! [`Ch9329Sink`] is the CH9329 serial implementation: a thin wrapper over the
//! worker's command channel.
//!
//! All methods are non-blocking and never panic. Retry policy, motion
//! coalescing and button-report ordering are the caller's job (see
//! `WindowManager` in window.rs).

use std::any::Any;

use crossbeam_channel::{Sender, TrySendError};
use input_forwarder::{CH9329Message, Command};
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use crate::kvm_gesture::forward_keyboard_input;

/// Why a sink could not take a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkError {
    /// The transport is saturated right now; the same report may succeed later.
    Full,
    /// The transport is gone; retrying on this sink is pointless.
    Disconnected,
}

/// A non-blocking destination for keyboard and mouse input.
///
/// Unless noted otherwise, `Ok(true)` means the report was handed to the
/// backend and `Ok(false)` means nothing was sent (unsupported or skipped).
///
/// Exception: [`send_mouse_report`](InputSink::send_mouse_report),
/// [`release_all`](InputSink::release_all),
/// [`release_keys`](InputSink::release_keys) and
/// [`set_forwarding`](InputSink::set_forwarding) must return
/// `Err(SinkError::Full)` — never `Ok(false)` — when a report was not accepted
/// and should be retried. Callers treat any `Ok(_)` from these four as
/// delivered, so `Ok(false)` would lose motion, button masks or releases.
pub trait InputSink: Send {
    /// Press `key_code` with the HID modifier byte `modifiers`.
    ///
    /// `Ok(true)` only when the press was accepted by the backend. A sink may
    /// report a refused press as `Ok(false)` instead of an error: a dropped
    /// press is never retried, so callers only need to know if it was accepted.
    fn key_down(&mut self, key_code: KeyCode, modifiers: u8) -> Result<bool, SinkError>;
    /// [`InputSink::key_down`] with the character the user's layout produced,
    /// for backends that send characters (VNC). Position-based backends
    /// (CH9329, GameStream) ignore it.
    fn key_down_with_text(
        &mut self,
        key_code: KeyCode,
        modifiers: u8,
        _text: Option<char>,
    ) -> Result<bool, SinkError> {
        self.key_down(key_code, modifiers)
    }
    /// Release `key_code`.
    fn key_up(&mut self, key_code: KeyCode, modifiers: u8) -> Result<bool, SinkError>;
    /// Release the held keys without naming them — used to retry a key
    /// release that was refused earlier, when the key code is no longer known.
    fn release_keys(&mut self) -> Result<bool, SinkError>;
    /// Move the pointer by (`dx`, `dy`), keeping the held buttons.
    fn mouse_move_relative(&mut self, dx: i8, dy: i8) -> Result<bool, SinkError>;
    /// Move the pointer to (`x`, `y`) within a `width` x `height` surface.
    fn mouse_move_absolute(&mut self, x: u16, y: u16, width: u16, height: u16) -> Result<bool, SinkError>;
    fn mouse_button_down(&mut self, button: MouseButton) -> Result<bool, SinkError>;
    fn mouse_button_up(&mut self, button: MouseButton) -> Result<bool, SinkError>;
    /// Scroll the wheel by `delta`, keeping the held buttons.
    fn scroll(&mut self, delta: i8) -> Result<bool, SinkError>;
    /// Release all keys, modifiers and buttons on the target.
    fn release_all(&mut self) -> Result<bool, SinkError>;
    fn set_forwarding(&mut self, enabled: bool) -> Result<bool, SinkError>;

    /// Send one mouse report with an explicit button mask (bit 0 = left,
    /// bit 1 = right, bit 2 = middle). `WindowManager` owns the delivered and
    /// pending masks and replays queued ones, so its reports carry the mask.
    fn send_mouse_report(&mut self, buttons: u8, dx: i8, dy: i8, wheel: i8) -> Result<bool, SinkError>;

    /// `(queued, capacity)` of the transport, for backpressure gating.
    /// `None` means unknown: the caller must not gate on it.
    fn queue_load(&self) -> Option<(usize, usize)>;

    /// Whether an accepted key press replaces the pending-release state
    /// (the CH9329 and GameStream rule: the worker releases everything on
    /// the next press, so a pending release is stale once a press lands).
    ///
    /// `false` for sinks whose backend keeps per-key state across presses
    /// (the VNC sink: the server holds each key down until *its* release,
    /// so an accepted press must not cancel an owed release — story 9.3,
    /// matrix row *Full channel*). The window consults this in
    /// `forward_kvm_key_press`.
    fn press_replaces_state(&self) -> bool {
        true
    }

    /// Another handle to the same transport. Used to keep a ReleaseAll pending
    /// for an old target after a feed switch.
    fn clone_sink(&self) -> Box<dyn InputSink>;
    /// Whether `other` delivers to the same transport as `self`.
    fn same_channel(&self, other: &dyn InputSink) -> bool;
    /// For implementations of [`InputSink::same_channel`].
    fn as_any(&self) -> &dyn Any;
}

/// [`InputSink`] backed by a CH9329 worker's command channel.
#[derive(Clone)]
pub struct Ch9329Sink {
    tx: Sender<CH9329Message>,
    /// Button mask of the last accepted report. Only read by the methods that
    /// take no explicit mask; `send_mouse_report` sends its argument verbatim.
    buttons: u8,
}

impl Ch9329Sink {
    pub fn new(tx: Sender<CH9329Message>) -> Self {
        Self { tx, buttons: 0 }
    }

    fn send(&self, command: Command) -> Result<bool, SinkError> {
        match self.tx.try_send(CH9329Message { id: 0, command }) {
            Ok(()) => Ok(true),
            Err(TrySendError::Full(_)) => Err(SinkError::Full),
            Err(TrySendError::Disconnected(_)) => Err(SinkError::Disconnected),
        }
    }

    fn button_bit(button: MouseButton) -> Option<u8> {
        match button {
            MouseButton::Left => Some(0x01),
            MouseButton::Right => Some(0x02),
            MouseButton::Middle => Some(0x04),
            _ => None,
        }
    }
}

impl InputSink for Ch9329Sink {
    /// Delegates to [`forward_keyboard_input`], which owns the keycode mapping
    /// and logs refused presses. Skipped keys, Full and Disconnected are all
    /// `Ok(false)`.
    fn key_down(&mut self, key_code: KeyCode, modifiers: u8) -> Result<bool, SinkError> {
        Ok(forward_keyboard_input(&key_code, modifiers, &self.tx))
    }

    /// The worker has no per-key release: every key-up is a `ReleaseKeys`.
    fn key_up(&mut self, _key_code: KeyCode, _modifiers: u8) -> Result<bool, SinkError> {
        self.release_keys()
    }

    fn release_keys(&mut self) -> Result<bool, SinkError> {
        self.send(Command::ReleaseKeys)
    }

    fn mouse_move_relative(&mut self, dx: i8, dy: i8) -> Result<bool, SinkError> {
        self.send_mouse_report(self.buttons, dx, dy, 0)
    }

    /// Not supported: the CH9329 path is relative-only. Sends nothing.
    fn mouse_move_absolute(&mut self, _x: u16, _y: u16, _width: u16, _height: u16) -> Result<bool, SinkError> {
        Ok(false)
    }

    fn mouse_button_down(&mut self, button: MouseButton) -> Result<bool, SinkError> {
        match Self::button_bit(button) {
            Some(bit) => self.send_mouse_report(self.buttons | bit, 0, 0, 0),
            None => Ok(false),
        }
    }

    fn mouse_button_up(&mut self, button: MouseButton) -> Result<bool, SinkError> {
        match Self::button_bit(button) {
            Some(bit) => self.send_mouse_report(self.buttons & !bit, 0, 0, 0),
            None => Ok(false),
        }
    }

    fn scroll(&mut self, delta: i8) -> Result<bool, SinkError> {
        self.send_mouse_report(self.buttons, 0, 0, delta)
    }

    fn release_all(&mut self) -> Result<bool, SinkError> {
        let sent = self.send(Command::ReleaseAll)?;
        self.buttons = 0;
        Ok(sent)
    }

    fn set_forwarding(&mut self, enabled: bool) -> Result<bool, SinkError> {
        self.send(Command::ToggleForward(enabled))
    }

    fn send_mouse_report(&mut self, buttons: u8, dx: i8, dy: i8, wheel: i8) -> Result<bool, SinkError> {
        let sent = self.send(Command::SendMouse { buttons, dx, dy, wheel })?;
        self.buttons = buttons;
        Ok(sent)
    }

    fn queue_load(&self) -> Option<(usize, usize)> {
        // An unbounded channel gates as if it held 32, the worker's capacity.
        Some((self.tx.len(), self.tx.capacity().unwrap_or(32)))
    }

    fn clone_sink(&self) -> Box<dyn InputSink> {
        Box::new(self.clone())
    }

    fn same_channel(&self, other: &dyn InputSink) -> bool {
        other
            .as_any()
            .downcast_ref::<Ch9329Sink>()
            .is_some_and(|o| self.tx.same_channel(&o.tx))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A recording [`InputSink`] for call-site tests in this crate.
#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) enum Call {
        KeyDown(KeyCode, u8),
        KeyUp(KeyCode, u8),
        ReleaseKeys,
        MoveRelative(i8, i8),
        MoveAbsolute(u16, u16, u16, u16),
        ButtonDown(MouseButton),
        ButtonUp(MouseButton),
        Scroll(i8),
        ReleaseAll,
        SetForwarding(bool),
        MouseReport { buttons: u8, dx: i8, dy: i8, wheel: i8 },
    }

    struct State {
        calls: Vec<Call>,
        errors: VecDeque<SinkError>,
        /// The `InputSink::press_replaces_state` hook: true (the default,
        /// the CH9329 rule) means an accepted press supersedes pending
        /// releases; false (VNC) means a pending release survives a press.
        press_replaces: bool,
    }

    impl Default for State {
        fn default() -> Self {
            Self {
                calls: Vec::new(),
                errors: VecDeque::new(),
                press_replaces: true,
            }
        }
    }

    /// Records every call. Clones share one log, so a test keeps a clone and
    /// boxes the other into the code under test.
    #[derive(Clone, Default)]
    pub(crate) struct RecordingSink {
        state: Arc<Mutex<State>>,
    }

    impl RecordingSink {
        fn record(&self, call: Call) -> Result<bool, SinkError> {
            let mut state = self.state.lock().expect("recording sink lock");
            state.calls.push(call);
            match state.errors.pop_front() {
                Some(err) => Err(err),
                None => Ok(true),
            }
        }

        /// Make the next call (after any already scripted) fail with `err`.
        pub(crate) fn fail_next(&self, err: SinkError) {
            self.state.lock().expect("recording sink lock").errors.push_back(err);
        }

        /// Script whether accepted presses replace the target's keyboard
        /// state (the `InputSink::press_replaces_state` hook). Default:
        /// true — the CH9329 rule. Story 9.3 tests use false for VNC.
        pub(crate) fn set_press_replaces_state(&self, replaces: bool) {
            self.state.lock().expect("recording sink lock").press_replaces = replaces;
        }

        /// Return the calls recorded since the last `take`.
        pub(crate) fn take(&self) -> Vec<Call> {
            std::mem::take(&mut self.state.lock().expect("recording sink lock").calls)
        }
    }

    impl InputSink for RecordingSink {
        fn key_down(&mut self, key_code: KeyCode, modifiers: u8) -> Result<bool, SinkError> {
            self.record(Call::KeyDown(key_code, modifiers))
        }
        fn key_up(&mut self, key_code: KeyCode, modifiers: u8) -> Result<bool, SinkError> {
            self.record(Call::KeyUp(key_code, modifiers))
        }
        fn release_keys(&mut self) -> Result<bool, SinkError> {
            self.record(Call::ReleaseKeys)
        }
        fn mouse_move_relative(&mut self, dx: i8, dy: i8) -> Result<bool, SinkError> {
            self.record(Call::MoveRelative(dx, dy))
        }
        fn mouse_move_absolute(&mut self, x: u16, y: u16, width: u16, height: u16) -> Result<bool, SinkError> {
            self.record(Call::MoveAbsolute(x, y, width, height))
        }
        fn mouse_button_down(&mut self, button: MouseButton) -> Result<bool, SinkError> {
            self.record(Call::ButtonDown(button))
        }
        fn mouse_button_up(&mut self, button: MouseButton) -> Result<bool, SinkError> {
            self.record(Call::ButtonUp(button))
        }
        fn scroll(&mut self, delta: i8) -> Result<bool, SinkError> {
            self.record(Call::Scroll(delta))
        }
        fn release_all(&mut self) -> Result<bool, SinkError> {
            self.record(Call::ReleaseAll)
        }
        fn set_forwarding(&mut self, enabled: bool) -> Result<bool, SinkError> {
            self.record(Call::SetForwarding(enabled))
        }
        fn send_mouse_report(&mut self, buttons: u8, dx: i8, dy: i8, wheel: i8) -> Result<bool, SinkError> {
            self.record(Call::MouseReport { buttons, dx, dy, wheel })
        }
        fn queue_load(&self) -> Option<(usize, usize)> {
            None
        }
        fn press_replaces_state(&self) -> bool {
            self.state.lock().expect("recording sink lock").press_replaces
        }
        fn clone_sink(&self) -> Box<dyn InputSink> {
            Box::new(self.clone())
        }
        fn same_channel(&self, other: &dyn InputSink) -> bool {
            other
                .as_any()
                .downcast_ref::<RecordingSink>()
                .is_some_and(|o| Arc::ptr_eq(&self.state, &o.state))
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::RecordingSink;
    use super::*;
    use crossbeam_channel::Receiver;
    use input_forwarder::protocol::InputKey;

    fn sink() -> (Box<dyn InputSink>, Receiver<CH9329Message>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (Box::new(Ch9329Sink::new(tx)), rx)
    }

    /// Every queued command, in order. All messages must carry id 0.
    fn drain(rx: &Receiver<CH9329Message>) -> Vec<String> {
        rx.try_iter()
            .map(|msg| {
                assert_eq!(msg.id, 0);
                format!("{:?}", msg.command)
            })
            .collect()
    }

    fn expect(commands: &[Command]) -> Vec<String> {
        commands.iter().map(|c| format!("{:?}", c)).collect()
    }

    fn mouse(buttons: u8, dx: i8, dy: i8, wheel: i8) -> Command {
        Command::SendMouse { buttons, dx, dy, wheel }
    }

    #[test]
    fn ch9329_key_down_up() {
        let (mut sink, rx) = sink();
        assert_eq!(sink.key_down(KeyCode::KeyA, 0x02), Ok(true));
        assert_eq!(sink.key_up(KeyCode::KeyA, 0x02), Ok(true));
        assert_eq!(sink.release_keys(), Ok(true));
        assert_eq!(
            drain(&rx),
            expect(&[
                Command::SendKeys { key_code: InputKey::KeyA.hid_scan_code(), modifier: 0x02 },
                Command::ReleaseKeys,
                Command::ReleaseKeys,
            ])
        );
    }

    #[test]
    fn ch9329_skipped_and_unmapped_keys_send_nothing() {
        let (mut sink, rx) = sink();
        assert_eq!(sink.key_down(KeyCode::CapsLock, 0), Ok(false));
        assert_eq!(sink.key_down(KeyCode::ScrollLock, 0), Ok(false));
        assert_eq!(sink.key_down(KeyCode::SuperLeft, 0), Ok(false));
        assert!(rx.is_empty());
    }

    #[test]
    fn ch9329_mouse_move_relative() {
        let (mut sink, rx) = sink();
        assert_eq!(sink.mouse_move_relative(12, -7), Ok(true));
        assert_eq!(drain(&rx), expect(&[mouse(0, 12, -7, 0)]));
    }

    #[test]
    fn ch9329_mouse_move_absolute_is_a_no_op() {
        let (mut sink, rx) = sink();
        assert_eq!(sink.mouse_move_absolute(100, 200, 1920, 1080), Ok(false));
        assert!(rx.is_empty());
    }

    #[test]
    fn ch9329_click_and_drag() {
        let (mut sink, rx) = sink();
        assert_eq!(sink.mouse_button_down(MouseButton::Left), Ok(true));
        assert_eq!(sink.mouse_move_relative(5, 6), Ok(true));
        assert_eq!(sink.mouse_button_down(MouseButton::Right), Ok(true));
        assert_eq!(sink.mouse_button_up(MouseButton::Left), Ok(true));
        assert_eq!(sink.mouse_button_down(MouseButton::Middle), Ok(true));
        assert_eq!(sink.mouse_button_up(MouseButton::Middle), Ok(true));
        assert_eq!(sink.mouse_button_up(MouseButton::Right), Ok(true));
        assert_eq!(sink.mouse_button_down(MouseButton::Back), Ok(false));
        assert_eq!(sink.mouse_button_up(MouseButton::Forward), Ok(false));
        assert_eq!(
            drain(&rx),
            expect(&[
                mouse(0x01, 0, 0, 0),
                mouse(0x01, 5, 6, 0),
                mouse(0x03, 0, 0, 0),
                mouse(0x02, 0, 0, 0),
                mouse(0x06, 0, 0, 0),
                mouse(0x02, 0, 0, 0),
                mouse(0x00, 0, 0, 0),
            ])
        );
    }

    #[test]
    fn ch9329_scroll() {
        let (mut sink, rx) = sink();
        assert_eq!(sink.scroll(-4), Ok(true));
        assert_eq!(sink.mouse_button_down(MouseButton::Left), Ok(true));
        assert_eq!(sink.scroll(8), Ok(true));
        assert_eq!(
            drain(&rx),
            expect(&[mouse(0, 0, 0, -4), mouse(0x01, 0, 0, 0), mouse(0x01, 0, 0, 8)])
        );
    }

    #[test]
    fn ch9329_release_all_clears_tracked_buttons() {
        let (mut sink, rx) = sink();
        assert_eq!(sink.mouse_button_down(MouseButton::Left), Ok(true));
        assert_eq!(sink.release_all(), Ok(true));
        assert_eq!(sink.mouse_move_relative(1, 1), Ok(true));
        assert_eq!(
            drain(&rx),
            expect(&[mouse(0x01, 0, 0, 0), Command::ReleaseAll, mouse(0, 1, 1, 0)])
        );
    }

    #[test]
    fn ch9329_set_forwarding() {
        let (mut sink, rx) = sink();
        assert_eq!(sink.set_forwarding(true), Ok(true));
        assert_eq!(sink.set_forwarding(false), Ok(true));
        assert_eq!(
            drain(&rx),
            expect(&[Command::ToggleForward(true), Command::ToggleForward(false)])
        );
    }

    #[test]
    fn ch9329_send_mouse_report_is_verbatim() {
        let (mut sink, rx) = sink();
        assert_eq!(sink.send_mouse_report(0x05, -127, 127, -3), Ok(true));
        assert_eq!(sink.send_mouse_report(0x00, 1, 2, 3), Ok(true));
        assert_eq!(drain(&rx), expect(&[mouse(0x05, -127, 127, -3), mouse(0, 1, 2, 3)]));
    }

    #[test]
    fn ch9329_full_is_reported_and_nothing_is_queued_or_tracked() {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let mut sink = Ch9329Sink::new(tx);
        assert_eq!(sink.release_keys(), Ok(true));
        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(false));
        assert_eq!(sink.key_up(KeyCode::KeyA, 0), Err(SinkError::Full));
        assert_eq!(sink.release_all(), Err(SinkError::Full));
        assert_eq!(sink.set_forwarding(true), Err(SinkError::Full));
        assert_eq!(sink.mouse_button_down(MouseButton::Left), Err(SinkError::Full));
        assert_eq!(drain(&rx), expect(&[Command::ReleaseKeys]));
        // The refused press left no mask behind, and nothing was buffered.
        assert_eq!(sink.mouse_move_relative(1, 1), Ok(true));
        assert_eq!(drain(&rx), expect(&[mouse(0, 1, 1, 0)]));
    }

    #[test]
    fn ch9329_disconnected_is_reported() {
        let (tx, rx) = crossbeam_channel::bounded(4);
        drop(rx);
        let mut sink = Ch9329Sink::new(tx);
        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(false));
        assert_eq!(sink.key_up(KeyCode::KeyA, 0), Err(SinkError::Disconnected));
        assert_eq!(sink.release_all(), Err(SinkError::Disconnected));
        assert_eq!(sink.set_forwarding(false), Err(SinkError::Disconnected));
        assert_eq!(sink.send_mouse_report(0, 1, 1, 0), Err(SinkError::Disconnected));
    }

    #[test]
    fn ch9329_queue_load() {
        let (tx, _rx) = crossbeam_channel::bounded(8);
        let mut sink = Ch9329Sink::new(tx);
        assert_eq!(sink.queue_load(), Some((0, 8)));
        assert_eq!(sink.release_keys(), Ok(true));
        assert_eq!(sink.queue_load(), Some((1, 8)));

        let (tx, _rx) = crossbeam_channel::unbounded();
        assert_eq!(Ch9329Sink::new(tx).queue_load(), Some((0, 32)));
    }

    #[test]
    fn ch9329_same_channel() {
        let (tx, _rx) = crossbeam_channel::bounded(1);
        let (other_tx, _other_rx) = crossbeam_channel::bounded(1);
        let a = Ch9329Sink::new(tx);
        let other = Ch9329Sink::new(other_tx);
        let clone = a.clone_sink();
        assert!(a.same_channel(clone.as_ref()));
        assert!(clone.same_channel(&a));
        assert!(!a.same_channel(&other));
        assert!(!a.same_channel(&RecordingSink::default()));
    }
}
