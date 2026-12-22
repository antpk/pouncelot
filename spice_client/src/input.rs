//! Pure translator from window input messages to SPICE library calls
//! (story 10.5, task 4a). No GLib, no channel, no thread: task 4b drains
//! the slot's receiver, hands the batch here, and sends the returned calls
//! to the SPICE client on the GLib thread. Buttons and wheel follow in the
//! next step of this task; this step covers keys and the pointer.

use std::sync::Arc;

use remote_input::{coalesce, InputSlot, PointerMode, RemoteInput, MODIFIERS, PAUSE};

use crate::picture::Rect;

/// The two PC scancodes Pause expands into. The held record keeps one
/// `PAUSE` entry; every press and release is two calls.
const PAUSE_CODES: [u32; 2] = [0x21d, 0x45];

/// One call on the inputs channel. `mask` is the button state after the
/// call, SPICE order: left 1, middle 2, right 4.
// The button variants are constructed by the buttons step.
#[allow(dead_code)]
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

    /// The key releases `start` and `ReleaseAll` share: the eight modifiers,
    /// then every held key that is not one of them.
    fn push_key_releases(&self, calls: &mut Vec<Call>) {
        calls.extend(MODIFIERS.iter().map(|c| Call::KeyRelease(*c)));
        if let Some((held, _)) = self.slot.held_state(self.gen) {
            for code in held {
                if !MODIFIERS.contains(&code) {
                    push_release(calls, code);
                }
            }
        }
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
    fn place(&mut self, calls: &mut Vec<Call>, mode: PointerMode, shown: Rect) {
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
        calls.push(Call::Position { x, y, mask: 0 });
    }

    /// Start of a connection: the first position (M9), the releases (the
    /// eight modifiers, then every held key that is not one of them), then
    /// the record is cleared.
    pub(crate) fn start(&mut self, mode: PointerMode, shown: Rect) -> Vec<Call> {
        if self.slot.current_gen() != self.gen {
            return Vec::new();
        }
        let mut calls = Vec::new();
        self.place(&mut calls, mode, shown);
        self.push_key_releases(&mut calls);
        self.slot.clear_held(self.gen);
        calls
    }

    /// Translate one drained batch. Buttons and Wheel are ignored until
    /// the buttons step.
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
                    self.push_key_releases(&mut calls);
                    self.slot.clear_held(self.gen);
                }
                // Buttons, Wheel, and motion in Absolute mode: ignored
                // until the buttons step.
                _ => {}
            }
        }
        calls
    }

    /// The stop-path releases: every held key. The record is not cleared —
    /// a reconnect releases it again at `start`.
    pub(crate) fn finish(&self) -> Vec<Call> {
        if self.slot.current_gen() != self.gen {
            return Vec::new();
        }
        let mut calls = Vec::new();
        if let Some((held, _)) = self.slot.held_state(self.gen) {
            for code in held {
                push_release(&mut calls, code);
            }
        }
        calls
    }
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
                [modifier_releases(), vec![Call::KeyRelease(0x1e)]].concat(),
                vec![],
            ),
            (
                "buttons ignored",
                vec![],
                vec![RemoteInput::Buttons {
                    rfb_mask: 1,
                    pointer: None,
                }],
                vec![],
                vec![],
            ),
            (
                "wheel ignored",
                vec![],
                vec![RemoteInput::Wheel { notches: 2 }],
                vec![],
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
        t.place(&mut calls, PointerMode::Absolute, Rect { width: 0, height: 0, ..SHOWN });
        assert!(calls.is_empty(), "a degenerate area sends nothing");
        assert!(!t.placed, "the attempt stays open");
        t.place(&mut calls, PointerMode::Absolute, SHOWN);
        t.place(&mut calls, PointerMode::Absolute, SHOWN);
        assert_eq!(calls.len(), 1, "placed once, not repeated");
        t.place(&mut calls, PointerMode::Relative, SHOWN);
        assert!(!t.placed, "Relative resets placed");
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
            modifier_releases(),
            vec![Call::KeyRelease(0x1e)],
        ]
        .concat();
        assert_eq!(calls, want, "Ctrl only once, A released");
        assert!(held_after(&slot, gen).is_empty(), "record cleared");
    }

    #[test]
    fn finish_releases_and_keeps_record() {
        let (slot, gen) = slot_with_held(&[0x1e, PAUSE]);
        let calls = Translator::new(Arc::clone(&slot), gen).finish();
        assert_eq!(
            calls,
            vec![
                Call::KeyRelease(0x1e),
                Call::KeyRelease(0x21d),
                Call::KeyRelease(0x45),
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
}