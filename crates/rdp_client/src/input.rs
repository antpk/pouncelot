//! From the window's input messages to RDP input events. No socket here:
//! the driver sends what [`Translator`] returns.
//!
//! The slot remembers what may be held on the machine. A press is recorded
//! before it is sent and forgotten only after its release went out, so the
//! next connection can release whatever this one left behind.

use std::sync::Arc;

use ironrdp_pdu::input::fast_path::{FastPathInputEvent, KeyboardFlags};
use ironrdp_pdu::input::mouse::PointerFlags;
use ironrdp_pdu::input::MousePdu;
use remote_input::{coalesce, InputSlot, RemoteInput, MODIFIERS, PAUSE};

/// One wheel notch in Windows' units.
const NOTCH: i16 = 120;
/// RFB mask bits: left, middle, right.
const BUTTONS: [(u8, PointerFlags); 3] = [
    (1, PointerFlags::LEFT_BUTTON),
    (2, PointerFlags::MIDDLE_BUTTON_OR_WHEEL),
    (4, PointerFlags::RIGHT_BUTTON),
];

/// Events to send, and what is no longer held once they are out.
#[derive(Debug, Default)]
pub(crate) struct Batch {
    pub(crate) events: Vec<FastPathInputEvent>,
    released: Vec<u32>,
    mask: Option<u8>,
}

/// Turns [`RemoteInput`] into RDP events for one connection. Once a newer
/// connection owns the slot, it returns nothing.
pub(crate) struct Translator {
    slot: Arc<InputSlot>,
    gen: u64,
    /// The desktop the server gave us.
    size: (u16, u16),
}

fn push_key(events: &mut Vec<FastPathInputEvent>, code: u32, down: bool) {
    let press = if down { KeyboardFlags::empty() } else { KeyboardFlags::RELEASE };
    if code == PAUSE {
        // Pause is E1 1D 45 on the wire: Ctrl with the "extended 1" flag,
        // then Num Lock.
        events.push(FastPathInputEvent::KeyboardEvent(press | KeyboardFlags::EXTENDED1, 0x1d));
        events.push(FastPathInputEvent::KeyboardEvent(press, 0x45));
        return;
    }
    let extended = if code & 0x100 != 0 { KeyboardFlags::EXTENDED } else { KeyboardFlags::empty() };
    events.push(FastPathInputEvent::KeyboardEvent(press | extended, (code & 0xff) as u8));
}

fn mouse(flags: PointerFlags, wheel: i16, (x, y): (u16, u16)) -> FastPathInputEvent {
    FastPathInputEvent::MouseEvent(MousePdu {
        flags,
        number_of_wheel_rotation_units: wheel,
        x_position: x,
        y_position: y,
    })
}

/// `value` of `reference` on a screen `size` wide, kept inside it.
fn scale(value: u16, reference: u16, size: u16) -> Option<u16> {
    let scaled = (u32::from(value) * u32::from(size)).checked_div(u32::from(reference))?;
    // Fits: it is below `size`, a u16.
    Some(scaled.min(u32::from(size.saturating_sub(1))) as u16)
}

impl Translator {
    pub(crate) fn new(slot: Arc<InputSlot>, gen: u64, size: (u16, u16)) -> Self {
        Self { slot, gen, size }
    }

    /// The desktop changed its size.
    pub(crate) fn resize(&mut self, size: (u16, u16)) {
        self.size = size;
    }

    /// `count` messages left the window's queue.
    pub(crate) fn received(&self, count: usize) {
        self.slot.note_received(self.gen, count);
    }

    /// Where the pointer is: the last known position, else the centre (a
    /// corner can trigger something).
    pub(crate) fn position(&self) -> (u16, u16) {
        let (width, height) = self.size;
        match self.slot.last_pointer(self.gen) {
            Some((x, y)) => (
                x.min(width.saturating_sub(1)),
                y.min(height.saturating_sub(1)),
            ),
            None => (width / 2, height / 2),
        }
    }

    fn move_to(&self, batch: &mut Batch, x: u16, y: u16, ref_w: u16, ref_h: u16) {
        let (Some(x), Some(y)) = (scale(x, ref_w, self.size.0), scale(y, ref_h, self.size.1)) else {
            return;
        };
        self.slot.record_pointer(self.gen, x, y);
        batch.events.push(mouse(PointerFlags::MOVE, 0, (x, y)));
    }

    /// Buttons from `old` to `new`, releases first.
    fn change_buttons(&self, batch: &mut Batch, old: u8, new: u8) {
        let at = self.position();
        for (bit, flag) in BUTTONS {
            if old & !new & bit != 0 {
                batch.events.push(mouse(flag, 0, at));
            }
        }
        for (bit, flag) in BUTTONS {
            if new & !old & bit != 0 {
                batch.events.push(mouse(flag | PointerFlags::DOWN, 0, at));
            }
        }
        batch.mask = Some(new);
    }

    fn release_keys(&self, batch: &mut Batch, held: &[u32]) {
        for &code in held {
            push_key(&mut batch.events, code, false);
            batch.released.push(code);
        }
    }

    /// Release everything that may be down. The modifiers always, because a
    /// stuck one spoils every later key.
    pub(crate) fn release_all(&self) -> Batch {
        let mut batch = Batch::default();
        self.push_release_all(&mut batch, None);
        batch
    }

    fn push_release_all(&self, batch: &mut Batch, mask: Option<u8>) {
        let Some((held, held_mask)) = self.slot.held_state(self.gen) else {
            return;
        };
        self.release_keys(batch, &held);
        for code in MODIFIERS.iter().filter(|code| !held.contains(code)) {
            push_key(&mut batch.events, *code, false);
        }
        self.change_buttons(batch, mask.unwrap_or(held_mask), 0);
    }

    /// Translate everything the window has queued.
    pub(crate) fn translate(&self, mut messages: Vec<RemoteInput>) -> Batch {
        let mut batch = Batch::default();
        let Some((_, held_mask)) = self.slot.held_state(self.gen) else {
            return batch;
        };
        // The slot holds every button that may be down, this the ones that
        // are down once the events so far have arrived.
        let mut mask = held_mask;
        coalesce(&mut messages);
        for message in messages {
            match message {
                RemoteInput::Key { code, down: true } => {
                    self.slot.record_key_held(self.gen, code);
                    batch.released.retain(|released| *released != code);
                    push_key(&mut batch.events, code, true);
                }
                RemoteInput::Key { code, down: false } => {
                    self.release_keys(&mut batch, &[code]);
                }
                RemoteInput::Pointer { x, y, ref_w, ref_h } => {
                    self.move_to(&mut batch, x, y, ref_w, ref_h);
                }
                // This source always takes positions.
                RemoteInput::Motion { .. } => {}
                RemoteInput::Buttons { rfb_mask, pointer } => {
                    if let Some(pos) = pointer {
                        self.move_to(&mut batch, pos.x, pos.y, pos.ref_w, pos.ref_h);
                    }
                    let new = rfb_mask & 7;
                    let (_, may_be_down) = self.slot.held_state(self.gen).unwrap_or_default();
                    self.slot.record_mask(self.gen, may_be_down | new);
                    self.change_buttons(&mut batch, mask, new);
                    mask = new;
                }
                RemoteInput::Wheel { notches } => {
                    let units = if notches > 0 { NOTCH } else { -NOTCH };
                    let at = self.position();
                    for _ in 0..notches.unsigned_abs().min(10) {
                        batch.events.push(mouse(PointerFlags::VERTICAL_WHEEL, units, at));
                    }
                }
                RemoteInput::ReleaseKeys => {
                    let (held, _) = self.slot.held_state(self.gen).unwrap_or_default();
                    self.release_keys(&mut batch, &held);
                }
                RemoteInput::ReleaseAll => {
                    self.push_release_all(&mut batch, Some(mask));
                    mask = 0;
                }
            }
        }
        batch
    }

    /// The batch went out: forget what it released.
    pub(crate) fn sent(&self, batch: &Batch) {
        for &code in &batch.released {
            self.slot.clear_key_held(self.gen, code);
        }
        if let Some(mask) = batch.mask {
            self.slot.record_mask(self.gen, mask);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use remote_input::PointerPos;

    fn translator() -> (Arc<InputSlot>, Translator) {
        let slot = Arc::new(InputSlot::new());
        let gen = slot.begin_connection();
        (Arc::clone(&slot), Translator::new(slot, gen, (1920, 1080)))
    }

    fn key(code: u32, down: bool) -> RemoteInput {
        RemoteInput::Key { code, down }
    }

    fn keyboard(flags: KeyboardFlags, code: u8) -> FastPathInputEvent {
        FastPathInputEvent::KeyboardEvent(flags, code)
    }

    #[test]
    fn extended_keys_and_pause_have_their_own_flags() {
        let (_, translator) = translator();
        let batch = translator.translate(vec![key(0x1e, true), key(0x14b, false), key(PAUSE, true)]);
        assert_eq!(
            batch.events,
            [
                keyboard(KeyboardFlags::empty(), 0x1e),
                keyboard(KeyboardFlags::RELEASE | KeyboardFlags::EXTENDED, 0x4b),
                keyboard(KeyboardFlags::EXTENDED1, 0x1d),
                keyboard(KeyboardFlags::empty(), 0x45),
            ]
        );
    }

    #[test]
    fn a_key_stays_recorded_until_its_release_is_out() {
        let (slot, translator) = translator();
        let gen = slot.current_gen();
        let batch = translator.translate(vec![key(0x1e, true), key(0x1e, false)]);
        assert_eq!(slot.held_state(gen), Some((vec![0x1e], 0)));
        translator.sent(&batch);
        assert_eq!(slot.held_state(gen), Some((vec![], 0)));
        // Pressed again in the same batch: still held afterwards.
        let batch = translator.translate(vec![key(2, true), key(2, false), key(2, true)]);
        translator.sent(&batch);
        assert_eq!(slot.held_state(gen), Some((vec![2], 0)));
    }

    #[test]
    fn positions_are_scaled_and_stay_on_the_desktop() {
        let (slot, translator) = translator();
        let at = |x, y, ref_w, ref_h| {
            translator.translate(vec![RemoteInput::Pointer { x, y, ref_w, ref_h }]).events
        };
        assert_eq!(at(480, 270, 960, 540), [mouse(PointerFlags::MOVE, 0, (960, 540))]);
        assert_eq!(at(960, 540, 960, 540), [mouse(PointerFlags::MOVE, 0, (1919, 1079))]);
        assert_eq!(slot.last_pointer(slot.current_gen()), Some((1919, 1079)));
        assert!(at(1, 1, 0, 540).is_empty());
    }

    #[test]
    fn buttons_go_out_at_the_position_they_came_with() {
        let (slot, translator) = translator();
        let pointer = Some(PointerPos { x: 10, y: 20, ref_w: 1920, ref_h: 1080 });
        let batch = translator.translate(vec![
            RemoteInput::Buttons { rfb_mask: 5, pointer },
            RemoteInput::Buttons { rfb_mask: 2, pointer: None },
        ]);
        let at = (10, 20);
        assert_eq!(
            batch.events,
            [
                mouse(PointerFlags::MOVE, 0, at),
                mouse(PointerFlags::LEFT_BUTTON | PointerFlags::DOWN, 0, at),
                mouse(PointerFlags::RIGHT_BUTTON | PointerFlags::DOWN, 0, at),
                mouse(PointerFlags::LEFT_BUTTON, 0, at),
                mouse(PointerFlags::RIGHT_BUTTON, 0, at),
                mouse(PointerFlags::MIDDLE_BUTTON_OR_WHEEL | PointerFlags::DOWN, 0, at),
            ]
        );
        let gen = slot.current_gen();
        // Until it is out, any of the three may be down.
        assert_eq!(slot.held_state(gen), Some((vec![], 7)));
        translator.sent(&batch);
        assert_eq!(slot.held_state(gen), Some((vec![], 2)));
    }

    #[test]
    fn the_wheel_turns_whole_notches_where_the_pointer_is() {
        let (_, translator) = translator();
        let wheel = |notches| translator.translate(vec![RemoteInput::Wheel { notches }]).events;
        let centre = (960, 540);
        assert_eq!(wheel(2), vec![mouse(PointerFlags::VERTICAL_WHEEL, 120, centre); 2]);
        assert_eq!(wheel(-1), [mouse(PointerFlags::VERTICAL_WHEEL, -120, centre)]);
        assert_eq!(wheel(i8::MIN).len(), 10);
        assert!(wheel(0).is_empty());
    }

    #[test]
    fn everything_the_last_connection_held_is_released() {
        let (slot, translator) = translator();
        translator.translate(vec![
            key(0x1d, true),
            key(0x1e, true),
            RemoteInput::Buttons { rfb_mask: 1, pointer: None },
        ]);
        let gen = slot.begin_connection();
        let next = Translator::new(Arc::clone(&slot), gen, (1920, 1080));
        let batch = next.release_all();
        // Ctrl, A, the seven other modifiers and the left button.
        assert_eq!(batch.events.len(), 10);
        assert!(batch.events.contains(&keyboard(KeyboardFlags::RELEASE, 0x1e)));
        assert!(batch.events.contains(&mouse(PointerFlags::LEFT_BUTTON, 0, (960, 540))));
        assert!(batch.events.iter().all(|event| match event {
            FastPathInputEvent::KeyboardEvent(flags, _) => flags.contains(KeyboardFlags::RELEASE),
            FastPathInputEvent::MouseEvent(event) => !event.flags.contains(PointerFlags::DOWN),
            _ => false,
        }));
        next.sent(&batch);
        assert_eq!(slot.held_state(gen), Some((vec![], 0)));
    }

    #[test]
    fn an_old_connection_sends_nothing() {
        let (slot, translator) = translator();
        slot.begin_connection();
        assert!(translator.translate(vec![key(0x1e, true)]).events.is_empty());
        assert!(translator.release_all().events.is_empty());
    }
}
