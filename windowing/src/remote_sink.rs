//! [`InputSink`] for a VNC source (story 9.3, task 4).
//!
//! A `RemoteSink` is the window-side handle on one [`InputSlot`]: every
//! method translates a winit event into [`RemoteInput`] messages and pushes
//! them with `try_send` — never blocking, never panicking. The capture-side
//! driver drains the channel and sends the RFB requests; this file only
//! decides *what* goes in and *what* the window is told back.
//!
//! The outcomes follow the story's I/O matrix:
//!
//! - **Offline** (connecting, parked, stopped or a stale generation): a
//!   press is `Err(SinkError::Disconnected)` so the window latches the
//!   target; a release, `release_keys`, `release_all` and
//!   `set_forwarding` are `Ok(true)` — the next connection releases
//!   everything the slot records anyway.
//! - **Full**: the must-deliver calls ([`InputSink::send_mouse_report`],
//!   `release_all`, `release_keys`) return `Err(SinkError::Full)` so the
//!   window retries; a key press that was refused is dropped (`Ok(false)`,
//!   never retried).
//! - **Button masks** arrive in HID order (bit 0 left, bit 1 right, bit 2
//!   middle) and are swapped to the RFB order (left 1, middle 2, right 4)
//!   on the way out; the sink diffs the mask and sends a `Buttons` message
//!   only on a change, carrying the latest absolute position so the driver
//!   can coalesce them.
//! - **Motion** is absolute-only: relative moves and motion inside a report
//!   are ignored; a pointer move above half-full channel is refused
//!   (`Ok(false)`) but remembered, so it rides the next `Buttons` message
//!   and releases keep room (plan P8).
//!
//! `queue_load` returns the slot's real channel fill, so the window's
//! backpressure gating sees actual numbers.

use std::any::Any;
use std::sync::Arc;

use log::debug;
use remote_input::{PointerPos, RemoteInput, InputSendError, InputSlot};
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use crate::input_sink::{InputSink, KeyText, SinkError};
use crate::vnc_keysym::keysym_for_press;

/// The left and right Shift bits of the HID modifier byte; the other bits
/// are Ctrl, Alt and Super.
const HID_SHIFT_MASK: u8 = 0x22;

/// The HID button bits a VNC source can express (RFB has three buttons).
fn button_bit(button: MouseButton) -> Option<u8> {
    match button {
        MouseButton::Left => Some(0x01),
        MouseButton::Right => Some(0x02),
        MouseButton::Middle => Some(0x04),
        _ => None,
    }
}

/// Swap a HID-order button mask (bit 0 left, bit 1 right, bit 2 middle) to
/// the RFB order the wire uses (left 1, middle 2, right 4). Bits beyond the
/// three buttons have no RFB representation and are dropped.
fn hid_mask_to_rfb(mask: u8) -> u8 {
    (mask & 0x01) | ((mask & 0x02) << 1) | ((mask & 0x04) >> 1)
}

/// The number of wheel notches a signed wheel value stands for: the window
/// scales one line by 4, so `max(1, |wheel| / 4)` notches, at most 10
/// (matrix row *Wheel*).
fn wheel_notches(wheel: i8) -> i8 {
    let magnitude = (wheel.unsigned_abs() / 4).clamp(1, 10);
    if wheel < 0 { -(magnitude as i8) } else { magnitude as i8 }
}

/// The window-side input handle for one VNC source.
///
/// Holds the source's [`InputSlot`] and tracks the slot's current
/// generation: the sink outlives every driver — the capture thread replaces
/// the driver on each reconnect while the sink stays installed — so it reads
/// the generation on every operation and resets its per-connection state
/// when a newer connection replaced the old one (the new connection releases
/// everything at start, so a stale diff would swallow presses). Clones share
/// the slot (that is what [`RemoteSink::same_channel`] compares), so a pending
/// release-all for an old target reaches the old connection even after the
/// registry dropped its entry.
#[derive(Clone)]
pub struct RemoteSink {
    slot: Arc<InputSlot>,
    /// The generation the sink last operated with; a newer one resets the
    /// per-connection state below (matrix row *Auto-repeat*: the guard
    /// resets on each new connection).
    gen_seen: u64,
    /// Keys whose press was accepted and whose release is not confirmed
    /// yet: a `key_up` refused `Full` leaves the key here so the window's
    /// `release_keys` retry releases it (matrix row *Full channel*), and a
    /// later accepted press must not cancel that debt. Each key carries the
    /// keysym its press sent: Shift may change before the key comes up, and
    /// the release must name the keysym the server holds.
    owed_keys: Vec<(KeyCode, u32)>,
    /// The HID-order button mask of the last accepted report, for the diff
    /// that decides whether a `Buttons` message is due.
    last_mask: u8,
    /// The latest absolute position the window asked for, window-relative.
    /// Remembered even when the move itself was refused (channel above
    /// half-full), so it rides the next `Buttons` message (plan P8).
    last_position: Option<PointerPos>,
}

impl RemoteSink {
    /// A sink on `slot`. No generation is passed: the capture thread owns
    /// the generation (it calls `begin_connection` per connection), and the
    /// sink follows the slot's current one.
    pub fn new(slot: Arc<InputSlot>) -> Self {
        let gen_seen = slot.current_gen();
        Self {
            slot,
            gen_seen,
            owed_keys: Vec::new(),
            last_mask: 0,
            last_position: None,
        }
    }

    /// The slot's current generation, resetting the per-connection state
    /// when a newer connection replaced the one the sink last served. The
    /// new connection sends its start-of-connection releases, so the server
    /// holds nothing: the owed keys are settled and the mask diff restarts
    /// from all-up. The last position survives — it is where the cursor is.
    fn current_gen(&mut self) -> u64 {
        let gen = self.slot.current_gen();
        if gen != self.gen_seen {
            debug!("VNC input: generation {} → {} — per-connection state reset", self.gen_seen, gen);
            self.owed_keys.clear();
            self.last_mask = 0;
            self.gen_seen = gen;
        }
        gen
    }

    /// One `try_send` on the slot's current generation, mapping the slot's
    /// errors onto the matrix's outcomes.
    fn send(&mut self, msg: RemoteInput) -> Result<(), SinkError> {
        let gen = self.current_gen();
        self.slot.try_send(gen, msg).map_err(|err| match err {
            InputSendError::Offline => SinkError::Disconnected,
            InputSendError::Full => SinkError::Full,
        })
    }

    /// Whether the queue is above half full: the point past which pointer
    /// moves are refused so releases keep room (plan P8, matrix row *Mouse
    /// flood*). Mirrors the window's own `mouse_send_allowed` rule. A read
    /// only: no state reset here, the send that follows does it.
    fn above_half_full(&self) -> bool {
        match self.slot.queue_load(self.slot.current_gen()) {
            Some((queued, capacity)) => queued >= (capacity / 2).max(1),
            // Nothing live to fill, and the send that follows answers
            // `Offline` anyway.
            None => false,
        }
    }

    /// The press itself: [`keysym_for_press`] decides the keysym from what
    /// winit reported (`key_text`, `None` for no character information) and
    /// the US table. Shared by [`RemoteSink::key_down`] and the [`KeyText`]
    /// path in the [`InputSink`] impl below.
    fn send_press(
        &mut self,
        key_code: KeyCode,
        modifiers: u8,
        key_text: Option<KeyText>,
    ) -> Result<bool, SinkError> {
        let shift = modifiers & HID_SHIFT_MASK != 0;
        let shortcut = modifiers & !HID_SHIFT_MASK != 0;
        let Some(keysym) = keysym_for_press(key_code, key_text, shift, shortcut) else {
            debug!("VNC input: unmapped key {:?} — nothing sent", key_code);
            return Ok(false);
        };
        // Reset the guard when a newer connection replaced the old one.
        self.current_gen();
        if self.owed_keys.iter().any(|(code, _)| *code == key_code) {
            // Auto-repeat (matrix row *Auto-repeat*): the key is already
            // down on the server — one KeyEvent down per press. The window
            // filters OS repeats, so this is the belt-and-braces guard; it
            // resets on each new connection.
            debug!("VNC input: key {keysym:#x} already held — repeat dropped");
            return Ok(true);
        }
        match self.send(RemoteInput::Key { code: keysym, down: true }) {
            Ok(()) => {
                // The driver marks the key held before it sends; remember
                // that this press went out so `key_up` knows to release it.
                self.owed_keys.push((key_code, keysym));
                Ok(true)
            }
            Err(SinkError::Full) => {
                debug!("VNC input: channel full — press dropped (never retried)");
                Ok(false)
            }
            Err(SinkError::Disconnected) => {
                debug!("VNC input: offline — press refused");
                Err(SinkError::Disconnected)
            }
        }
    }
}

impl InputSink for RemoteSink {
    /// Press: unmapped key → nothing sent (`Ok(false)`); offline →
    /// `Err(Disconnected)` so the window latches (E09-REQ-13); refused
    /// `Full` → dropped (`Ok(false)`, a press is never retried).
    ///
    /// No [`KeyText`]: keeps the US-table keysym for the physical key (the
    /// fix-vnc-key-characters plan: "`key_down` without text keeps the US
    /// table"). The window always goes through
    /// [`InputSink::key_down_with_key_text`]; this is the fallback.
    fn key_down(&mut self, key_code: KeyCode, modifiers: u8) -> Result<bool, SinkError> {
        self.send_press(key_code, modifiers, None)
    }

    /// The press with what winit reported ([`KeyText`]); [`keysym_for_press`]
    /// decides from it: a dead key and a cancelled or multi-character
    /// compose carry no single character, so nothing goes out — never the
    /// US-table character for the physical key (rows V1 and V3); AltGr names
    /// ISO_Level3_Shift (V4); every other named key rides the table (V6);
    /// a character decides the keysym by row (V7-V9, V12).
    fn key_down_with_key_text(
        &mut self,
        key_code: KeyCode,
        modifiers: u8,
        key_text: KeyText,
    ) -> Result<bool, SinkError> {
        self.send_press(key_code, modifiers, Some(key_text))
    }

    /// Release one key: offline → `Ok(true)` (the next connection releases
    /// everything anyway); refused `Full` → `Err(Full)` and the key stays
    /// owed so the window's `release_keys` retry releases it.
    fn key_up(&mut self, key_code: KeyCode, _modifiers: u8) -> Result<bool, SinkError> {
        // Reset the guard when a newer connection replaced the old one.
        self.current_gen();
        let Some(&(_, keysym)) = self.owed_keys.iter().find(|(code, _)| *code == key_code) else {
            // Unmapped, never pressed or already released: nothing to do.
            return Ok(true);
        };
        match self.send(RemoteInput::Key { code: keysym, down: false }) {
            Ok(()) => {
                self.owed_keys.retain(|(code, _)| *code != key_code);
                Ok(true)
            }
            Err(SinkError::Full) => {
                debug!("VNC input: channel full — release of {:#x} stays owed", keysym);
                Err(SinkError::Full)
            }
            Err(SinkError::Disconnected) => {
                // Offline release: the driver's next start-of-connection
                // releases cover this key, so the debt is settled here.
                self.owed_keys.retain(|(code, _)| *code != key_code);
                Ok(true)
            }
        }
    }

    /// Release every owed key without naming them — the retry for a
    /// `key_up` refused `Full`. Nothing owed → `Ok(true)`, nothing sent.
    fn release_keys(&mut self) -> Result<bool, SinkError> {
        // Reset the guard when a newer connection replaced the old one.
        self.current_gen();
        if self.owed_keys.is_empty() {
            return Ok(true);
        }
        match self.send(RemoteInput::ReleaseKeys) {
            Ok(()) => {
                self.owed_keys.clear();
                Ok(true)
            }
            Err(SinkError::Full) => {
                debug!("VNC input: channel full — release_keys stays owed");
                Err(SinkError::Full)
            }
            Err(SinkError::Disconnected) => {
                // Offline: the next connection releases everything the slot
                // records, so the debt is settled.
                self.owed_keys.clear();
                Ok(true)
            }
        }
    }

    /// Ignored: VNC input is absolute-only, and the window forwards relative
    /// motion through [`InputSink::send_mouse_report`] instead.
    fn mouse_move_relative(&mut self, _dx: i8, _dy: i8) -> Result<bool, SinkError> {
        Ok(false)
    }

    /// Absolute move: remembered even when refused, so the latest position
    /// rides the next `Buttons` message; above half-full or saturated →
    /// dropped (`Ok(false)`, releases keep room); zero size → ignored.
    fn mouse_move_absolute(
        &mut self,
        x: u16,
        y: u16,
        width: u16,
        height: u16,
    ) -> Result<bool, SinkError> {
        if width == 0 || height == 0 {
            return Ok(false);
        }
        let pos = PointerPos { x, y, ref_w: width, ref_h: height };
        if self.above_half_full() {
            // Refuse the move but keep the position: the next mask change
            // carries it (plan P8).
            self.last_position = Some(pos);
            return Ok(false);
        }
        match self.send(RemoteInput::Pointer { x: pos.x, y: pos.y, ref_w: pos.ref_w, ref_h: pos.ref_h }) {
            Ok(()) => {
                self.last_position = Some(pos);
                Ok(true)
            }
            Err(SinkError::Full) => {
                // The channel filled between the check and the send: drop
                // the move, keep the position for the next Buttons message.
                self.last_position = Some(pos);
                Ok(false)
            }
            Err(SinkError::Disconnected) => {
                debug!("VNC input: offline — move dropped (no latch)");
                Ok(false)
            }
        }
    }

    fn mouse_button_down(&mut self, button: MouseButton) -> Result<bool, SinkError> {
        match button_bit(button) {
            Some(bit) => self.send_mouse_report(self.last_mask | bit, 0, 0, 0),
            None => Ok(false),
        }
    }

    fn mouse_button_up(&mut self, button: MouseButton) -> Result<bool, SinkError> {
        match button_bit(button) {
            Some(bit) => self.send_mouse_report(self.last_mask & !bit, 0, 0, 0),
            None => Ok(false),
        }
    }

    fn scroll(&mut self, delta: i8) -> Result<bool, SinkError> {
        self.send_mouse_report(self.last_mask, 0, 0, delta)
    }

    /// Release everything: offline → `Ok(true)` (the next connection
    /// releases everything anyway); refused `Full` → `Err(Full)`.
    fn release_all(&mut self) -> Result<bool, SinkError> {
        match self.send(RemoteInput::ReleaseAll) {
            Ok(()) => {
                self.owed_keys.clear();
                self.last_mask = 0;
                Ok(true)
            }
            Err(SinkError::Full) => {
                debug!("VNC input: channel full — release_all stays pending");
                Err(SinkError::Full)
            }
            Err(SinkError::Disconnected) => {
                self.owed_keys.clear();
                self.last_mask = 0;
                Ok(true)
            }
        }
    }

    /// Always succeeds: the driver releases everything at the start and end
    /// of every connection, so there is no forwarding state to toggle (plan
    /// Boundaries). Turning forwarding off releases everything best effort
    /// (the window's `toggle_to_passive` also sends `release_all`; the
    /// second call finds nothing held).
    fn set_forwarding(&mut self, enabled: bool) -> Result<bool, SinkError> {
        if !enabled {
            let _ = self.release_all();
        }
        Ok(true)
    }

    /// One mouse report: diff the HID mask, send a `Buttons` message on a
    /// change (carrying the latest position), then the wheel as button 4/5
    /// bursts. Relative motion in the report is ignored — VNC is
    /// absolute-only. Offline: a report that only releases is `Ok(true)`,
    /// one that presses is `Err(Disconnected)`, motion-only is dropped.
    fn send_mouse_report(&mut self, buttons: u8, _dx: i8, _dy: i8, wheel: i8) -> Result<bool, SinkError> {
        // Reset the diff when a newer connection replaced the old one.
        self.current_gen();
        let mask_changed = buttons != self.last_mask;
        let pressing = buttons & !self.last_mask != 0;
        if mask_changed {
            let rfb = hid_mask_to_rfb(buttons);
            match self.send(RemoteInput::Buttons { rfb_mask: rfb, pointer: self.last_position }) {
                Ok(()) => {
                    self.last_mask = buttons;
                }
                Err(SinkError::Full) => {
                    // The window retries this report and the edge is
                    // recomputed (GameStreamSink's rule).
                    debug!("VNC input: channel full — report retried");
                    return Err(SinkError::Full);
                }
                Err(SinkError::Disconnected) => {
                    if pressing {
                        // A press on a dead channel: the window latches the
                        // target (E09-REQ-13).
                        debug!("VNC input: offline — press refused");
                        return Err(SinkError::Disconnected);
                    }
                    // Release-only report: the next connection releases
                    // everything anyway, so accept it and keep the mask in
                    // step with the window's delivered mask.
                    self.last_mask = buttons;
                }
            }
        }
        if wheel != 0 {
            let notches = wheel_notches(wheel);
            match self.send(RemoteInput::Wheel { notches }) {
                Ok(()) => Ok(true),
                Err(SinkError::Full) => Err(SinkError::Full),
                Err(SinkError::Disconnected) => {
                    debug!("VNC input: offline — wheel dropped (no latch)");
                    Ok(false)
                }
            }
        } else {
            Ok(true)
        }
    }

    /// The slot's real channel fill, so the window's backpressure gating
    /// sees actual numbers; `None` when nothing is live to gate.
    fn queue_load(&self) -> Option<(usize, usize)> {
        self.slot.queue_load(self.slot.current_gen())
    }

    /// `false`: the server holds each key down until its release, so an
    /// accepted press must not cancel an owed release (matrix row *Full
    /// channel*; the window honours this in `forward_kvm_key_press`).
    fn press_replaces_state(&self) -> bool {
        false
    }

    /// A handle on the same slot and generation: a pending release-all for
    /// an old target reaches the old connection even after the registry
    /// dropped the target's entry.
    fn clone_sink(&self) -> Box<dyn InputSink> {
        Box::new(self.clone())
    }

    /// Same slot: the generation moves inside the slot, so two sinks on one
    /// slot are always the same channel.
    fn same_channel(&self, other: &dyn InputSink) -> bool {
        other
            .as_any()
            .downcast_ref::<RemoteSink>()
            .is_some_and(|o| Arc::ptr_eq(&self.slot, &o.slot))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_sink::key_text;
    use winit::keyboard::{Key, NamedKey};

    /// A sink wired to a live slot, plus the driver-side receiver.
    fn live_sink() -> (RemoteSink, tokio::sync::mpsc::Receiver<RemoteInput>) {
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        let rx = slot.go_online(gen).expect("slot online");
        (RemoteSink::new(slot), rx)
    }

    /// A sink on a slot whose connection is down (no `go_online`).
    fn offline_sink() -> RemoteSink {
        let slot = Arc::new(InputSlot::new());
        slot.begin_connection();
        RemoteSink::new(slot)
    }

    #[test]
    fn press_offline_latches_and_releases_settle() {
        // E09-REQ-13: a press on a dead channel is Disconnected (the window
        // latches); a release is Ok(true) — the next connection releases
        // everything anyway.
        let mut sink = offline_sink();
        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Err(SinkError::Disconnected));
        assert_eq!(sink.key_up(KeyCode::KeyA, 0), Ok(true));
        assert_eq!(sink.release_keys(), Ok(true));
        assert_eq!(sink.release_all(), Ok(true));
        assert_eq!(sink.set_forwarding(true), Ok(true));
        assert_eq!(sink.set_forwarding(false), Ok(true));
    }

    #[test]
    fn unmapped_keys_send_nothing() {
        // Matrix row *Unmapped key*: nothing sent, Ok(false), no error.
        let (mut sink, mut rx) = live_sink();
        // F25 exists in winit but the table stops at F24 (vnc_keysym notes).
        assert_eq!(sink.key_down(KeyCode::F25, 0), Ok(false));
        assert!(rx.try_recv().is_err(), "an unmapped key must not queue anything");
        // Release of a key that was never pressed: nothing to release.
        assert_eq!(sink.key_up(KeyCode::F25, 0), Ok(true));
    }

    #[test]
    fn press_release_roundtrip() {
        let (mut sink, mut rx) = live_sink();
        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true));
        assert_eq!(
            rx.try_recv().expect("press"),
            RemoteInput::Key { code: 0x61, down: true }
        );
        assert_eq!(sink.key_up(KeyCode::KeyA, 0), Ok(true));
        assert_eq!(
            rx.try_recv().expect("release"),
            RemoteInput::Key { code: 0x61, down: false }
        );
        // Releasing again: nothing owed, nothing sent.
        assert_eq!(sink.key_up(KeyCode::KeyA, 0), Ok(true));
        assert!(rx.try_recv().is_err());
    }

    /// Shift+1 sends `!`, and the release names `!` even when Shift came up
    /// first: releasing `1` would leave the server holding `!`.
    #[test]
    fn shifted_key_releases_the_keysym_it_pressed() {
        let (mut sink, mut rx) = live_sink();
        assert_eq!(sink.key_down(KeyCode::ShiftLeft, 0x02), Ok(true));
        assert_eq!(sink.key_down(KeyCode::Digit1, 0x02), Ok(true));
        assert_eq!(sink.key_up(KeyCode::ShiftLeft, 0), Ok(true));
        assert_eq!(sink.key_up(KeyCode::Digit1, 0), Ok(true));
        // UK Shift+3.
        assert_eq!(sink.key_down_with_key_text(KeyCode::Digit3, 0x02, KeyText::Char('£')), Ok(true));
        assert_eq!(sink.key_up(KeyCode::Digit3, 0), Ok(true));
        let got: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        let key = |keysym, down| RemoteInput::Key { code: keysym, down };
        assert_eq!(
            got,
            vec![
                key(0xffe1, true),
                key(0x21, true),
                key(0xffe1, false),
                key(0x21, false),
                key(0xa3, true),
                key(0xa3, false),
            ]
        );
    }

    /// Matrix row V4: German AltGr+Q. AltGr is ISO_Level3_Shift (0xfe03)
    /// down and up — never Alt_R — with the character `@` riding between
    /// them. winit tracks only Shift, Ctrl, Alt and Logo as modifier bits,
    /// so AltGr arrives with modifiers 0. Built from real winit `Key`
    /// values through `key_text`, as the window builds them.
    #[test]
    fn v4_altgr_sends_iso_level3_shift_around_the_character() {
        let (mut sink, mut rx) = live_sink();
        // AltGr down on AltRight.
        let alt_graph = Key::Named(NamedKey::AltGraph);
        assert_eq!(
            sink.key_down_with_key_text(
                KeyCode::AltRight,
                0,
                key_text(&alt_graph, None, KeyCode::AltRight),
            ),
            Ok(true)
        );
        // '@' on KeyQ while AltGr is held.
        let at = Key::Character("@".into());
        assert_eq!(
            sink.key_down_with_key_text(KeyCode::KeyQ, 0, key_text(&at, Some("@"), KeyCode::KeyQ)),
            Ok(true)
        );
        // The character up, then AltGr up.
        assert_eq!(sink.key_up(KeyCode::KeyQ, 0), Ok(true));
        assert_eq!(sink.key_up(KeyCode::AltRight, 0), Ok(true));
        let got: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        let key = |keysym, down| RemoteInput::Key { code: keysym, down };
        assert_eq!(
            got,
            vec![
                key(0xfe03, true),  // ISO_Level3_Shift down
                key(0x40, true),    // @ down
                key(0x40, false),   // @ up
                key(0xfe03, false), // ISO_Level3_Shift up
            ]
        );
    }

    /// Matrix rows V1 and V3: a dead key and a cancelled or multi-character
    /// compose carry no single character — nothing goes out, never the
    /// US-table character for the physical key, and the release sends
    /// nothing either (the press owed no keysym). Built from real winit
    /// `Key` values through `key_text`.
    #[test]
    fn v1_and_v3_dead_and_no_character_send_nothing() {
        let (mut sink, mut rx) = live_sink();
        // V1: the German dead `´` press (winit: `Key::Dead`).
        let dead = Key::Dead(Some('\u{00b4}'));
        assert_eq!(
            sink.key_down_with_key_text(
                KeyCode::IntlBackslash,
                0,
                key_text(&dead, None, KeyCode::IntlBackslash),
            ),
            Ok(false)
        );
        // V3: a cancelled or multi-character compose (winit gives no single
        // character).
        let multi = Key::Character("ab".into());
        assert_eq!(
            sink.key_down_with_key_text(KeyCode::KeyA, 0, key_text(&multi, Some("ab"), KeyCode::KeyA)),
            Ok(false)
        );
        assert!(rx.try_recv().is_err(), "a dead key or a no-character compose must not queue anything");
        // The releases of keys whose press sent nothing send nothing.
        assert_eq!(sink.key_up(KeyCode::IntlBackslash, 0), Ok(true));
        assert_eq!(sink.key_up(KeyCode::KeyA, 0), Ok(true));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn ctrl_held_across_presses_and_released_once() {
        // The story's headline scenario: Ctrl held while other keys go.
        let (mut sink, mut rx) = live_sink();
        assert_eq!(sink.key_down(KeyCode::ControlLeft, 0), Ok(true));
        assert_eq!(sink.key_down(KeyCode::KeyC, 0x04), Ok(true));
        assert_eq!(sink.key_up(KeyCode::KeyC, 0x04), Ok(true));
        assert_eq!(sink.key_down(KeyCode::KeyV, 0x04), Ok(true));
        assert_eq!(sink.key_up(KeyCode::KeyV, 0x04), Ok(true));
        assert_eq!(sink.key_up(KeyCode::ControlLeft, 0), Ok(true));

        let mut got = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            got.push(msg);
        }
        assert_eq!(
            got,
            vec![
                RemoteInput::Key { code: 0xffe3, down: true }, // Control_L
                RemoteInput::Key { code: 0x63, down: true },   // c
                RemoteInput::Key { code: 0x63, down: false },
                RemoteInput::Key { code: 0x76, down: true },   // v
                RemoteInput::Key { code: 0x76, down: false },
                RemoteInput::Key { code: 0xffe3, down: false },
            ]
        );
    }

    #[test]
    fn full_key_up_stays_owed_until_release_keys() {
        // Matrix row *Full channel*: key_up refused Full stays owed; a later
        // accepted press does not cancel it; release_keys() sends it.
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        let mut rx = slot.go_online(gen).expect("online");
        let mut sink = RemoteSink::new(Arc::clone(&slot));

        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true));
        let _ = rx.try_recv(); // drain the press

        // Fill the channel: alternate button reports, each a mask change,
        // so every one queues (a repeated press would be deduplicated by
        // the auto-repeat guard). Capacity is 64.
        for i in 0..64 {
            assert_eq!(
                sink.send_mouse_report(if i % 2 == 0 { 0x01 } else { 0x00 }, 0, 0, 0),
                Ok(true),
                "report {i} should fit"
            );
        }
        // A press now hits a full channel and is dropped (never retried).
        assert_eq!(sink.key_down(KeyCode::KeyB, 0), Ok(false));
        // The release now hits a full channel and stays owed.
        assert_eq!(sink.key_up(KeyCode::KeyA, 0), Err(SinkError::Full));

        // Drain everything, then a press is accepted again — but the owed
        // release is not cancelled by it.
        while rx.try_recv().is_ok() {}
        assert_eq!(sink.key_down(KeyCode::KeyC, 0), Ok(true));
        assert_eq!(sink.release_keys(), Ok(true));

        // release_keys() sent ReleaseKeys (the debt survived the accepted
        // press); had the press cancelled it, nothing would be queued.
        let mut last = None;
        while let Ok(msg) = rx.try_recv() {
            last = Some(msg);
        }
        assert_eq!(last, Some(RemoteInput::ReleaseKeys));
        // The debt is settled: another release_keys sends nothing.
        assert_eq!(sink.release_keys(), Ok(true));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn mask_swap_right_and_middle() {
        // The HID↔RFB swap: right (HID bit 1) is RFB 4, middle (bit 2) is
        // RFB 2, left stays 1.
        assert_eq!(hid_mask_to_rfb(0x00), 0x00);
        assert_eq!(hid_mask_to_rfb(0x01), 0x01);
        assert_eq!(hid_mask_to_rfb(0x02), 0x04);
        assert_eq!(hid_mask_to_rfb(0x04), 0x02);
        assert_eq!(hid_mask_to_rfb(0x03), 0x05);
        assert_eq!(hid_mask_to_rfb(0x07), 0x07);
        // Bits beyond the three buttons are dropped.
        assert_eq!(hid_mask_to_rfb(0xF8), 0x00);
    }

    #[test]
    fn report_diffs_the_mask_and_swaps_bits() {
        let (mut sink, mut rx) = live_sink();
        // Right down: HID 0x02 → RFB 0x04.
        assert_eq!(sink.send_mouse_report(0x02, 0, 0, 0), Ok(true));
        match rx.try_recv().expect("right down") {
            RemoteInput::Buttons { rfb_mask, pointer } => {
                assert_eq!(rfb_mask, 0x04);
                assert_eq!(pointer, None, "no position ever sent");
            }
            other => panic!("expected Buttons, got {other:?}"),
        }
        // Same mask again: no new message.
        assert_eq!(sink.send_mouse_report(0x02, 5, 6, 0), Ok(true));
        assert!(rx.try_recv().is_err(), "an unchanged mask sends nothing");
        // Left added: HID 0x03 → RFB 0x05.
        assert_eq!(sink.send_mouse_report(0x03, 0, 0, 0), Ok(true));
        match rx.try_recv().expect("left added") {
            RemoteInput::Buttons { rfb_mask, .. } => assert_eq!(rfb_mask, 0x05),
            other => panic!("expected Buttons, got {other:?}"),
        }
        // Both released: HID 0x00 → RFB 0x00.
        assert_eq!(sink.send_mouse_report(0x00, 0, 0, 0), Ok(true));
        match rx.try_recv().expect("release") {
            RemoteInput::Buttons { rfb_mask, .. } => assert_eq!(rfb_mask, 0x00),
            other => panic!("expected Buttons, got {other:?}"),
        }
    }

    #[test]
    fn report_offline_press_latches_release_settles() {
        let mut sink = offline_sink();
        // A press on a dead channel latches.
        assert_eq!(sink.send_mouse_report(0x01, 0, 0, 0), Err(SinkError::Disconnected));

        // A live sink that goes offline with a button down: the release-only
        // report settles (the next connection lifts everything anyway).
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        let mut rx = slot.go_online(gen).expect("online");
        let mut sink2 = RemoteSink::new(Arc::clone(&slot));
        assert_eq!(sink2.send_mouse_report(0x01, 0, 0, 0), Ok(true));
        assert!(matches!(rx.try_recv(), Ok(RemoteInput::Buttons { rfb_mask: 0x01, .. })));
        slot.end(gen); // the connection died with left still down

        // Release-only report on the dead channel: Ok(true), mask follows.
        assert_eq!(sink2.send_mouse_report(0x00, 0, 0, 0), Ok(true));
        // A press on the dead channel: Disconnected (latch).
        assert_eq!(sink2.send_mouse_report(0x01, 0, 0, 0), Err(SinkError::Disconnected));
        // Motion-only report offline: dropped, no latch.
        assert_eq!(sink2.send_mouse_report(0x00, 3, 4, 0), Ok(true));
    }

    #[test]
    fn wheel_maps_to_signed_notches() {
        // The window scales one line by 4: ±4 → ±1 notch, capped at 10.
        assert_eq!(wheel_notches(4), 1);
        assert_eq!(wheel_notches(-4), -1);
        assert_eq!(wheel_notches(1), 1, "any motion is at least one notch");
        assert_eq!(wheel_notches(-127), -10, "capped at 10");
        assert_eq!(wheel_notches(127), 10);
        assert_eq!(wheel_notches(8), 2);
        assert_eq!(wheel_notches(-8), -2);
    }

    #[test]
    fn wheel_sends_button_bursts() {
        let (mut sink, mut rx) = live_sink();
        assert_eq!(sink.send_mouse_report(0x00, 0, 0, 4), Ok(true));
        match rx.try_recv().expect("wheel up") {
            RemoteInput::Wheel { notches } => assert_eq!(notches, 1),
            other => panic!("expected Wheel, got {other:?}"),
        }
        assert_eq!(sink.send_mouse_report(0x00, 0, 0, -8), Ok(true));
        match rx.try_recv().expect("wheel down") {
            RemoteInput::Wheel { notches } => assert_eq!(notches, -2),
            other => panic!("expected Wheel, got {other:?}"),
        }
        // No wheel: nothing sent.
        assert_eq!(sink.send_mouse_report(0x00, 0, 0, 0), Ok(true));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn absolute_move_scales_and_zero_size_is_ignored() {
        let (mut sink, mut rx) = live_sink();
        assert_eq!(sink.mouse_move_absolute(100, 200, 1000, 500), Ok(true));
        match rx.try_recv().expect("move") {
            RemoteInput::Pointer { x, y, ref_w, ref_h } => {
                assert_eq!((x, y, ref_w, ref_h), (100, 200, 1000, 500));
            }
            other => panic!("expected Pointer, got {other:?}"),
        }
        // Zero width or height: ignored, nothing sent.
        assert_eq!(sink.mouse_move_absolute(0, 0, 0, 500), Ok(false));
        assert_eq!(sink.mouse_move_absolute(0, 0, 1000, 0), Ok(false));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn absolute_move_above_half_full_is_refused_but_rides() {
        // Matrix row *Mouse flood*: moves above half-full are refused so
        // releases keep room; the latest position rides the next Buttons.
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        let mut rx = slot.go_online(gen).expect("online");
        let mut sink = RemoteSink::new(Arc::clone(&slot));

        // Fill to exactly half (32 of 64): still allowed.
        for i in 0..32u16 {
            assert_eq!(
                sink.mouse_move_absolute(i, 0, 100, 100),
                Ok(true),
                "move {i} should fit"
            );
        }
        assert_eq!(slot.queue_load(gen), Some((32, 64)));
        // One more fills it: now above half-full → refused.
        assert_eq!(sink.mouse_move_absolute(50, 0, 100, 100), Ok(false));
        assert_eq!(slot.queue_load(gen), Some((32, 64)), "the refused move queued nothing");

        // A button press now carries the refused position (50, 0) — the
        // window's last absolute move. Drain the 32 queued moves first, then
        // the Buttons message is next.
        assert_eq!(sink.send_mouse_report(0x01, 0, 0, 0), Ok(true));
        for _ in 0..32 {
            assert!(matches!(rx.try_recv(), Ok(RemoteInput::Pointer { .. })));
        }
        match rx.try_recv().expect("buttons") {
            RemoteInput::Buttons { rfb_mask, pointer } => {
                assert_eq!(rfb_mask, 0x01);
                assert_eq!(pointer, Some(PointerPos { x: 50, y: 0, ref_w: 100, ref_h: 100 }));
            }
            other => panic!("expected Buttons, got {other:?}"),
        }
        // Everything was received: the driver notes the drain and moves
        // flow again.
        slot.note_received(gen, 33);
        assert_eq!(slot.queue_load(gen), Some((0, 64)));
        assert_eq!(sink.mouse_move_absolute(60, 0, 100, 100), Ok(true));
    }

    #[test]
    fn queue_load_tracks_the_current_generation() {
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        let mut rx = slot.go_online(gen).expect("online");
        let mut sink = RemoteSink::new(Arc::clone(&slot));
        assert_eq!(sink.queue_load(), Some((0, 64)));
        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true));
        assert_eq!(sink.queue_load(), Some((1, 64)));
        let _ = rx.try_recv();
        slot.note_received(gen, 1);
        assert_eq!(sink.queue_load(), Some((0, 64)));

        // A newer connection replaces the old one: the sink follows it.
        let gen2 = slot.begin_connection();
        slot.go_online(gen2).expect("online again");
        assert_eq!(sink.queue_load(), Some((0, 64)));
    }

    #[test]
    fn auto_repeat_sends_one_press() {
        // Matrix row *Auto-repeat*: key_down twice without key_up → one
        // KeyEvent down on the wire; the guard resets on a new connection
        // (see the next test).
        let (mut sink, mut rx) = live_sink();
        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true));
        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true), "the repeat is accepted");
        let mut got = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            got.push(msg);
        }
        assert_eq!(got, vec![RemoteInput::Key { code: 0x61, down: true }]);

        // The release goes out once, and the guard is free for the next
        // press.
        assert_eq!(sink.key_up(KeyCode::KeyA, 0), Ok(true));
        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true));
        let mut got = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            got.push(msg);
        }
        assert_eq!(
            got,
            vec![
                RemoteInput::Key { code: 0x61, down: false },
                RemoteInput::Key { code: 0x61, down: true },
            ]
        );
    }

    #[test]
    fn new_connection_resets_the_per_connection_state() {
        // A reconnect replaces the driver: the sink follows the new
        // generation. The new connection releases everything at start, so
        // the repeat guard and the mask diff start over — the still-held
        // key presses again and the same mask is sent again.
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        let mut rx = slot.go_online(gen).expect("online");
        let mut sink = RemoteSink::new(Arc::clone(&slot));

        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true));
        assert_eq!(sink.send_mouse_report(0x01, 0, 0, 0), Ok(true));
        let _ = rx.try_recv();
        let _ = rx.try_recv();
        slot.end(gen); // the connection died

        let gen2 = slot.begin_connection();
        let mut rx2 = slot.go_online(gen2).expect("online again");

        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true));
        assert_eq!(sink.send_mouse_report(0x01, 0, 0, 0), Ok(true));
        let mut got = Vec::new();
        while let Ok(msg) = rx2.try_recv() {
            got.push(msg);
        }
        assert_eq!(
            got,
            vec![
                RemoteInput::Key { code: 0x61, down: true },
                RemoteInput::Buttons { rfb_mask: 0x01, pointer: None },
            ]
        );
    }

    #[test]
    fn press_does_not_replace_state() {
        // The window consults this: an accepted press must not cancel an
        // owed release on a VNC sink (matrix row *Full channel*).
        let (sink, _rx) = live_sink();
        assert!(!sink.press_replaces_state());
        // The other sinks keep the default (true).
        use crate::input_sink::fake::RecordingSink;
        assert!(RecordingSink::default().press_replaces_state());
    }

    #[test]
    fn clone_shares_the_slot_and_same_channel_agrees() {
        let slot = Arc::new(InputSlot::new());
        let sink = RemoteSink::new(Arc::clone(&slot));
        let clone = sink.clone_sink();
        assert!(sink.same_channel(clone.as_ref()));
        // A different slot is a different channel.
        let other_slot = Arc::new(InputSlot::new());
        let other = RemoteSink::new(other_slot);
        assert!(!sink.same_channel(&other));
    }

    #[test]
    fn release_all_clears_the_local_state() {
        let (mut sink, mut rx) = live_sink();
        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true));
        assert_eq!(sink.send_mouse_report(0x01, 0, 0, 0), Ok(true));
        assert_eq!(sink.release_all(), Ok(true));
        // Drain the press and the mask report, then ReleaseAll is next.
        let _ = rx.try_recv();
        let _ = rx.try_recv();
        match rx.try_recv().expect("release_all") {
            RemoteInput::ReleaseAll => {}
            other => panic!("expected ReleaseAll, got {other:?}"),
        }
        // The owed key is settled and the mask is back to 0.
        assert_eq!(sink.release_keys(), Ok(true));
        assert!(rx.try_recv().is_err(), "nothing owed after release_all");
        // A press after release_all is a fresh edge.
        assert_eq!(sink.send_mouse_report(0x01, 0, 0, 0), Ok(true));
        match rx.try_recv().expect("fresh press") {
            RemoteInput::Buttons { rfb_mask, .. } => assert_eq!(rfb_mask, 0x01),
            other => panic!("expected Buttons, got {other:?}"),
        }
    }
}