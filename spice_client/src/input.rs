//! Pure translator from window input messages to SPICE library calls
//! (story 10.5, task 4a). No GLib, no channel, no thread: task 4b drains
//! the slot's receiver, hands the batch here, and sends the returned calls
//! to the SPICE client on the GLib thread. Covers keys, the pointer (both
//! modes), buttons and the wheel. The session's own input state
//! ([`InputSide`], [`InputState`]) lives here too; it is the one part
//! that is not pure.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use remote_input::{
    coalesce, ConnectionGuard, InputSlot, PointerMode, RemoteInput, MODIFIERS, PAUSE,
};
use spice_client_glib::InputsChannel;

use crate::picture::Rect;

/// The two PC scancodes Pause expands into. The held record keeps one
/// `PAUSE` entry; every press and release is two calls.
const PAUSE_CODES: [u32; 2] = [0x21d, 0x45];

/// One call on the inputs channel. `mask` is the button state after the
/// call, SPICE order: left 1, middle 2, right 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Call {
    KeyPress(u32),
    KeyRelease(u32),
    Position {
        x: i32,
        y: i32,
        mask: u8,
    },
    Motion {
        dx: i32,
        dy: i32,
        mask: u8,
    },
    ButtonPress {
        button: i32,
        mask: u8,
    },
    ButtonRelease {
        button: i32,
        mask: u8,
    },
}

/// Push the press calls for one held code; `PAUSE` is two.
fn push_press(calls: &mut Vec<Call>, code: u32) {
    let codes = if code == PAUSE { &PAUSE_CODES[..] } else { std::slice::from_ref(&code) };
    for c in codes {
        calls.push(Call::KeyPress(*c));
    }
}

/// Push the release calls for one held code; `PAUSE` is two.
fn push_release(calls: &mut Vec<Call>, code: u32) {
    let codes = if code == PAUSE { &PAUSE_CODES[..] } else { std::slice::from_ref(&code) };
    for c in codes {
        calls.push(Call::KeyRelease(*c));
    }
}

/// The SPICE button number of one RFB mask bit: bit 1 is button 1,
/// bit 2 is button 2, bit 4 is button 3 (matrix M6).
fn button_of_bit(bit: u8) -> i32 {
    bit.trailing_zeros() as i32 + 1
}

/// Push the releases for every set bit of `mask`, lowest bit first; each
/// release carries the mask after its own change.
fn push_button_releases(calls: &mut Vec<Call>, mask: u8) {
    let mut rest = mask;
    for bit in [1_u8, 2, 4] {
        if rest & bit != 0 {
            rest &= !bit;
            calls.push(Call::ButtonRelease {
                button: button_of_bit(bit),
                mask: rest,
            });
        }
    }
}

/// Push the button calls that take `old` to `new` (matrix M6): releases
/// for the bits that went away, then presses for the new ones, lowest bit
/// first, each carrying the mask after its own change.
fn push_mask_change(calls: &mut Vec<Call>, old: u8, new: u8) {
    let mut rest = old;
    for bit in [1_u8, 2, 4] {
        if old & bit != 0 && new & bit == 0 {
            rest &= !bit;
            calls.push(Call::ButtonRelease {
                button: button_of_bit(bit),
                mask: rest,
            });
        }
    }
    let mut rest = old & new;
    for bit in [1_u8, 2, 4] {
        if new & bit != 0 && old & bit == 0 {
            rest |= bit;
            calls.push(Call::ButtonPress {
                button: button_of_bit(bit),
                mask: rest,
            });
        }
    }
}

/// A window-relative position and the window size it is relative to.
struct WindowPos {
    x: u16,
    y: u16,
    ref_w: u16,
    ref_h: u16,
}

/// `shown.lo + min(v * shown.size / ref, shown.size - 1)` in i64 (matrix
/// M1); `None` when the reference is 0 or the shown size degenerate.
fn scale_axis(value: i64, ref_size: u16, shown_lo: i32, shown_size: i32) -> Option<i64> {
    if ref_size == 0 || shown_size <= 0 {
        return None;
    }
    let scaled = value.saturating_mul(i64::from(shown_size)) / i64::from(ref_size);
    Some(i64::from(shown_lo) + scaled.min(i64::from(shown_size) - 1))
}

/// Turns drained [`RemoteInput`] batches into [`Call`]s for one connection
/// generation. When the slot's generation moves on (a newer
/// `begin_connection`), every method returns nothing and changes nothing.
pub(crate) struct Translator {
    slot: Arc<InputSlot>,
    gen: u64,
    /// Whether this connection's initial pointer position was sent (M9).
    placed: bool,
}

impl Translator {
    pub(crate) fn new(slot: Arc<InputSlot>, gen: u64) -> Self {
        Self {
            slot,
            gen,
            placed: false,
        }
    }

    /// The button mask that may be down, `0` when the record is unreadable.
    fn held_mask(&self) -> u8 {
        self.slot.held_state(self.gen).map_or(0, |(_, mask)| mask)
    }

    /// The releases `start` and `ReleaseAll` share (matrix R1): every held
    /// key, the modifiers that are not among them, then the held buttons,
    /// lowest bit first. Held keys go first: QEMU's keyboard queue is short
    /// and drops what does not fit while the guest is slow.
    fn push_start_releases(&self, calls: &mut Vec<Call>) {
        let (held, mask) = self.slot.held_state(self.gen).unwrap_or_default();
        for code in &held {
            push_release(calls, *code);
        }
        let rest = MODIFIERS.iter().filter(|code| !held.contains(code));
        calls.extend(rest.map(|code| Call::KeyRelease(*code)));
        push_button_releases(calls, mask & 7);
    }

    /// One absolute pointer move (M1): scaled into the shown area, recorded,
    /// and sent with the held mask. Ignored in Relative mode and on a
    /// degenerate size or reference.
    fn push_pointer(
        &mut self,
        calls: &mut Vec<Call>,
        pos: WindowPos,
        mode: PointerMode,
        shown: Rect,
    ) {
        if mode != PointerMode::Absolute {
            return;
        }
        let sx = match scale_axis(i64::from(pos.x), pos.ref_w, shown.x, shown.width) {
            Some(v) => v,
            None => return,
        };
        let sy = match scale_axis(i64::from(pos.y), pos.ref_h, shown.y, shown.height) {
            Some(v) => v,
            None => return,
        };
        // The record is a u16 pair; the shown area may sit at a negative
        // surface offset, so clamp into its range.
        self.slot.record_pointer(
            self.gen,
            sx.clamp(0, i64::from(u16::MAX)) as u16,
            sy.clamp(0, i64::from(u16::MAX)) as u16,
        );
        self.placed = true;
        calls.push(Call::Position {
            x: sx as i32,
            y: sy as i32,
            mask: self.held_mask(),
        });
    }

    /// The first position of a connection (M9): the library starts with a
    /// pending 0,0, so the first pointer or button call sends the last known
    /// position — clamped into the shown area — or its centre. Once per
    /// connection; Relative mode sends nothing and resets `placed` (M3).
    fn place(&mut self, calls: &mut Vec<Call>, mode: PointerMode, shown: Rect, mask: u8) {
        if mode != PointerMode::Absolute {
            self.placed = false;
            return;
        }
        if self.placed || shown.width <= 0 || shown.height <= 0 {
            return;
        }
        self.placed = true;
        let (x, y) = match self.slot.last_pointer(self.gen) {
            Some((lx, ly)) => {
                let cx = i64::from(lx)
                    .clamp(i64::from(shown.x), i64::from(shown.x) + i64::from(shown.width) - 1);
                let cy = i64::from(ly)
                    .clamp(i64::from(shown.y), i64::from(shown.y) + i64::from(shown.height) - 1);
                (cx as i32, cy as i32)
            }
            None => (
                (i64::from(shown.x) + i64::from(shown.width) / 2) as i32,
                (i64::from(shown.y) + i64::from(shown.height) / 2) as i32,
            ),
        };
        calls.push(Call::Position { x, y, mask });
    }

    /// Start of a connection: the first position (M9), the releases
    /// (the held keys, the other modifiers, the held buttons), then the
    /// record is cleared.
    pub(crate) fn start(&mut self, mode: PointerMode, shown: Rect) -> Vec<Call> {
        if self.slot.current_gen() != self.gen {
            return Vec::new();
        }
        let mut calls = Vec::new();
        // The position carries no buttons: the server releases them with it.
        self.place(&mut calls, mode, shown, 0);
        self.push_start_releases(&mut calls);
        if mode == PointerMode::Relative {
            // No position went out, and the last connection may have died
            // with a release it never delivered.
            calls.extend((1..=3).map(|button| Call::ButtonRelease { button, mask: 0 }));
        }
        self.slot.clear_held(self.gen);
        calls
    }

    /// Translate one drained batch.
    pub(crate) fn translate(
        &mut self,
        mut batch: Vec<RemoteInput>,
        mode: PointerMode,
        shown: Rect,
    ) -> Vec<Call> {
        if self.slot.current_gen() != self.gen {
            return Vec::new();
        }
        coalesce(&mut batch);
        let mut calls = Vec::new();
        for msg in batch {
            match msg {
                RemoteInput::Key { code, down: true } => {
                    self.slot.record_key_held(self.gen, code);
                    push_press(&mut calls, code);
                }
                RemoteInput::Key { code, down: false } => {
                    push_release(&mut calls, code);
                    self.slot.clear_key_held(self.gen, code);
                }
                RemoteInput::Pointer { x, y, ref_w, ref_h } => {
                    let pos = WindowPos { x, y, ref_w, ref_h };
                    self.push_pointer(&mut calls, pos, mode, shown);
                }
                // Relative only (matrix M2): the guest's own pointer
                // accumulates the delta; the mask keeps a drag held. In
                // Absolute mode the motion falls to the ignored arm.
                RemoteInput::Motion { dx, dy } if mode == PointerMode::Relative => {
                    calls.push(Call::Motion {
                        dx,
                        dy,
                        mask: self.held_mask(),
                    });
                }
                RemoteInput::ReleaseKeys => {
                    if let Some((held, _)) = self.slot.held_state(self.gen) {
                        for code in held {
                            push_release(&mut calls, code);
                        }
                    }
                    self.slot.clear_held_keys(self.gen);
                }
                RemoteInput::ReleaseAll => {
                    // A button release sends the library's position with it.
                    let mask = self.held_mask();
                    if mask != 0 {
                        self.place(&mut calls, mode, shown, mask);
                    }
                    self.push_start_releases(&mut calls);
                    self.slot.clear_held(self.gen);
                }
                // A click may carry its refused move's position (plan P8):
                // handle it exactly like a Pointer message first, so the
                // click lands at the new position (M8).
                RemoteInput::Buttons { rfb_mask, pointer } => {
                    if let Some(pos) = pointer {
                        let pos = WindowPos {
                            x: pos.x,
                            y: pos.y,
                            ref_w: pos.ref_w,
                            ref_h: pos.ref_h,
                        };
                        self.push_pointer(&mut calls, pos, mode, shown);
                    }
                    self.place(&mut calls, mode, shown, self.held_mask());
                    // Compare the held mask with the new one (M6): the
                    // record changes before the sends go out (plan P3).
                    let old = self.held_mask() & 7;
                    let new = rfb_mask & 7;
                    self.slot.record_mask(self.gen, new);
                    push_mask_change(&mut calls, old, new);
                }
                // RFB has no wheel message (M7): button 4 up, 5 down, at
                // most 10 notches a report, both carrying the held mask.
                RemoteInput::Wheel { notches } => {
                    if notches == 0 {
                        continue;
                    }
                    self.place(&mut calls, mode, shown, self.held_mask());
                    let button = if notches > 0 { 4 } else { 5 };
                    let mask = self.held_mask();
                    for _ in 0..notches.unsigned_abs().min(10) {
                        calls.push(Call::ButtonPress { button, mask });
                        calls.push(Call::ButtonRelease { button, mask });
                    }
                }
                // Motion in Absolute mode: ignored (M2).
                _ => {}
            }
        }
        calls
    }

    /// The stop-path releases: every held key, then the held buttons.
    /// The record is not cleared — a reconnect releases it again at
    /// `start`. Used by the closing sequence of task 4d.
    pub(crate) fn finish(&self) -> Vec<Call> {
        if self.slot.current_gen() != self.gen {
            return Vec::new();
        }
        let mut calls = Vec::new();
        if let Some((held, mask)) = self.slot.held_state(self.gen) {
            for code in held {
                push_release(&mut calls, code);
            }
            push_button_releases(&mut calls, mask & 7);
        }
        calls
    }
}

/// How far the input of one session got (story 10.5, task 4b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputState {
    /// The session started; the inputs channel has not opened.
    Waiting,
    /// The inputs channel opened; waiting for a mouse mode and a picture.
    Opened,
    /// The slot is online and carries messages.
    Online,
    /// The inputs are off for the rest of the session.
    Off,
}

/// The input of one session, on the `spice-glib` thread only: the inputs
/// channel is a GObject, so none of this is `Send` (story 10.5, task 4b).
pub(crate) struct InputSide {
    pub(crate) slot: Arc<InputSlot>,
    /// The connection number the slot was begun with.
    pub(crate) gen: u64,
    /// Taken and dropped once the inputs are off: the slot ends with it.
    pub(crate) guard: RefCell<Option<ConnectionGuard>>,
    pub(crate) translator: RefCell<Translator>,
    /// The inputs channel, kept from `channel-new` on.
    pub(crate) channel: RefCell<Option<InputsChannel>>,
    pub(crate) state: Cell<InputState>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOWN: Rect = Rect {
        x: 0,
        y: 0,
        width: 640,
        height: 480,
    };

    /// The shown area of M1: inside a larger surface (x 100), 800×600.
    const SHOWN_M1: Rect = Rect {
        x: 100,
        y: 0,
        width: 800,
        height: 600,
    };

    fn key(code: u32, down: bool) -> RemoteInput {
        RemoteInput::Key { code, down }
    }

    fn pointer(x: u16, y: u16, ref_w: u16, ref_h: u16) -> RemoteInput {
        RemoteInput::Pointer { x, y, ref_w, ref_h }
    }

    fn buttons(rfb_mask: u8) -> RemoteInput {
        RemoteInput::Buttons {
            rfb_mask,
            pointer: None,
        }
    }

    /// A slot at a fresh generation with `held` keys recorded as held.
    fn slot_with_held(held: &[u32]) -> (Arc<InputSlot>, u64) {
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        for code in held {
            slot.record_key_held(gen, *code);
        }
        (slot, gen)
    }

    fn translate(slot: &Arc<InputSlot>, gen: u64, batch: Vec<RemoteInput>) -> Vec<Call> {
        translate_in(slot, gen, batch, PointerMode::Absolute, SHOWN)
    }

    /// One `translate` in a given mode and shown area.
    fn translate_in(
        slot: &Arc<InputSlot>,
        gen: u64,
        batch: Vec<RemoteInput>,
        mode: PointerMode,
        shown: Rect,
    ) -> Vec<Call> {
        Translator::new(Arc::clone(slot), gen).translate(batch, mode, shown)
    }

    fn held_after(slot: &Arc<InputSlot>, gen: u64) -> Vec<u32> {
        slot.held_state(gen).expect("gen current").0
    }

    fn modifier_releases() -> Vec<Call> {
        MODIFIERS.iter().map(|c| Call::KeyRelease(*c)).collect()
    }

    /// Ctrl and A were held: they go first, then the other modifiers.
    fn ctrl_a_then_modifiers() -> Vec<Call> {
        let mut calls = vec![Call::KeyRelease(0x1d), Call::KeyRelease(0x1e)];
        calls.extend(modifier_releases().into_iter().filter(|c| *c != Call::KeyRelease(0x1d)));
        calls
    }

    /// One table row: label, held before, batch, expected calls, held after.
    type Case<'a> = (&'a str, Vec<u32>, Vec<RemoteInput>, Vec<Call>, Vec<u32>);

    #[test]
    fn translate_keys() {
        let cases: &[Case] = &[
            (
                "K1 press",
                vec![],
                vec![key(0x1e, true)],
                vec![Call::KeyPress(0x1e)],
                vec![0x1e],
            ),
            (
                "K1 release",
                vec![0x1e],
                vec![key(0x1e, false)],
                vec![Call::KeyRelease(0x1e)],
                vec![],
            ),
            (
                "K4 pause press",
                vec![],
                vec![key(PAUSE, true)],
                vec![Call::KeyPress(0x21d), Call::KeyPress(0x45)],
                vec![PAUSE],
            ),
            (
                "K4 pause release",
                vec![PAUSE],
                vec![key(PAUSE, false)],
                vec![Call::KeyRelease(0x21d), Call::KeyRelease(0x45)],
                vec![],
            ),
            (
                "ReleaseKeys",
                vec![0x1d, 0x1e],
                vec![RemoteInput::ReleaseKeys],
                vec![Call::KeyRelease(0x1d), Call::KeyRelease(0x1e)],
                vec![],
            ),
            (
                "ReleaseAll",
                vec![0x1d, 0x1e],
                vec![RemoteInput::ReleaseAll],
                ctrl_a_then_modifiers(),
                vec![],
            ),
        ];
        for (label, held, batch, want_calls, want_held) in cases {
            let (slot, gen) = slot_with_held(held);
            let calls = translate(&slot, gen, batch.clone());
            assert_eq!(&calls, want_calls, "{label}");
            assert_eq!(held_after(&slot, gen), *want_held, "{label}");
        }
    }

    /// M1: absolute positions scale into the shown area plus its offset,
    /// the window's corners clamp to its edges, and motion is ignored.
    /// M1: absolute positions scale into the shown area plus its offset;
    /// the corner and anything past the window clamp to the last shown
    /// pixel.
    #[test]
    fn m1_absolute_positions() {
        let cases: &[(&str, u16, u16, u16, u16, i32, i32)] = &[
            ("middle", 400, 300, 800, 600, 500, 300),
            ("corner", 800, 600, 800, 600, 899, 599),
            ("outside", 5000, 5000, 800, 600, 899, 599),
        ];
        for (label, x, y, ref_w, ref_h, want_x, want_y) in cases {
            let (slot, gen) = slot_with_held(&[]);
            let calls =
                translate_in(&slot, gen, vec![pointer(*x, *y, *ref_w, *ref_h)], PointerMode::Absolute, SHOWN_M1);
            assert_eq!(calls, vec![Call::Position { x: *want_x, y: *want_y, mask: 0 }], "{label}");
            assert_eq!(slot.last_pointer(gen), Some((*want_x as u16, *want_y as u16)), "{label} recorded");
        }
        // A zero reference size is "ignore" (matrix M1); motion is ignored
        // in Absolute mode.
        let (slot, gen) = slot_with_held(&[]);
        assert!(translate_in(&slot, gen, vec![pointer(1, 1, 0, 600)], PointerMode::Absolute, SHOWN_M1).is_empty(), "zero ref");
        assert!(translate_in(&slot, gen, vec![RemoteInput::Motion { dx: 1, dy: 2 }], PointerMode::Absolute, SHOWN_M1).is_empty(), "motion");
    }

    /// M2: relative motion goes through with the held mask; absolute
    /// positions are ignored.
    #[test]
    fn m2_relative_motion() {
        let (slot, gen) = slot_with_held(&[]);
        slot.record_mask(gen, 1);
        let calls = translate_in(
            &slot,
            gen,
            vec![pointer(400, 300, 800, 600), RemoteInput::Motion { dx: 3, dy: -4 }],
            PointerMode::Relative,
            SHOWN_M1,
        );
        assert_eq!(calls, vec![Call::Motion { dx: 3, dy: -4, mask: 1 }], "position ignored, motion carries the mask");
        assert_eq!(slot.last_pointer(gen), None, "no position recorded");
    }

    /// M3: the server changes pointer mode mid-connection — a held button
    /// stays held in every mask the switch produces.
    #[test]
    fn m3_mode_change_keeps_a_held_button() {
        let (slot, gen) = slot_with_held(&[]);
        slot.record_mask(gen, 1);
        let mut t = Translator::new(Arc::clone(&slot), gen);
        // Relative: motion carries the mask; positions are ignored.
        let calls = t.translate(
            vec![RemoteInput::Motion { dx: 2, dy: 0 }, pointer(400, 300, 800, 600)],
            PointerMode::Relative,
            SHOWN_M1,
        );
        assert_eq!(calls, vec![Call::Motion { dx: 2, dy: 0, mask: 1 }]);
        // Absolute after the switch: the position carries the same mask.
        let calls = t.translate(vec![pointer(400, 300, 800, 600)], PointerMode::Absolute, SHOWN_M1);
        assert_eq!(calls, vec![Call::Position { x: 500, y: 300, mask: 1 }]);

        // A wheel turn is the first message after the switch: the position
        // placed before it must not lift the button.
        t.placed = false;
        let calls =
            t.translate(vec![RemoteInput::Wheel { notches: 1 }], PointerMode::Absolute, SHOWN_M1);
        assert!(matches!(calls[0], Call::Position { mask: 1, .. }), "{calls:?}");
        // So must one placed before everything is released, or the library
        // would send the pointer to 0,0 with the button.
        t.placed = false;
        let calls = t.translate(vec![RemoteInput::ReleaseAll], PointerMode::Absolute, SHOWN_M1);
        assert!(matches!(calls[0], Call::Position { mask: 1, .. }), "{calls:?}");
    }

    /// R1 in server mode: no position goes out at the start, so all three
    /// buttons are released, recorded or not.
    #[test]
    fn r1_relative_start_releases_every_button() {
        let (slot, gen) = slot_with_held(&[]);
        let calls = Translator::new(Arc::clone(&slot), gen).start(PointerMode::Relative, SHOWN);
        let buttons = (1..=3).map(|button| Call::ButtonRelease { button, mask: 0 }).collect();
        assert_eq!(calls, [modifier_releases(), buttons].concat());
    }

    /// M6: left, right and middle are SPICE buttons 1, 3 and 2; a second
    /// message presses only the new bit, carrying the mask after its
    /// change, and the record ends at the last mask.
    #[test]
    #[allow(clippy::type_complexity)]
    fn m6_button_mapping() {
        let cases: &[(&str, Vec<RemoteInput>, Vec<Call>, u8)] = &[
            ("left", vec![buttons(1)], vec![Call::ButtonPress { button: 1, mask: 1 }], 1),
            ("right", vec![buttons(4)], vec![Call::ButtonPress { button: 3, mask: 4 }], 4),
            ("middle", vec![buttons(2)], vec![Call::ButtonPress { button: 2, mask: 2 }], 2),
            (
                "left then left+right",
                vec![buttons(1), buttons(5)],
                vec![
                    Call::ButtonPress { button: 1, mask: 1 },
                    Call::ButtonPress { button: 3, mask: 5 },
                ],
                5,
            ),
        ];
        for (label, batch, want, want_mask) in cases {
            let (slot, gen) = slot_with_held(&[]);
            let mut t = Translator::new(Arc::clone(&slot), gen);
            t.start(PointerMode::Absolute, SHOWN);
            let calls = t.translate(batch.clone(), PointerMode::Absolute, SHOWN);
            assert_eq!(&calls, want, "{label}");
            assert_eq!(slot.held_state(gen).expect("gen current").1, *want_mask, "{label}");
        }
    }

    /// M7: the wheel is button 4 (up) or 5 (down), pressed and released
    /// per notch with the held mask; at most 10 notches a report; zero
    /// sends nothing — not even the first position.
    #[test]
    fn m7_wheel() {
        let place = || vec![Call::Position { x: 320, y: 240, mask: 0 }];
        let notch = |button: i32| {
            vec![
                Call::ButtonPress { button, mask: 0 },
                Call::ButtonRelease { button, mask: 0 },
            ]
        };
        let ten: Vec<Call> = (0..10).flat_map(|_| notch(4)).collect();
        let cases: &[(&str, i8, Vec<Call>)] = &[
            ("zero", 0, vec![]),
            ("two up", 2, [place(), notch(4), notch(4)].concat()),
            ("one down", -1, [place(), notch(5)].concat()),
            ("30 clamps to 10", 30, [place(), ten].concat()),
        ];
        for (label, notches, want) in cases {
            let (slot, gen) = slot_with_held(&[]);
            let calls = translate_in(
                &slot,
                gen,
                vec![RemoteInput::Wheel { notches: *notches }],
                PointerMode::Absolute,
                SHOWN,
            );
            assert_eq!(&calls, want, "{label}");
        }
    }

    /// M8: a click that carries its refused move's position sends the
    /// position first, so the click lands at the new position.
    #[test]
    fn m8_buttons_carry_their_position() {
        let (slot, gen) = slot_with_held(&[]);
        let msg = RemoteInput::Buttons {
            rfb_mask: 1,
            pointer: Some(remote_input::PointerPos {
                x: 400,
                y: 300,
                ref_w: 800,
                ref_h: 600,
            }),
        };
        let calls = translate_in(&slot, gen, vec![msg], PointerMode::Absolute, SHOWN_M1);
        assert_eq!(
            calls,
            vec![
                Call::Position { x: 500, y: 300, mask: 0 },
                Call::ButtonPress { button: 1, mask: 1 },
            ]
        );
    }

    /// M9: the first pointer or button call of a connection sends a
    /// position first — the last known one, clamped into the shown area, or
    /// the centre when none was recorded — and never again.
    #[test]
    #[allow(clippy::type_complexity)]
    fn m9_first_call_places_the_pointer() {
        let cases: &[(&str, Option<(u16, u16)>, i32, i32)] = &[
            ("recorded", Some((1000, 1000)), 639, 479),
            ("centre", None, 320, 240),
        ];
        for (label, recorded, want_x, want_y) in cases {
            let (slot, gen) = slot_with_held(&[]);
            if let Some((x, y)) = recorded {
                slot.record_pointer(gen, *x, *y);
            }
            let calls = Translator::new(Arc::clone(&slot), gen).start(PointerMode::Absolute, SHOWN);
            assert_eq!(calls.first(), Some(&Call::Position { x: *want_x, y: *want_y, mask: 0 }), "{label}");
        }
        // place: a degenerate area sends nothing and keeps the attempt
        // open; once placed it is not repeated; Relative resets `placed`
        // (M3).
        let (slot, gen) = slot_with_held(&[]);
        let mut t = Translator::new(Arc::clone(&slot), gen);
        let mut calls = Vec::new();
        t.place(&mut calls, PointerMode::Absolute, Rect { width: 0, height: 0, ..SHOWN }, 0);
        assert!(calls.is_empty(), "a degenerate area sends nothing");
        assert!(!t.placed, "the attempt stays open");
        t.place(&mut calls, PointerMode::Absolute, SHOWN, 0);
        t.place(&mut calls, PointerMode::Absolute, SHOWN, 0);
        assert_eq!(calls.len(), 1, "placed once, not repeated");
        t.place(&mut calls, PointerMode::Relative, SHOWN, 0);
        assert!(!t.placed, "Relative resets placed");
    }

    /// M9 through Buttons: a first Buttons message without start having
    /// placed sends the position first — the last known one, clamped into
    /// the shown area, or the centre — and not a second time.
    #[test]
    #[allow(clippy::type_complexity)]
    fn m9_buttons_place_first() {
        let cases: &[(Option<(u16, u16)>, i32, i32)] = &[
            (Some((1000, 1000)), 639, 479),
            (None, 320, 240),
        ];
        for (recorded, want_x, want_y) in cases {
            let (slot, gen) = slot_with_held(&[]);
            if let Some((x, y)) = recorded {
                slot.record_pointer(gen, *x, *y);
            }
            // Two identical button messages: the second must add nothing.
            let calls =
                translate_in(&slot, gen, vec![buttons(1), buttons(1)], PointerMode::Absolute, SHOWN);
            assert_eq!(
                calls,
                vec![
                    Call::Position { x: *want_x, y: *want_y, mask: 0 },
                    Call::ButtonPress { button: 1, mask: 1 },
                ],
                "placed once, not repeated"
            );
        }
    }

    /// R1 for buttons: left held, a newer connection, then start — the
    /// first position carries mask 0, the releases include the held
    /// button's release, and the record is cleared.
    #[test]
    fn r1_buttons_reconnect_releases() {
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        slot.record_mask(gen, 1);

        let gen2 = slot.begin_connection();
        let calls = Translator::new(Arc::clone(&slot), gen2).start(PointerMode::Absolute, SHOWN);
        assert_eq!(
            calls,
            [
                vec![Call::Position { x: 320, y: 240, mask: 0 }],
                modifier_releases(),
                vec![Call::ButtonRelease { button: 1, mask: 0 }],
            ]
            .concat()
        );
        assert_eq!(slot.held_state(gen2).expect("gen current").1, 0, "record cleared");
    }

    /// A Position during a drag carries the held mask, so the move does not
    /// lift the button.
    #[test]
    fn drag_position_carries_the_held_mask() {
        let (slot, gen) = slot_with_held(&[]);
        slot.record_mask(gen, 1);
        let calls = translate_in(&slot, gen, vec![pointer(400, 300, 800, 600)], PointerMode::Absolute, SHOWN_M1);
        assert_eq!(calls, vec![Call::Position { x: 500, y: 300, mask: 1 }]);
    }

    #[test]
    fn start_releases_modifiers_and_held() {
        // R1 for keys: Ctrl and A held, a newer connection, then start —
        // after the M9 position.
        let (slot, _old) = slot_with_held(&[0x1d, 0x1e]);
        let gen = slot.begin_connection();
        let calls = Translator::new(Arc::clone(&slot), gen).start(PointerMode::Absolute, SHOWN);
        let want = [
            vec![Call::Position {
                x: 320,
                y: 240,
                mask: 0,
            }],
            ctrl_a_then_modifiers(),
        ]
        .concat();
        assert_eq!(calls, want, "Ctrl only once, A released");
        assert!(held_after(&slot, gen).is_empty(), "record cleared");
    }

    #[test]
    fn finish_releases_and_keeps_record() {
        let (slot, gen) = slot_with_held(&[0x1e, PAUSE]);
        slot.record_mask(gen, 2);
        let calls = Translator::new(Arc::clone(&slot), gen).finish();
        assert_eq!(
            calls,
            vec![
                Call::KeyRelease(0x1e),
                Call::KeyRelease(0x21d),
                Call::KeyRelease(0x45),
                Call::ButtonRelease { button: 2, mask: 0 },
            ]
        );
        assert_eq!(held_after(&slot, gen), vec![0x1e, PAUSE], "record kept");
    }

    #[test]
    fn stale_generation_does_nothing() {
        let (slot, old) = slot_with_held(&[0x1e]);
        let gen = slot.begin_connection();
        // The held record survives the new connection; a stale translator
        // must not touch it.
        let mut t = Translator::new(Arc::clone(&slot), old);
        assert!(t.start(PointerMode::Absolute, SHOWN).is_empty());
        assert!(t
            .translate(vec![key(0x1e, true), RemoteInput::ReleaseAll], PointerMode::Absolute, SHOWN)
            .is_empty());
        assert!(t.finish().is_empty());
        assert_eq!(held_after(&slot, gen), vec![0x1e], "record unchanged");
    }

    /// While the guest changes its resolution there is no shown area: keys
    /// and buttons still go through, only positions are ignored.
    #[test]
    fn without_a_shown_area_releases_still_go_out() {
        let none = Rect { x: 0, y: 0, width: 0, height: 0 };
        let (slot, gen) = slot_with_held(&[0x1e]);
        slot.record_mask(gen, 1);
        let batch = vec![
            RemoteInput::Pointer { x: 1, y: 1, ref_w: 10, ref_h: 10 },
            key(0x1e, false),
            RemoteInput::Buttons { rfb_mask: 0, pointer: None },
        ];
        let calls =
            Translator::new(Arc::clone(&slot), gen).translate(batch, PointerMode::Absolute, none);
        assert_eq!(
            calls,
            [Call::KeyRelease(0x1e), Call::ButtonRelease { button: 1, mask: 0 }]
        );
    }
}
