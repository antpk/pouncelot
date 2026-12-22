//! Pure translator from window input messages to SPICE library calls
//! (story 10.5, task 4a). No GLib, no channel, no thread: task 4b drains
//! the slot's receiver, hands the batch here, and sends the returned calls
//! to the SPICE client on the GLib thread. Pointer, button and wheel
//! translations follow in a later task; this one covers keys.

use std::sync::Arc;

use remote_input::{coalesce, InputSlot, PointerMode, RemoteInput, MODIFIERS, PAUSE};

use crate::picture::Rect;

/// The two PC scancodes Pause expands into. The held record keeps one
/// `PAUSE` entry; every press and release is two calls.
const PAUSE_CODES: [u32; 2] = [0x21d, 0x45];

/// One call on the inputs channel. `mask` is the button state after the
/// call, SPICE order: left 1, middle 2, right 4.
// The pointer variants are constructed by the pointer task.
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

/// Turns drained [`RemoteInput`] batches into [`Call`]s for one connection
/// generation. When the slot's generation moves on (a newer
/// `begin_connection`), every method returns nothing and changes nothing.
pub(crate) struct Translator {
    slot: Arc<InputSlot>,
    gen: u64,
    /// Whether the initial pointer position was sent; task 4b reads it.
    #[allow(dead_code)]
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

    /// The start-of-connection releases: the eight modifiers, then every
    /// held key that is not one of them, then the record is cleared.
    pub(crate) fn start(&mut self, _mode: PointerMode, _shown: Rect) -> Vec<Call> {
        if self.slot.current_gen() != self.gen {
            return Vec::new();
        }
        let mut calls: Vec<Call> = MODIFIERS.iter().map(|c| Call::KeyRelease(*c)).collect();
        if let Some((held, _)) = self.slot.held_state(self.gen) {
            for code in held {
                if !MODIFIERS.contains(&code) {
                    push_release(&mut calls, code);
                }
            }
        }
        self.slot.clear_held(self.gen);
        calls
    }

    /// Translate one drained batch. Pointer, Motion, Buttons and Wheel
    /// are ignored until the pointer task.
    pub(crate) fn translate(
        &mut self,
        mut batch: Vec<RemoteInput>,
        _mode: PointerMode,
        _shown: Rect,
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
                RemoteInput::ReleaseKeys => {
                    if let Some((held, _)) = self.slot.held_state(self.gen) {
                        for code in held {
                            push_release(&mut calls, code);
                        }
                    }
                    self.slot.clear_held_keys(self.gen);
                }
                RemoteInput::ReleaseAll => {
                    for code in MODIFIERS {
                        calls.push(Call::KeyRelease(code));
                    }
                    if let Some((held, _)) = self.slot.held_state(self.gen) {
                        for code in held {
                            if !MODIFIERS.contains(&code) {
                                push_release(&mut calls, code);
                            }
                        }
                    }
                    self.slot.clear_held(self.gen);
                }
                // Pointer, Motion, Buttons and Wheel: the pointer task.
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

    fn key(code: u32, down: bool) -> RemoteInput {
        RemoteInput::Key { code, down }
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
        Translator::new(Arc::clone(slot), gen).translate(batch, PointerMode::Absolute, SHOWN)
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
                "pointer ignored",
                vec![],
                vec![RemoteInput::Pointer {
                    x: 3,
                    y: 4,
                    ref_w: 640,
                    ref_h: 480,
                }],
                vec![],
                vec![],
            ),
            (
                "motion ignored",
                vec![],
                vec![RemoteInput::Motion { dx: 1, dy: 2 }],
                vec![],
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

    #[test]
    fn start_releases_modifiers_and_held() {
        // R1 for keys: Ctrl and A held, a newer connection, then start.
        let (slot, _old) = slot_with_held(&[0x1d, 0x1e]);
        let gen = slot.begin_connection();
        let calls = Translator::new(Arc::clone(&slot), gen).start(PointerMode::Absolute, SHOWN);
        let want = [modifier_releases(), vec![Call::KeyRelease(0x1e)]].concat();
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