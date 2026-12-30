//! Forwarding the pointer position to egui, but only when it changed.
//!
//! `render()` used to push `egui::Event::PointerMoved` on EVERY draw, once
//! the pointer had been over the window. egui treats every input event as a
//! reason to draw again at once (`repaint_delay` zero), and the redraw
//! scheduler obeyed that, so the window redrew for ever although nothing
//! had changed (T12e, item b). egui keeps the last pointer position by
//! itself, so sending the same position again adds nothing: this type
//! remembers the position last given to the current egui context and lets
//! only a changed one through.
//!
//! The remembered position must be forgotten when the egui context is made
//! anew (a fresh context holds no pointer), and when a queued event moved
//! egui's pointer somewhere else — a queued button carries its own
//! position, and `release_egui_buttons` sends the pointer far away.

/// The pointer position last forwarded to the current egui context, in
/// points. Forwards only what changed.
#[derive(Debug, Default)]
pub struct PointerForward {
    last: Option<egui::Pos2>,
}

impl PointerForward {
    /// Pushes `PointerMoved(pos)` unless `pos` is the position the current
    /// egui context was last given. Returns whether the event went out.
    pub fn forward(&mut self, pos: egui::Pos2, events: &mut Vec<egui::Event>) -> bool {
        if self.last == Some(pos) {
            return false;
        }
        self.last = Some(pos);
        events.push(egui::Event::PointerMoved(pos));
        true
    }

    /// Queued events about to be appended to the same input can move
    /// egui's pointer somewhere else: a `PointerButton` carries its own
    /// position, and `release_egui_buttons` pushes `PointerMoved` far away.
    /// Remember where they leave it, so that the real position goes out on
    /// the next draw only if it differs.
    pub fn note_queued(&mut self, queued: &[egui::Event]) {
        for event in queued {
            if let egui::Event::PointerMoved(pos) | egui::Event::PointerButton { pos, .. } = event {
                self.last = Some(*pos);
            }
        }
    }

    /// Forgets the remembered position. Call it when the egui context is
    /// made anew: the new context holds no pointer yet, so the next
    /// position must be sent however close it is to the old one.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// One egui pass with the given events, as the window does: the real
    /// context from `egui_look`, a little UI so a font atlas exists.
    /// Returns the repaint delay egui ended the pass with.
    fn pass(ctx: &egui::Context, events: Vec<egui::Event>) -> Duration {
        let mut input = egui::RawInput::default();
        input.events = events;
        let output = crate::egui_look::run_frame(ctx, input, |ui| {
            ui.label("overlay");
        });
        output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|viewport| viewport.repaint_delay)
            .unwrap_or(Duration::MAX)
    }

    /// What the window used to do, proved: the same `PointerMoved` on every
    /// pass makes egui ask for another draw at once, for ever.
    #[test]
    fn the_same_pointer_moved_every_pass_never_stops_repainting() {
        let ctx = crate::egui_look::new_context();
        let pos = egui::pos2(120.0, 60.0);
        for draw in 0..5 {
            let delay = pass(&ctx, vec![egui::Event::PointerMoved(pos)]);
            assert_eq!(delay, Duration::ZERO, "draw {draw} kept repainting");
        }
    }

    /// With the gate, a resting pointer goes quiet: the first pass sends the
    /// position and egui repaints at once, the later passes send nothing and
    /// egui settles to an idle delay (the window reads 5 s and up as idle).
    #[test]
    fn a_resting_pointer_goes_quiet() {
        let ctx = crate::egui_look::new_context();
        let mut gate = PointerForward::default();
        let mut events: Vec<egui::Event> = Vec::new();
        let pos = egui::pos2(120.0, 60.0);

        // First pass: the position is new, so it goes out.
        assert!(gate.forward(pos, &mut events));
        assert_eq!(events.len(), 1);
        let delay = pass(&ctx, std::mem::take(&mut events));
        assert_eq!(delay, Duration::ZERO);

        // Later passes with the pointer resting: nothing goes out. The first
        // of them still carries the repaint egui already owes from the first
        // move (each immediate request settles over two passes); after that
        // egui stops asking and its delay is idle (the window reads 5 s and
        // up as idle).
        for draw in 0..5 {
            assert!(!gate.forward(pos, &mut events), "draw {draw} resent it");
            assert!(events.is_empty());
            let delay = pass(&ctx, std::mem::take(&mut events));
            if draw > 0 {
                assert!(
                    delay >= Duration::from_secs(5),
                    "draw {draw}: repaint_delay {delay:?} is not idle"
                );
            }
        }
    }

    /// A changed position is passed on, even by one point: hover and clicks
    /// follow the pointer.
    #[test]
    fn a_changed_position_is_passed_on() {
        let mut gate = PointerForward::default();
        let mut events: Vec<egui::Event> = Vec::new();

        assert!(gate.forward(egui::pos2(10.0, 10.0), &mut events));
        assert!(!gate.forward(egui::pos2(10.0, 10.0), &mut events));
        assert!(gate.forward(egui::pos2(10.0, 10.5), &mut events));
        assert_eq!(
            events,
            vec![
                egui::Event::PointerMoved(egui::pos2(10.0, 10.0)),
                egui::Event::PointerMoved(egui::pos2(10.0, 10.5)),
            ]
        );
    }

    /// A queued event that moved egui's pointer (a button with its own
    /// position, or the far-away move of `release_egui_buttons`) is
    /// remembered no more: the real position goes out on the next draw.
    /// Events that carry no position do not forget it.
    #[test]
    fn a_queued_event_decides_where_eguis_pointer_is() {
        let mut gate = PointerForward::default();
        let mut events: Vec<egui::Event> = Vec::new();
        let pos = egui::pos2(10.0, 10.0);
        assert!(gate.forward(pos, &mut events));

        // A key or a scroll: egui's pointer is untouched, keep remembering.
        gate.note_queued(&[egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        }]);
        assert!(!gate.forward(pos, &mut events));

        // A button press where the pointer rests: nothing moved.
        let press = |pos| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        };
        gate.note_queued(&[press(pos)]);
        assert!(!gate.forward(pos, &mut events));

        // A press somewhere else: egui's pointer moved there.
        gate.note_queued(&[press(egui::pos2(20.0, 20.0))]);
        assert!(gate.forward(pos, &mut events));

        // The far-away move: same story.
        gate.note_queued(&[egui::Event::PointerMoved(egui::pos2(-10_000.0, -10_000.0))]);
        assert!(gate.forward(pos, &mut events));
    }

    /// A new egui context holds no pointer: after `reset` the same position
    /// goes out again, however close it is to the one before.
    #[test]
    fn a_new_context_forgets_the_position() {
        let mut gate = PointerForward::default();
        let mut events: Vec<egui::Event> = Vec::new();
        let pos = egui::pos2(10.0, 10.0);
        assert!(gate.forward(pos, &mut events));
        assert!(!gate.forward(pos, &mut events));

        gate.reset();
        assert!(gate.forward(pos, &mut events));
    }
}
