//! [`InputSink`] for a remote source (story 9.3, task 4; story 10.5, task 3).
//!
//! A `RemoteSink` is the window-side handle on one [`InputSlot`]: every
//! method translates a winit event into [`RemoteInput`] messages and pushes
//! them with `try_send` — never blocking, never panicking. The capture-side
//! driver drains the channel and sends the RFB requests; this file only
//! decides *what* goes in and *what* the window is told back.
//!
//! The [`InputDialect`] picks the wire dialect: keysyms (VNC) send keysyms
//! and absolute positions, scancodes (SPICE) send PC set 1 scancodes and, in
//! server mouse mode, relative motion.
//!
//! A SPICE report is all or nothing: the whole report (motion, buttons,
//! wheel) must fit the slot before any of it is sent, so the window's retry
//! after `Err(Full)` repeats nothing.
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
//! - **Motion** (VNC) is absolute-only: relative moves and motion inside a
//!   report are ignored; a pointer move above half-full channel is refused
//!   (`Ok(false)`) but remembered, so it rides the next `Buttons` message
//!   and releases keep room (plan P8). SPICE in relative mode does the
//!   opposite: positions are remembered but not sent, deltas ride the
//!   report.
//!
//! `queue_load` returns the slot's real channel fill, so the window's
//! backpressure gating sees actual numbers.

use std::any::Any;
use std::sync::Arc;

use log::debug;
use pouncelot_config::InputDialect;
use remote_input::{PointerMode, PointerPos, RemoteInput, InputSendError, InputSlot};
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use crate::input_sink::{InputSink, KeyText, SinkError};
use crate::pc_scancode::pc_scancode;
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
    /// code its press sent (VNC keysym, SPICE scancode): Shift may change
    /// before the key comes up, and the release must name the code the
    /// server holds.
    owed_keys: Vec<(KeyCode, u32)>,
    /// The wire dialect: the only place the dialects differ is the press
    /// number and the relative-motion path.
    dialect: InputDialect,
    /// The HID-order button mask of the last accepted report, for the diff
    /// that decides whether a `Buttons` message is due.
    last_mask: u8,
    /// The latest absolute position the window asked for, window-relative.
    /// Remembered even when the move itself was refused (channel above
    /// half-full), so it rides the next `Buttons` message (plan P8).
    last_position: Option<PointerPos>,
}

impl RemoteSink {
    /// A sink on `slot` speaking `dialect`. No generation is passed: the
    /// capture thread owns the generation (it calls `begin_connection` per
    /// connection), and the sink follows the slot's current one.
    pub fn new(slot: Arc<InputSlot>, dialect: InputDialect) -> Self {
        let gen_seen = slot.current_gen();
        Self {
            slot,
            gen_seen,
            owed_keys: Vec::new(),
            dialect,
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
            debug!("remote input: generation {} → {} — per-connection state reset", self.gen_seen, gen);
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

    /// The press itself. VNC: [`keysym_for_press`] decides the keysym from
    /// what winit reported (`key_text`, `None` for no character
    /// information) and the US table. SPICE: the key's number from
    /// [`pc_scancode`]; modifiers and text are ignored — the guest's layout
    /// decides the character. Shared by [`RemoteSink::key_down`] and the
    /// [`KeyText`] path in the [`InputSink`] impl below.
    fn send_press(
        &mut self,
        key_code: KeyCode,
        modifiers: u8,
        key_text: Option<KeyText>,
    ) -> Result<bool, SinkError> {
        let code = match self.dialect {
            InputDialect::Keysyms => {
                let shift = modifiers & HID_SHIFT_MASK != 0;
                let shortcut = modifiers & !HID_SHIFT_MASK != 0;
                keysym_for_press(key_code, key_text, shift, shortcut)
            }
            InputDialect::Scancodes => pc_scancode(key_code),
        };
        let Some(code) = code else {
            debug!("remote input: unmapped key {:?} — nothing sent", key_code);
            return Ok(false);
        };
        // Reset the guard when a newer connection replaced the old one.
        self.current_gen();
        if self.owed_keys.iter().any(|(held, _)| *held == key_code) {
            // Auto-repeat (matrix row *Auto-repeat*): the key is already
            // down on the server — one key down per press. The window
            // filters OS repeats, so this is the belt-and-braces guard; it
            // resets on each new connection.
            debug!("remote input: key {code:#x} already held — repeat dropped");
            return Ok(true);
        }
        match self.send(RemoteInput::Key { code, down: true }) {
            Ok(()) => {
                // The driver marks the key held before it sends; remember
                // that this press went out so `key_up` knows to release it.
                self.owed_keys.push((key_code, code));
                Ok(true)
            }
            Err(SinkError::Full) => {
                debug!("remote input: channel full — press dropped (never retried)");
                Ok(false)
            }
            Err(SinkError::Disconnected) => {
                debug!("remote input: offline — press refused");
                Err(SinkError::Disconnected)
            }
        }
    }

    /// The VNC report: mask diff with the RFB bit swap, then the wheel.
    fn send_mouse_report_vnc(&mut self, buttons: u8, wheel: i8) -> Result<bool, SinkError> {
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
                    debug!("remote input: channel full — report retried");
                    return Err(SinkError::Full);
                }
                Err(SinkError::Disconnected) => {
                    if pressing {
                        // A press on a dead channel: the window latches the
                        // target (E09-REQ-13).
                        debug!("remote input: offline — press refused");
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
                    debug!("remote input: offline — wheel dropped (no latch)");
                    Ok(false)
                }
            }
        } else {
            Ok(true)
        }
    }

    /// The SPICE report (story 10.5, task 3): one report is all or nothing.
    /// Count the messages it needs — motion (relative mode only, when not
    /// both zero), buttons on a mask change, wheel when not 0 — and when the
    /// slot cannot hold them all, refuse the whole report (`Err(Full)`) before
    /// sending anything: the window repeats the whole report after `Err(Full)`,
    /// so nothing may have gone out. The window thread is the only sender, so
    /// the sends that follow cannot be refused as full. Order: motion, then
    /// buttons, then wheel (M8: the click lands at the new position). Offline
    /// (row R3): a report with a new press is `Err(Disconnected)`; one with
    /// only motion (or only releases) is `Ok(true)` and dropped, never sent
    /// later.
    fn send_mouse_report_spice(
        &mut self,
        buttons: u8,
        dx: i8,
        dy: i8,
        wheel: i8,
    ) -> Result<bool, SinkError> {
        let mask_changed = buttons != self.last_mask;
        let pressing = buttons & !self.last_mask != 0;
        let motion = self.slot.pointer_mode() == PointerMode::Relative && (dx != 0 || dy != 0);
        let needed = usize::from(motion) + usize::from(mask_changed) + usize::from(wheel != 0);
        if needed > 0 {
            // `None` when nothing is live: the sends below answer
            // `Disconnected` instead.
            if let Some((queued, capacity)) = self.slot.queue_load(self.slot.current_gen()) {
                if queued + needed > capacity {
                    debug!("remote input: channel full — SPICE report not sent, retried whole");
                    return Err(SinkError::Full);
                }
            }
        }
        if motion {
            match self.send(RemoteInput::Motion { dx: i32::from(dx), dy: i32::from(dy) }) {
                Ok(()) => {}
                Err(SinkError::Full) => return Err(SinkError::Full),
                Err(SinkError::Disconnected) => {
                    return self.settle_spice_offline(mask_changed, buttons, wheel, pressing);
                }
            }
        }
        if mask_changed {
            let rfb = hid_mask_to_rfb(buttons);
            match self.send(RemoteInput::Buttons { rfb_mask: rfb, pointer: self.last_position }) {
                Ok(()) => {
                    self.last_mask = buttons;
                }
                Err(SinkError::Full) => {
                    debug!("remote input: channel full — SPICE report retried whole");
                    return Err(SinkError::Full);
                }
                Err(SinkError::Disconnected) => {
                    return self.settle_spice_offline(mask_changed, buttons, wheel, pressing);
                }
            }
        }
        if wheel != 0 {
            let notches = wheel_notches(wheel);
            match self.send(RemoteInput::Wheel { notches }) {
                Ok(()) => Ok(true),
                Err(SinkError::Full) => Err(SinkError::Full),
                Err(SinkError::Disconnected) => {
                    debug!("remote input: offline — wheel dropped (no latch)");
                    Ok(false)
                }
            }
        } else {
            Ok(true)
        }
    }

    /// A SPICE report that met a dead channel without a new press: a changed
    /// mask settles so the diff stays in step with the window's delivered
    /// mask, everything is dropped (the queue dies with the connection), and
    /// the wheel drops without a latch (row R3).
    fn settle_spice_offline(
        &mut self,
        mask_changed: bool,
        buttons: u8,
        wheel: i8,
        pressing: bool,
    ) -> Result<bool, SinkError> {
        if pressing {
            // A press on a dead channel: the window latches the target
            // (E09-REQ-13).
            debug!("remote input: offline — press refused");
            return Err(SinkError::Disconnected);
        }
        if mask_changed {
            self.last_mask = buttons;
        }
        if wheel != 0 {
            debug!("remote input: offline — wheel dropped (no latch)");
            Ok(false)
        } else {
            Ok(true)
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
        let Some(&(_, code)) = self.owed_keys.iter().find(|(held, _)| *held == key_code) else {
            // Unmapped, never pressed or already released: nothing to do.
            return Ok(true);
        };
        match self.send(RemoteInput::Key { code, down: false }) {
            Ok(()) => {
                self.owed_keys.retain(|(held, _)| *held != key_code);
                Ok(true)
            }
            Err(SinkError::Full) => {
                debug!("remote input: channel full — release of {code:#x} stays owed");
                Err(SinkError::Full)
            }
            Err(SinkError::Disconnected) => {
                // Offline release: the driver's next start-of-connection
                // releases cover this key, so the debt is settled here.
                self.owed_keys.retain(|(held, _)| *held != key_code);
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
                debug!("remote input: channel full — release_keys stays owed");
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

    /// VNC and SPICE in absolute mode ignore it — the window forwards
    /// relative motion through [`InputSink::send_mouse_report`] instead.
    /// SPICE in server mouse mode (relative): the deltas are the whole
    /// report (matrix row M2).
    fn mouse_move_relative(&mut self, dx: i8, dy: i8) -> Result<bool, SinkError> {
        match self.dialect {
            InputDialect::Keysyms => Ok(false),
            InputDialect::Scancodes if self.slot.pointer_mode() == PointerMode::Relative => {
                self.send_mouse_report(self.last_mask, dx, dy, 0)
            }
            InputDialect::Scancodes => Ok(false),
        }
    }

    /// Absolute move: remembered even when refused, so the latest position
    /// rides the next `Buttons` message; above half-full or saturated →
    /// dropped (`Ok(false)`, releases keep room); zero size → ignored.
    /// SPICE in relative mode sends nothing (M1/M2): the position is only
    /// remembered, and the call is accepted.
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
        if self.dialect == InputDialect::Scancodes && self.slot.pointer_mode() == PointerMode::Relative {
            self.last_position = Some(pos);
            return Ok(true);
        }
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
                debug!("remote input: offline — move dropped (no latch)");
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
                debug!("remote input: channel full — release_all stays pending");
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

    /// One mouse report, in the protocol's dialect. VNC: diff the HID mask,
    /// send a `Buttons` message on a change (carrying the latest position),
    /// then the wheel as button 4/5 bursts; relative motion is ignored.
    /// SPICE: all or nothing (see [`RemoteSink::send_mouse_report_spice`]).
    /// Offline in both: a report that presses is `Err(Disconnected)`, one
    /// that only releases or moves is `Ok(true)` and dropped.
    fn send_mouse_report(&mut self, buttons: u8, dx: i8, dy: i8, wheel: i8) -> Result<bool, SinkError> {
        // Reset the diff when a newer connection replaced the old one.
        self.current_gen();
        match self.dialect {
            InputDialect::Keysyms => self.send_mouse_report_vnc(buttons, wheel),
            InputDialect::Scancodes => self.send_mouse_report_spice(buttons, dx, dy, wheel),
        }
    }

    /// The slot's real channel fill, so the window's backpressure gating
    /// sees actual numbers; `None` when nothing is live to gate.
    fn queue_load(&self) -> Option<(usize, usize)> {
        self.slot.queue_load(self.slot.current_gen())
    }

    /// Whether the source can take input right now: the slot has a live
    /// sender for its current generation. A connection that is down, or a
    /// newer one that has not gone online yet, answers `Some(false)`.
    fn connected(&self) -> Option<bool> {
        Some(self.queue_load().is_some())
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
        (RemoteSink::new(slot, InputDialect::Keysyms), rx)
    }

    /// A sink on a slot whose connection is down (no `go_online`).
    fn offline_sink() -> RemoteSink {
        let slot = Arc::new(InputSlot::new());
        slot.begin_connection();
        RemoteSink::new(slot, InputDialect::Keysyms)
    }

    /// The window gates control on this: `Some(true)` only while the slot has
    /// a live sender, `Some(false)` once the connection is down — including
    /// after a newer connection began and has not gone online yet.
    #[test]
    fn connected_follows_the_slot() {
        let (sink, _rx) = live_sink();
        assert_eq!(sink.connected(), Some(true), "an online slot takes input");

        let sink = offline_sink();
        assert_eq!(sink.connected(), Some(false), "a slot that never went online does not");

        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        let rx = slot.go_online(gen).expect("slot online");
        let sink = RemoteSink::new(slot.clone(), InputDialect::Keysyms);
        assert_eq!(sink.connected(), Some(true));

        // A new connection resets the slot: the sink follows the current
        // generation, so control is off until that driver goes online.
        let _new_gen = slot.begin_connection();
        assert_eq!(sink.connected(), Some(false), "a newer connection is not online yet");
        drop(rx);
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

    /// Matrix row *Unmapped key* and row K5: a key with no code in the
    /// dialect sends nothing — `Ok(false)`, nothing queued — and its
    /// release has nothing to settle. F25 exists in winit but the keysym
    /// table stops at F24 (vnc_keysym notes); F13 has no set 1 make code.
    #[test]
    fn unmapped_keys_send_nothing() {
        let (spice_sink, spice_rx, ..) = live_spice_sink(PointerMode::Absolute);
        for (name, (mut sink, mut rx), key) in [
            ("vnc", live_sink(), KeyCode::F25),
            ("spice", (spice_sink, spice_rx), KeyCode::F13),
        ] {
            assert_eq!(sink.key_down(key, 0), Ok(false), "{name}: an unmapped key is refused");
            assert!(rx.try_recv().is_err(), "{name}: an unmapped key must not queue anything");
            // Release of a key that was never pressed: nothing to release.
            assert_eq!(sink.key_up(key, 0), Ok(true), "{name}: the release settles");
            assert!(rx.try_recv().is_err(), "{name}: nothing to settle after the release");
        }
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
        let mut sink = RemoteSink::new(Arc::clone(&slot), InputDialect::Keysyms);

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
        let mut sink2 = RemoteSink::new(Arc::clone(&slot), InputDialect::Keysyms);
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
        let mut sink = RemoteSink::new(Arc::clone(&slot), InputDialect::Keysyms);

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
        let mut sink = RemoteSink::new(Arc::clone(&slot), InputDialect::Keysyms);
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

    /// Matrix row *Auto-repeat* and row K6: key_down twice without key_up
    /// → one KeyEvent down on the wire (the guest repeats); the release
    /// goes out once and the guard is free for the next press. The guard
    /// resets on a new connection (see the next test).
    #[test]
    fn auto_repeat_sends_one_press() {
        let (spice_sink, spice_rx, ..) = live_spice_sink(PointerMode::Absolute);
        for (name, (mut sink, mut rx), code) in [
            ("vnc", live_sink(), 0x61),
            ("spice", (spice_sink, spice_rx), 0x1e),
        ] {
            assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true), "{name}: the press is accepted");
            assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true), "{name}: the repeat is accepted");
            let mut got = Vec::new();
            while let Ok(msg) = rx.try_recv() {
                got.push(msg);
            }
            assert_eq!(got, vec![RemoteInput::Key { code, down: true }], "{name}: one press on the wire");

            // The release goes out once, and the guard is free for the next
            // press.
            assert_eq!(sink.key_up(KeyCode::KeyA, 0), Ok(true), "{name}: the release");
            assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true), "{name}: the next press");
            let mut got = Vec::new();
            while let Ok(msg) = rx.try_recv() {
                got.push(msg);
            }
            assert_eq!(
                got,
                vec![
                    RemoteInput::Key { code, down: false },
                    RemoteInput::Key { code, down: true },
                ],
                "{name}: up then down"
            );
        }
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
        let mut sink = RemoteSink::new(Arc::clone(&slot), InputDialect::Keysyms);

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
        let sink = RemoteSink::new(Arc::clone(&slot), InputDialect::Keysyms);
        let clone = sink.clone_sink();
        assert!(sink.same_channel(clone.as_ref()));
        // A different slot is a different channel.
        let other_slot = Arc::new(InputSlot::new());
        let other = RemoteSink::new(other_slot, InputDialect::Keysyms);
        assert!(!sink.same_channel(&other));
    }

    /// Row R5 in both dialects: release-all — a held key and button are all
    /// released, the local state clears, and nothing stays owed; a press
    /// after it is a fresh edge.
    #[test]
    fn release_all_clears_the_local_state() {
        let (spice_sink, spice_rx, ..) = live_spice_sink(PointerMode::Relative);
        for (name, (mut sink, mut rx)) in [("vnc", live_sink()), ("spice", (spice_sink, spice_rx))] {
            assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true), "{name}: the press");
            assert_eq!(sink.send_mouse_report(0x01, 0, 0, 0), Ok(true), "{name}: the button report");
            assert_eq!(sink.release_all(), Ok(true), "{name}: release_all");
            // Drain the press and the mask report, then ReleaseAll is next.
            let _ = rx.try_recv();
            let _ = rx.try_recv();
            match rx.try_recv().unwrap_or_else(|e| panic!("{name}: release_all: {e}")) {
                RemoteInput::ReleaseAll => {}
                other => panic!("{name}: expected ReleaseAll, got {other:?}"),
            }
            // The owed key is settled and the mask is back to 0.
            assert_eq!(sink.release_keys(), Ok(true), "{name}: the owed key settles");
            assert!(rx.try_recv().is_err(), "{name}: nothing owed after release_all");
            // A press after release_all is a fresh edge.
            assert_eq!(sink.send_mouse_report(0x01, 0, 0, 0), Ok(true), "{name}: the fresh press");
            match rx.try_recv().unwrap_or_else(|e| panic!("{name}: fresh press: {e}")) {
                RemoteInput::Buttons { rfb_mask, .. } => assert_eq!(rfb_mask, 0x01, "{name}: the fresh mask"),
                other => panic!("{name}: expected Buttons, got {other:?}"),
            }
        }
    }

    // ---- SPICE (story 10.5, task 3) ----

    /// A SPICE sink in `mode` on a live slot: the sink, the driver-side
    /// receiver, the slot and its generation (for `note_received`).
    fn live_spice_sink(
        mode: PointerMode,
    ) -> (RemoteSink, tokio::sync::mpsc::Receiver<RemoteInput>, Arc<InputSlot>, u64) {
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        let rx = slot.go_online(gen).expect("slot online");
        slot.set_pointer_mode(gen, mode);
        (RemoteSink::new(Arc::clone(&slot), InputDialect::Scancodes), rx, slot, gen)
    }

    /// Row K1: A goes as scancode 0x1e down, up — and the character a local
    /// layout produced is ignored for SPICE: text "q" on the physical A key
    /// still gives 0x1e (the guest's layout decides the character).
    #[test]
    fn spice_k1_a_goes_as_its_scancode() {
        let (mut sink, mut rx, _slot, _gen) = live_spice_sink(PointerMode::Absolute);
        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true));
        assert_eq!(
            rx.try_recv().expect("press"),
            RemoteInput::Key { code: 0x1e, down: true }
        );
        assert_eq!(sink.key_up(KeyCode::KeyA, 0), Ok(true));
        assert_eq!(
            rx.try_recv().expect("release"),
            RemoteInput::Key { code: 0x1e, down: false }
        );
        assert_eq!(
            sink.key_down_with_key_text(KeyCode::KeyA, 0, KeyText::Char('q')),
            Ok(true)
        );
        assert_eq!(
            rx.try_recv().expect("press with text"),
            RemoteInput::Key { code: 0x1e, down: true }
        );
    }

    /// A move refused above half full rides the next click, as with VNC, so
    /// the click lands where the user's pointer is.
    #[test]
    fn spice_a_refused_move_rides_the_next_click() {
        let (mut sink, mut rx, _slot, _gen) = live_spice_sink(PointerMode::Absolute);
        while !sink.above_half_full() {
            sink.send(RemoteInput::Wheel { notches: 1 }).expect("room");
        }
        assert_eq!(sink.mouse_move_absolute(5, 6, 800, 600), Ok(false));
        assert_eq!(sink.send_mouse_report(0x01, 0, 0, 0), Ok(true));
        let mut last = None;
        while let Ok(msg) = rx.try_recv() {
            last = Some(msg);
        }
        let pointer = Some(PointerPos { x: 5, y: 6, ref_w: 800, ref_h: 600 });
        assert_eq!(last, Some(RemoteInput::Buttons { rfb_mask: 0x01, pointer }));
    }

    /// Row M1: client mouse mode — positions are sent, relative motion is
    /// ignored (VNC's rule).
    #[test]
    fn spice_m1_absolute_mode_sends_positions_ignores_motion() {
        let (mut sink, mut rx, _slot, _gen) = live_spice_sink(PointerMode::Absolute);
        assert_eq!(sink.mouse_move_absolute(100, 200, 1000, 500), Ok(true));
        match rx.try_recv().expect("move") {
            RemoteInput::Pointer { x, y, ref_w, ref_h } => {
                assert_eq!((x, y, ref_w, ref_h), (100, 200, 1000, 500));
            }
            other => panic!("expected Pointer, got {other:?}"),
        }
        // Relative motion: ignored, as VNC.
        assert_eq!(sink.mouse_move_relative(3, 4), Ok(false));
        assert_eq!(sink.send_mouse_report(0x01, 3, 4, 0), Ok(true));
        match rx.try_recv().expect("buttons") {
            RemoteInput::Buttons { rfb_mask, .. } => assert_eq!(rfb_mask, 0x01),
            other => panic!("expected Buttons, got {other:?}"),
        }
        assert!(rx.try_recv().is_err(), "no motion in absolute mode");
    }

    /// Row M2: server mouse mode — the deltas are the report, positions are
    /// remembered but never sent.
    #[test]
    fn spice_m2_relative_mode_sends_motion_not_positions() {
        let (mut sink, mut rx, _slot, _gen) = live_spice_sink(PointerMode::Relative);
        // The position is remembered, nothing sent, and the call is accepted.
        assert_eq!(sink.mouse_move_absolute(100, 200, 1000, 500), Ok(true));
        assert!(rx.try_recv().is_err(), "no position is sent in relative mode");
        assert_eq!(
            sink.last_position,
            Some(PointerPos { x: 100, y: 200, ref_w: 1000, ref_h: 500 }),
            "the position is still remembered"
        );
        // The deltas ride the report.
        assert_eq!(sink.mouse_move_relative(3, -4), Ok(true));
        match rx.try_recv().expect("motion") {
            RemoteInput::Motion { dx, dy } => assert_eq!((dx, dy), (3, -4)),
            other => panic!("expected Motion, got {other:?}"),
        }
    }

    /// One SPICE report arrives in order: motion, then buttons, then wheel.
    #[test]
    fn spice_report_orders_motion_buttons_wheel() {
        let (mut sink, mut rx, _slot, _gen) = live_spice_sink(PointerMode::Relative);
        assert_eq!(sink.send_mouse_report(0x01, 3, 4, 4), Ok(true));
        match rx.try_recv().expect("motion") {
            RemoteInput::Motion { dx, dy } => assert_eq!((dx, dy), (3, 4)),
            other => panic!("expected Motion first, got {other:?}"),
        }
        match rx.try_recv().expect("buttons") {
            RemoteInput::Buttons { rfb_mask, pointer } => {
                assert_eq!(rfb_mask, 0x01);
                assert_eq!(pointer, None);
            }
            other => panic!("expected Buttons second, got {other:?}"),
        }
        match rx.try_recv().expect("wheel") {
            RemoteInput::Wheel { notches } => assert_eq!(notches, 1),
            other => panic!("expected Wheel last, got {other:?}"),
        }
        assert!(rx.try_recv().is_err());
    }

    /// All or nothing: a report that does not fit queues nothing and gives
    /// `Err(Full)`; after the driver drains, the same report arrives once.
    #[test]
    fn spice_report_that_does_not_fit_is_all_or_nothing() {
        let (mut sink, mut rx, slot, gen) = live_spice_sink(PointerMode::Relative);
        // Fill the channel to one free place: 63 mask changes queue one
        // message each (capacity 64).
        for i in 0..63 {
            assert_eq!(
                sink.send_mouse_report(if i % 2 == 0 { 0x01 } else { 0x00 }, 0, 0, 0),
                Ok(true),
                "fill report {i} should fit"
            );
        }
        assert_eq!(slot.queue_load(gen), Some((63, 64)));
        // Motion + a press needs two places: the whole report is refused
        // before anything is sent.
        assert_eq!(sink.send_mouse_report(0x00, 3, 4, 0), Err(SinkError::Full));
        assert_eq!(slot.queue_load(gen), Some((63, 64)), "the refused report queued nothing");
        // The driver drains and notes the receipts; the same report now
        // arrives once, whole.
        let mut drained = 0;
        while rx.try_recv().is_ok() {
            drained += 1;
        }
        assert_eq!(drained, 63);
        slot.note_received(gen, 63);
        assert_eq!(sink.send_mouse_report(0x00, 3, 4, 0), Ok(true));
        let mut got = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            got.push(msg);
        }
        assert_eq!(
            got,
            vec![
                RemoteInput::Motion { dx: 3, dy: 4 },
                RemoteInput::Buttons { rfb_mask: 0x00, pointer: None },
            ],
            "the retried report arrives exactly once"
        );
    }

    /// Row M6: left, right and middle give the SPICE masks 1, 4 and 2
    /// (SPICE order: left 1, middle 2, right 4).
    #[test]
    fn spice_m6_button_masks() {
        let (mut sink, mut rx, _slot, _gen) = live_spice_sink(PointerMode::Absolute);
        assert_eq!(sink.mouse_button_down(MouseButton::Left), Ok(true));
        assert!(matches!(rx.try_recv(), Ok(RemoteInput::Buttons { rfb_mask: 0x01, .. })));
        assert_eq!(sink.mouse_button_up(MouseButton::Left), Ok(true));
        assert!(matches!(rx.try_recv(), Ok(RemoteInput::Buttons { rfb_mask: 0x00, .. })));
        assert_eq!(sink.mouse_button_down(MouseButton::Right), Ok(true));
        assert!(matches!(rx.try_recv(), Ok(RemoteInput::Buttons { rfb_mask: 0x04, .. })));
        assert_eq!(sink.mouse_button_up(MouseButton::Right), Ok(true));
        assert!(matches!(rx.try_recv(), Ok(RemoteInput::Buttons { rfb_mask: 0x00, .. })));
        assert_eq!(sink.mouse_button_down(MouseButton::Middle), Ok(true));
        assert!(matches!(rx.try_recv(), Ok(RemoteInput::Buttons { rfb_mask: 0x02, .. })));
        assert_eq!(sink.mouse_button_up(MouseButton::Middle), Ok(true));
        assert!(matches!(rx.try_recv(), Ok(RemoteInput::Buttons { rfb_mask: 0x00, .. })));
    }

    /// Row M7: wheel up and down — signed notches, capped at 10 a report.
    #[test]
    fn spice_m7_wheel_up_and_down() {
        let (mut sink, mut rx, _slot, _gen) = live_spice_sink(PointerMode::Relative);
        assert_eq!(sink.scroll(4), Ok(true));
        assert!(matches!(rx.try_recv(), Ok(RemoteInput::Wheel { notches: 1 })));
        assert_eq!(sink.scroll(-4), Ok(true));
        assert!(matches!(rx.try_recv(), Ok(RemoteInput::Wheel { notches: -1 })));
        // A big wheel value is still one report, capped at 10 notches.
        assert_eq!(sink.send_mouse_report(0x00, 0, 0, 127), Ok(true));
        assert!(matches!(rx.try_recv(), Ok(RemoteInput::Wheel { notches: 10 })));
    }

    /// Row R3: offline — a press is refused (and never sent later),
    /// releases settle, a motion-only report is `Ok(true)` and dropped,
    /// never `Disconnected`, and nothing of it arrives after the connection
    /// comes back.
    #[test]
    fn spice_r3_offline() {
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        slot.set_pointer_mode(gen, PointerMode::Relative);
        let mut sink = RemoteSink::new(slot.clone(), InputDialect::Scancodes);
        // A key press on a dead channel latches.
        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Err(SinkError::Disconnected));
        // The release settles.
        assert_eq!(sink.key_up(KeyCode::KeyA, 0), Ok(true));
        // A press report latches.
        assert_eq!(sink.send_mouse_report(0x01, 0, 0, 0), Err(SinkError::Disconnected));
        // A release-only report settles.
        assert_eq!(sink.send_mouse_report(0x00, 0, 0, 0), Ok(true));
        // A motion-only report: accepted and dropped, never Disconnected.
        assert_eq!(sink.send_mouse_report(0x00, 3, 4, 0), Ok(true));
        // The connection comes back: nothing of the offline calls arrived.
        let mut rx = slot.go_online(gen).expect("slot online");
        assert!(rx.try_recv().is_err(), "nothing queued while offline");
        // And input works now.
        assert_eq!(sink.key_down(KeyCode::KeyA, 0), Ok(true));
        assert!(matches!(rx.try_recv(), Ok(RemoteInput::Key { code: 0x1e, down: true })));

        // A sink that goes offline with a button down: the release-only
        // report settles (the next connection lifts everything anyway).
        let slot2 = Arc::new(InputSlot::new());
        let gen2 = slot2.begin_connection();
        slot2.set_pointer_mode(gen2, PointerMode::Relative);
        let mut rx2 = slot2.go_online(gen2).expect("online");
        let mut sink2 = RemoteSink::new(Arc::clone(&slot2), InputDialect::Scancodes);
        assert_eq!(sink2.send_mouse_report(0x01, 0, 0, 0), Ok(true));
        assert!(matches!(rx2.try_recv(), Ok(RemoteInput::Buttons { rfb_mask: 0x01, .. })));
        slot2.end(gen2); // the connection died with left still down
        // Release-only report on the dead channel: Ok(true), mask follows.
        assert_eq!(sink2.send_mouse_report(0x00, 0, 0, 0), Ok(true));
        // A press on the dead channel: Disconnected (latch).
        assert_eq!(sink2.send_mouse_report(0x01, 0, 0, 0), Err(SinkError::Disconnected));
        // Motion-only report offline: dropped, no latch.
        assert_eq!(sink2.send_mouse_report(0x00, 3, 4, 0), Ok(true));
    }
}