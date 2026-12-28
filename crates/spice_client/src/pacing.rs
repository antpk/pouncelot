//! When a frame may go out (plan task 3b, rows P4, P5, P6).
//!
//! A SPICE server sends invalidate rectangles; the session must not send
//! a frame for every one of them, and must not send anything before the
//! surface is really ready. [`Pacer`] decides: a frame is owed only when
//! the surface was created, the server marked it, and either one
//! invalidate arrived since the create or 100 ms passed; then at most
//! `max_fps` frames a second, the newest change always delivered. Every
//! method that needs the time takes `now: Instant`, so the tests drive
//! it without sleeping. Task 3e uses this; nothing does until then.

use std::time::{Duration, Instant};

/// How long after a surface is created before a marked surface may send
/// without an invalidate (plan P4).
const READY_DELAY: Duration = Duration::from_millis(100);

/// What the session may do about a frame now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pace {
    /// Nothing to send: no surface, or nothing changed since the last
    /// frame. No timer runs in this state (plan P5).
    Idle,
    /// A frame is owed, but not before this instant.
    Wait(Instant),
    /// A frame may go out now; the session sends it and calls
    /// [`Pacer::sent`].
    Send,
}

/// The frame pacing of one session (plan P4, P5, P6).
pub(crate) struct Pacer {
    /// One frame interval: 1 s / fps, fps clamped to 1-120.
    interval: Duration,
    /// When the current surface was created; `None` without one.
    created: Option<Instant>,
    /// The server marked the current surface; it stays set across a
    /// resize (plan P4), so it is never enough on its own.
    marked: bool,
    /// An invalidate arrived since the create.
    invalidated: bool,
    /// The first frame may go out.
    ready: bool,
    /// A change waits for a frame; [`Pacer::sent`] clears it.
    dirty: bool,
    /// When the last frame went out.
    last_sent: Option<Instant>,
}

impl Pacer {
    /// A pacer for `max_fps` frames a second, clamped to 1-120 (plan P6).
    pub(crate) fn new(max_fps: u32) -> Self {
        let fps = u64::from(max_fps.clamp(1, 120));
        Self {
            interval: Duration::from_nanos(1_000_000_000 / fps),
            created: None,
            marked: false,
            invalidated: false,
            ready: false,
            dirty: false,
            last_sent: None,
        }
    }

    /// The surface was created at `now` (plan P3, P4): the first frame
    /// waits for the mark and either an invalidate or [`READY_DELAY`].
    /// `marked` is left alone: it stays true across a resize while the
    /// new surface is still black.
    pub(crate) fn surface_created(&mut self, now: Instant) {
        self.created = Some(now);
        self.ready = false;
        self.invalidated = false;
        self.dirty = true;
    }

    /// The surface was destroyed: no frame until the next create.
    pub(crate) fn surface_destroyed(&mut self) {
        self.created = None;
        self.ready = false;
    }

    /// The server marked the surface, ready or not (plan P4).
    pub(crate) fn set_marked(&mut self, marked: bool) {
        self.marked = marked;
    }

    /// An invalidate rectangle arrived. `visible` says whether it touches
    /// the shown area (plan P8): an invisible one still counts towards
    /// being ready, but owes no frame of its own.
    pub(crate) fn invalidated(&mut self, visible: bool, content: bool) {
        self.invalidated |= content;
        if visible {
            self.dirty = true;
        }
    }

    /// Whether the surface still has to show that it is ready (plan P4).
    pub(crate) fn waits_for_content(&self) -> bool {
        !self.ready
    }

    /// The shown picture changed where it is stale: the pointer moved
    /// or was reshaped (plan C1-C5), or the shown area moved (plan P8).
    pub(crate) fn changed(&mut self) {
        self.dirty = true;
    }

    /// What may go out at `now`. This does not change `dirty`: the
    /// session clears it with [`Pacer::sent`] when the frame is really
    /// on its way, so a refused or dropped frame is sent again.
    pub(crate) fn next(&mut self, now: Instant) -> Pace {
        let Some(created) = self.created else {
            return Pace::Idle;
        };
        if !self.ready {
            // Plan P4: marked is not enough; an invalidate since the
            // create or READY_DELAY makes the surface ready.
            if !self.marked {
                return Pace::Idle;
            }
            if self.invalidated || now.saturating_duration_since(created) >= READY_DELAY {
                self.ready = true;
            } else {
                return Pace::Wait(created + READY_DELAY);
            }
        }
        if !self.dirty {
            return Pace::Idle;
        }
        // Plan P6: at most one frame per interval; the newest change
        // waits for the next one and is never lost.
        match self.last_sent {
            Some(last) if now.saturating_duration_since(last) < self.interval => {
                Pace::Wait(last + self.interval)
            }
            _ => Pace::Send,
        }
    }

    /// The frame at `now` went out: the change is delivered and the
    /// interval starts here (plan P6).
    pub(crate) fn sent(&mut self, now: Instant) {
        self.dirty = false;
        self.last_sent = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The instant every test starts from.
    fn t0() -> Instant {
        Instant::now()
    }

    #[test]
    fn no_frame_before_the_mark() {
        let mut pacer = Pacer::new(30);
        let now = t0();
        pacer.surface_created(now);
        pacer.invalidated(true, true);
        // An invalidate is not enough while the surface is unmarked.
        assert_eq!(pacer.next(now), Pace::Idle);
        assert_eq!(pacer.next(now + Duration::from_secs(5)), Pace::Idle);
        // Marked: the invalidate already came, so a frame is owed.
        pacer.set_marked(true);
        assert_eq!(pacer.next(now), Pace::Send);
    }

    #[test]
    fn the_invalidate_path_sends_without_waiting() {
        let mut pacer = Pacer::new(30);
        let now = t0();
        pacer.surface_created(now);
        pacer.set_marked(true);
        // 10 ms after the create: no invalidate yet, so the frame waits.
        assert_eq!(pacer.next(now), Pace::Wait(now + READY_DELAY));
        pacer.invalidated(true, true);
        // The invalidate makes the surface ready at once.
        assert_eq!(pacer.next(now), Pace::Send);
        pacer.sent(now);
        assert_eq!(pacer.next(now), Pace::Idle);
    }

    #[test]
    fn the_100ms_path_and_its_limit() {
        let mut pacer = Pacer::new(30);
        let now = t0();
        pacer.surface_created(now);
        pacer.set_marked(true);
        assert_eq!(pacer.next(now), Pace::Wait(now + READY_DELAY));
        assert_eq!(pacer.next(now + Duration::from_millis(99)), Pace::Wait(now + READY_DELAY));
        // Exactly at the limit the surface is ready.
        assert_eq!(pacer.next(now + READY_DELAY), Pace::Send);
    }

    #[test]
    fn a_resize_with_the_mark_still_set_waits_again() {
        let mut pacer = Pacer::new(30);
        let now = t0();
        pacer.surface_created(now);
        pacer.set_marked(true);
        pacer.invalidated(true, true);
        assert_eq!(pacer.next(now), Pace::Send);
        pacer.sent(now);
        // Plan P3: destroy, then create the new surface. The mark stays.
        pacer.surface_destroyed();
        assert_eq!(pacer.next(now), Pace::Idle);
        let resized = now + Duration::from_millis(200);
        pacer.surface_created(resized);
        // The new surface is black until marked, invalidated or 100 ms.
        assert_eq!(pacer.next(resized), Pace::Wait(resized + READY_DELAY));
        assert_eq!(pacer.next(resized + READY_DELAY), Pace::Send);
    }

    #[test]
    fn destroy_without_create_gives_idle() {
        let mut pacer = Pacer::new(30);
        let now = t0();
        // No surface at all.
        assert_eq!(pacer.next(now), Pace::Idle);
        pacer.surface_destroyed();
        assert_eq!(pacer.next(now), Pace::Idle);
        // Even a marked, invalidated, dirty state sends nothing.
        pacer.set_marked(true);
        pacer.invalidated(true, true);
        pacer.changed();
        assert_eq!(pacer.next(now), Pace::Idle);
    }

    #[test]
    fn an_idle_screen_gives_idle_after_a_frame() {
        let mut pacer = Pacer::new(30);
        let now = t0();
        pacer.surface_created(now);
        pacer.set_marked(true);
        pacer.invalidated(true, true);
        assert_eq!(pacer.next(now), Pace::Send);
        pacer.sent(now);
        // Plan P5: nothing changes for a second — no frame, no timer.
        for tick in 1..=10 {
            let when = now + Duration::from_millis(100 * tick);
            assert_eq!(pacer.next(when), Pace::Idle);
        }
    }

    #[test]
    fn a_thousand_changes_in_one_second_send_at_most_31() {
        let mut pacer = Pacer::new(30);
        let now = t0();
        pacer.surface_created(now);
        pacer.set_marked(true);
        pacer.invalidated(true, true);
        let mut sent = 0;
        if pacer.next(now) == Pace::Send {
            pacer.sent(now);
            sent += 1;
        }
        // One change per millisecond across the first second.
        for tick in 1..=1000u32 {
            pacer.changed();
            let when = now + Duration::from_millis(tick as u64);
            if pacer.next(when) == Pace::Send {
                pacer.sent(when);
                sent += 1;
            }
        }
        // Plan P6: at most max_fps frames a second, plus the first one.
        assert!(sent <= 31, "sent {sent} frames in one second at 30 fps");
        assert!(sent >= 25, "only {sent} frames got through");
        // The newest change is still owed, never lost: it waits for the
        // next interval and then goes out.
        let end = now + Duration::from_millis(1000);
        match pacer.next(end) {
            Pace::Wait(until) => assert!(until > end),
            Pace::Send => {}
            Pace::Idle => panic!("the last change was dropped"),
        }
        pacer.changed();
        let after = now + Duration::from_millis(1100);
        assert_eq!(pacer.next(after), Pace::Send);
    }

    #[test]
    fn an_invisible_invalidate_makes_ready_but_not_dirty() {
        let mut pacer = Pacer::new(30);
        let now = t0();
        pacer.surface_created(now);
        pacer.set_marked(true);
        // The first frame goes out and clears dirty.
        pacer.invalidated(true, true);
        assert_eq!(pacer.next(now), Pace::Send);
        pacer.sent(now);
        // Plan P8: an invalidate wholly outside the shown area owes no
        // frame — but it still counts towards being ready.
        pacer.invalidated(false, true);
        assert_eq!(pacer.next(now), Pace::Idle);
        // A visible change sends again after the interval.
        pacer.invalidated(true, true);
        let later = now + Duration::from_millis(100);
        assert_eq!(pacer.next(later), Pace::Send);
    }

    #[test]
    fn fps_is_clamped() {
        // Plan P6: 0 and 1000 clamp to 1 and 120. At 1 fps the interval
        // is a whole second; at 120 fps it is 1 s / 120 = 8_333_333 ns.
        let now = t0();
        let mut slow = Pacer::new(0);
        slow.surface_created(now);
        slow.set_marked(true);
        slow.invalidated(true, true);
        assert_eq!(slow.next(now), Pace::Send);
        slow.sent(now);
        slow.changed();
        assert_eq!(
            slow.next(now + Duration::from_millis(999)),
            Pace::Wait(now + Duration::from_secs(1))
        );
        assert_eq!(slow.next(now + Duration::from_secs(1)), Pace::Send);

        let mut fast = Pacer::new(1000);
        fast.surface_created(now);
        fast.set_marked(true);
        fast.invalidated(true, true);
        assert_eq!(fast.next(now), Pace::Send);
        fast.sent(now);
        fast.changed();
        assert_eq!(
            fast.next(now + Duration::from_nanos(8_333_332)),
            Pace::Wait(now + Duration::from_nanos(8_333_333))
        );
        assert_eq!(fast.next(now + Duration::from_nanos(8_333_334)), Pace::Send);
    }

    #[test]
    fn pointer_changes_alone_send_nothing_before_ready() {
        let mut pacer = Pacer::new(30);
        let now = t0();
        pacer.surface_created(now);
        pacer.changed();
        // Unmarked: a pointer change sends nothing by itself.
        assert_eq!(pacer.next(now), Pace::Idle);
        pacer.set_marked(true);
        // Marked but not ready: it waits for the 100 ms, and the pending
        // pointer change is delivered then, not before.
        assert_eq!(pacer.next(now), Pace::Wait(now + READY_DELAY));
        assert_eq!(pacer.next(now + Duration::from_millis(99)), Pace::Wait(now + READY_DELAY));
        assert_eq!(pacer.next(now + READY_DELAY), Pace::Send);
    }

    #[test]
    fn an_invalidate_without_content_does_not_make_the_surface_ready() {
        let now = Instant::now();
        let mut pacer = Pacer::new(30);
        pacer.surface_created(now);
        pacer.set_marked(true);
        pacer.invalidated(true, false);
        assert_eq!(pacer.next(now), Pace::Wait(now + READY_DELAY));
        pacer.invalidated(true, true);
        assert_eq!(pacer.next(now), Pace::Send);
        // A screen that stays black is shown after the delay.
        pacer.surface_created(now);
        pacer.invalidated(true, false);
        let later = now + READY_DELAY;
        assert_eq!(pacer.next(later), Pace::Send);
    }
}
