//! The screen of one SPICE session: picture, pointer and pacing joined
//! (plan task 3e-1, rows P2-P4, P8, C1-C4).
//!
//! [`Screen`] keeps the [`Picture`] of the current surface, the
//! [`Pointer`] and the [`Pacer`], and turns the session's events into
//! [`Pace`] answers and [`Frame`]s. Time is always an argument, so the
//! tests drive it without sleeping. Task 3e-2 wires the session's signals
//! into this; nothing uses it until then.

use std::time::Instant;

use crate::pacing::{Pacer, Pace};
use crate::picture::{Monitor, Picture, Rect};
use crate::pointer::Pointer;
use crate::surface::Surface;
use crate::target::SpiceError;

/// One frame of the shown area: tightly packed RGBA, top row first.
pub(crate) struct Frame {
    /// The width of the shown area in pixels.
    pub width: u32,
    /// The height of the shown area in pixels.
    pub height: u32,
    /// The pixels, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

/// The screen of one session: the kept picture, the pointer and the
/// pacing (plan P2-P4, P8, C1-C4).
pub(crate) struct Screen {
    /// The kept picture; `None` between destroy and the next create.
    picture: Option<Picture>,
    /// The pointer of the session; it survives a surface resize.
    pointer: Pointer,
    /// When a frame may go out (plan P4-P6).
    pacer: Pacer,
}

impl Screen {
    /// A screen with no surface yet, pacing itself to `max_fps` frames a
    /// second (clamped to 1-120, plan P6).
    pub(crate) fn new(max_fps: u32) -> Self {
        Self {
            picture: None,
            pointer: Pointer::default(),
            pacer: Pacer::new(max_fps),
        }
    }

    /// The surface was created at `now` (plan P3, P4): a new picture of
    /// the surface's size, the monitors applied, the whole surface
    /// converted, and the pacing restarted with the surface's mark. On
    /// an error the old state stays as it was.
    pub(crate) fn created(
        &mut self,
        now: Instant,
        surface: &Surface<'_>,
        monitors: &[Monitor],
    ) -> Result<(), SpiceError> {
        // Build and fill the new picture first: on any error the old one
        // stays. Both sides are at most MAX_SIDE here, so the casts fit.
        let mut picture = Picture::new(surface.width, surface.height)?;
        picture.set_monitors_after_create(monitors);
        let whole = Rect {
            x: 0,
            y: 0,
            width: surface.width as i32,
            height: surface.height as i32,
        };
        picture.update(whole, surface.format, surface.stride, surface.bytes)?;
        self.picture = Some(picture);
        self.pacer.surface_created(now);
        self.pacer.set_marked(surface.marked);
        Ok(())
    }

    /// The surface was destroyed (plan P3): no picture and no frame
    /// until the next create. The pointer is kept.
    pub(crate) fn destroyed(&mut self) {
        self.picture = None;
        self.pacer.surface_destroyed();
    }

    /// The server marked (or unmarked) the surface, ready or not
    /// (plan P4).
    pub(crate) fn marked(&mut self, marked: bool) {
        self.pacer.set_marked(marked);
    }

    /// An invalidate rectangle arrived (plan P2, P7, P8): the clipped
    /// part is converted into the picture, and the pacing hears whether
    /// it touches the shown area. Without a picture this does nothing;
    /// a surface of another size is [`SpiceError::Protocol`], because
    /// the size only changes with a create.
    pub(crate) fn invalidated(
        &mut self,
        rect: Rect,
        surface: &Surface<'_>,
    ) -> Result<(), SpiceError> {
        let Some(picture) = self.picture.as_mut() else {
            return Ok(());
        };
        if picture.width() != surface.width || picture.height() != surface.height {
            return Err(SpiceError::Protocol(
                "the surface changed size without notice".into(),
            ));
        }
        let visible = picture.update(rect, surface.format, surface.stride, surface.bytes)?;
        // Right after a mode change the server announces the new surface
        // while it is still black (seen with QEMU): that is no content yet,
        // and showing it would flash (plan P3).
        let content = !self.pacer.waits_for_content() || picture.has_content();
        self.pacer.invalidated(visible, content);
        Ok(())
    }

    /// The monitor layout changed (plan P8): when the shown area moved,
    /// the kept picture is stale and the pacing becomes dirty.
    pub(crate) fn monitors(&mut self, monitors: &[Monitor]) {
        let Some(picture) = self.picture.as_mut() else {
            return;
        };
        if picture.set_monitors(monitors) {
            self.pacer.changed();
        }
    }

    /// A pointer move to the surface position `(x, y)` (plan C1); the
    /// pacing becomes dirty only when the drawn result can differ.
    pub(crate) fn move_pointer(&mut self, x: i32, y: i32) {
        if self.pointer.move_to(x, y) {
            self.pacer.changed();
        }
    }

    /// The pointer is placed at the surface position `(x, y)` the user's
    /// own pointer is at (story 10.5, task 4c, M4): like
    /// [`Screen::move_pointer`], but a hidden pointer stays hidden. The
    /// pacing becomes dirty only when the drawn result can differ.
    pub(crate) fn place_pointer(&mut self, x: i32, y: i32) {
        if self.pointer.place(x, y) {
            self.pacer.changed();
        }
    }

    /// Show a hidden pointer again where it is (story 10.5, M4).
    pub(crate) fn show_pointer(&mut self) {
        if self.pointer.show() {
            self.pacer.changed();
        }
    }

    /// Hide the pointer (plan C4), cursor-hide and cursor-reset alike.
    pub(crate) fn hide_pointer(&mut self) {
        if self.pointer.hide() {
            self.pacer.changed();
        }
    }

    /// Any other pointer change — task 3e-3 wires
    /// `surface::set_pointer_shape` through this. `change` returns
    /// whether the drawn result can differ; the pacing becomes dirty
    /// only then.
    pub(crate) fn change_pointer(&mut self, change: impl FnOnce(&mut Pointer) -> bool) {
        if change(&mut self.pointer) {
            self.pacer.changed();
        }
    }

    /// The shown area, `None` without a picture (story 10.5, task 4b:
    /// the translator scales positions into it).
    pub(crate) fn shown(&self) -> Option<Rect> {
        let picture = self.picture.as_ref()?;
        Some(picture.shown())
    }

    /// What may go out at `now` (plan P4-P6).
    pub(crate) fn next(&mut self, now: Instant) -> Pace {
        self.pacer.next(now)
    }

    /// The frame at `now`: a copy of the shown area with the pointer
    /// drawn into it, and the pacing told the frame went out. `None`
    /// without a picture.
    pub(crate) fn take_frame(&mut self, now: Instant) -> Option<Frame> {
        let picture = self.picture.as_ref()?;
        // `shown` is always inside the picture with a positive size, so
        // the casts fit.
        let shown = picture.shown();
        let mut rgba = picture.shown_rgba();
        self.pointer.draw(shown, &mut rgba);
        self.pacer.sent(now);
        Some(Frame {
            width: shown.width as u32,
            height: shown.height as u32,
            rgba,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A tightly packed Argb8888 surface of one colour: `b, g, r, 0` per
    /// pixel, `width * height * 4` bytes.
    fn color_surface(width: u32, height: u32, b: u8, g: u8, r: u8) -> Vec<u8> {
        let mut bytes = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            bytes.extend_from_slice(&[b, g, r, 0]);
        }
        bytes
    }

    /// A surface over `bytes` of the size it claims.
    fn surface<'a>(width: u32, height: u32, marked: bool, bytes: &'a [u8]) -> Surface<'a> {
        Surface {
            width,
            height,
            format: crate::picture::SurfaceFormat::Argb8888,
            stride: width as usize * 4,
            marked,
            bytes,
        }
    }

    /// The whole-surface rect of `width * height`.
    fn full(width: u32, height: u32) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: width as i32,
            height: height as i32,
        }
    }

    /// One pixel of a frame at `(x, y)` of the shown area.
    fn at(frame: &Frame, x: u32, y: u32) -> [u8; 4] {
        let i = (y * frame.width + x) as usize * 4;
        [frame.rgba[i], frame.rgba[i + 1], frame.rgba[i + 2], frame.rgba[i + 3]]
    }

    /// The RGB of a filled colour surface as the picture stores it.
    fn stored(b: u8, g: u8, r: u8) -> [u8; 4] {
        [r, g, b, 255]
    }

    #[test]
    fn the_first_frame_sends_and_carries_the_surface_colours() {
        let mut screen = Screen::new(30);
        let now = Instant::now();
        let bytes = color_surface(8, 6, 10, 20, 30);
        let surf = surface(8, 6, true, &bytes);
        screen.created(now, &surf, &[]).expect("create");
        screen.marked(true);
        screen.invalidated(full(8, 6), &surf).expect("invalidate");
        // Created, marked and invalidated: a frame is owed at once.
        assert_eq!(screen.next(now), Pace::Send);
        let frame = screen.take_frame(now).expect("a frame");
        assert_eq!((frame.width, frame.height), (8, 6));
        assert!(frame.rgba.chunks_exact(4).all(|px| *px == stored(10, 20, 30)));
        // The frame went out: nothing more is owed.
        assert_eq!(screen.next(now), Pace::Idle);
    }

    /// `shown` is `None` before a create and the whole surface after it
    /// (story 10.5, task 4b).
    #[test]
    fn shown_is_none_before_and_the_whole_surface_after_a_create() {
        let mut screen = Screen::new(30);
        assert_eq!(screen.shown(), None);
        let now = Instant::now();
        let bytes = color_surface(8, 6, 10, 20, 30);
        let surf = surface(8, 6, true, &bytes);
        screen.created(now, &surf, &[]).expect("create");
        assert_eq!(screen.shown(), Some(full(8, 6)));
    }

    #[test]
    fn a_partial_invalidate_changes_only_its_rectangle() {
        let mut screen = Screen::new(30);
        let now = Instant::now();
        let old = color_surface(8, 6, 10, 20, 30);
        let surf_old = surface(8, 6, true, &old);
        screen.created(now, &surf_old, &[]).expect("create");
        screen.marked(true);
        screen.invalidated(full(8, 6), &surf_old).expect("invalidate");
        assert_eq!(screen.next(now), Pace::Send);
        let frame = screen.take_frame(now).expect("a frame");
        assert!(frame.rgba.chunks_exact(4).all(|px| *px == stored(10, 20, 30)));

        // The same area, now painted with the new surface, but only the
        // 3x2 rect at (2, 1) is invalidated. A frame went out at `now`,
        // so this one waits for the next interval.
        let new = color_surface(8, 6, 200, 210, 220);
        let surf_new = surface(8, 6, true, &new);
        screen.invalidated(Rect { x: 2, y: 1, width: 3, height: 2 }, &surf_new)
            .expect("invalidate");
        let later = now + Duration::from_millis(100);
        assert_eq!(screen.next(later), Pace::Send);
        let frame = screen.take_frame(later).expect("a frame");
        for y in 0..6 {
            for x in 0..8 {
                let want = if (2..5).contains(&x) && (1..3).contains(&y) {
                    stored(200, 210, 220)
                } else {
                    stored(10, 20, 30)
                };
                assert_eq!(at(&frame, x, y), want, "({x},{y})");
            }
        }
    }

    #[test]
    fn resize_waits_for_the_new_surface_and_then_sends_it() {
        let mut screen = Screen::new(30);
        let now = Instant::now();
        let old = color_surface(8, 6, 10, 20, 30);
        let surf_old = surface(8, 6, true, &old);
        screen.created(now, &surf_old, &[]).expect("create");
        screen.marked(true);
        screen.invalidated(full(8, 6), &surf_old).expect("invalidate");
        assert_eq!(screen.next(now), Pace::Send);
        screen.take_frame(now).expect("a frame");

        // Destroy: no frame and no picture until the next create.
        screen.destroyed();
        assert_eq!(screen.next(now), Pace::Idle);
        assert!(screen.take_frame(now).is_none());

        // Created at another size, still marked: it waits for an
        // invalidate or the ready delay (plan P4).
        let resized = now + std::time::Duration::from_millis(200);
        let new = color_surface(10, 4, 40, 50, 60);
        let surf_new = surface(10, 4, true, &new);
        screen.created(resized, &surf_new, &[]).expect("create");
        // Plan P4: the marked new surface waits for the ready delay
        // (100 ms) or an invalidate.
        assert_eq!(screen.next(resized), Pace::Wait(resized + Duration::from_millis(100)));
        // The server's first invalidate comes while it is still black.
        let black = color_surface(10, 4, 0, 0, 0);
        screen.created(resized, &surface(10, 4, true, &black), &[]).expect("create");
        screen.invalidated(full(10, 4), &surface(10, 4, true, &black)).expect("invalidate");
        assert_eq!(screen.next(resized), Pace::Wait(resized + Duration::from_millis(100)));
        screen.invalidated(full(10, 4), &surf_new).expect("invalidate");
        assert_eq!(screen.next(resized), Pace::Send);
        let frame = screen.take_frame(resized).expect("a frame");
        assert_eq!((frame.width, frame.height), (10, 4));
        assert!(frame.rgba.chunks_exact(4).all(|px| *px == stored(40, 50, 60)));
    }

    #[test]
    fn the_pointer_is_in_the_frame_and_the_kept_picture_never_holds_it() {
        let mut screen = Screen::new(30);
        let now = Instant::now();
        let bytes = color_surface(8, 6, 10, 20, 30);
        let surf = surface(8, 6, true, &bytes);
        screen.created(now, &surf, &[]).expect("create");
        screen.marked(true);
        screen.invalidated(full(8, 6), &surf).expect("invalidate");
        // A 2x2 opaque white shape with its hot spot at the top-left.
        screen.change_pointer(|p| p.set_shape(2, 2, 0, 0, false, &[255; 16]));
        screen.move_pointer(3, 2);
        assert_eq!(screen.next(now), Pace::Send);
        let frame = screen.take_frame(now).expect("a frame");
        // The shape covers (3, 2) to (4, 3) of the surface.
        assert_eq!(at(&frame, 3, 2), [255, 255, 255, 255]);
        assert_eq!(at(&frame, 4, 3), [255, 255, 255, 255]);
        assert_eq!(at(&frame, 2, 2), stored(10, 20, 30));

        // Move to (6, 4): the new place shows the shape, the old place
        // shows the picture again — the kept picture never held the
        // pointer, so nothing has to be repainted.
        screen.move_pointer(6, 4);
        let later = now + Duration::from_millis(100);
        assert_eq!(screen.next(later), Pace::Send);
        let frame = screen.take_frame(later).expect("a frame");
        assert_eq!(at(&frame, 6, 4), [255, 255, 255, 255]);
        assert_eq!(at(&frame, 3, 2), stored(10, 20, 30));
        assert_eq!(at(&frame, 4, 3), stored(10, 20, 30));
    }

    #[test]
    fn without_a_move_the_pointer_sits_at_the_centre_of_the_shown_area() {
        let mut screen = Screen::new(30);
        let now = Instant::now();
        let bytes = color_surface(8, 6, 10, 20, 30);
        let surf = surface(8, 6, true, &bytes);
        screen.created(now, &surf, &[]).expect("create");
        screen.marked(true);
        screen.invalidated(full(8, 6), &surf).expect("invalidate");
        // Only a shape, no move yet.
        screen.change_pointer(|p| p.set_shape(2, 2, 0, 0, false, &[255; 16]));
        assert_eq!(screen.next(now), Pace::Send);
        let frame = screen.take_frame(now).expect("a frame");
        // The centre of the 8x6 area is (4, 3); the 2x2 shape covers
        // (4, 3) to (5, 4).
        assert_eq!(at(&frame, 4, 3), [255, 255, 255, 255]);
        assert_eq!(at(&frame, 5, 4), [255, 255, 255, 255]);
        assert_eq!(at(&frame, 3, 2), stored(10, 20, 30));
    }

    #[test]
    fn monitors_change_the_shown_area_and_an_invalidate_outside_it_sends_nothing() {
        let mut screen = Screen::new(30);
        let now = Instant::now();
        let bytes = color_surface(8, 6, 10, 20, 30);
        let surf = surface(8, 6, true, &bytes);
        screen.created(now, &surf, &[]).expect("create");
        screen.marked(true);
        screen.invalidated(full(8, 6), &surf).expect("invalidate");
        assert_eq!(screen.next(now), Pace::Send);
        let frame = screen.take_frame(now).expect("a frame");
        assert_eq!((frame.width, frame.height), (8, 6));

        // Show the monitor at (2, 1) of size 4x3; the frame goes out
        // after the interval.
        let monitor = Monitor { id: 0, surface_id: 0, x: 2, y: 1, width: 4, height: 3 };
        screen.monitors(&[monitor]);
        let later = now + Duration::from_millis(100);
        assert_eq!(screen.next(later), Pace::Send);
        let frame = screen.take_frame(later).expect("a frame");
        assert_eq!((frame.width, frame.height), (4, 3));

        // The same list again changes nothing.
        screen.monitors(&[monitor]);
        assert_eq!(screen.next(later), Pace::Idle);

        // An invalidate outside the shown area still lands its pixels
        // but owes no frame (plan P8).
        screen.invalidated(Rect { x: 6, y: 5, width: 2, height: 1 }, &surf)
            .expect("invalidate");
        assert_eq!(screen.next(later), Pace::Idle);
    }

    #[test]
    fn a_refused_pointer_change_sends_nothing() {
        let mut screen = Screen::new(30);
        let now = Instant::now();
        let bytes = color_surface(8, 6, 10, 20, 30);
        let surf = surface(8, 6, true, &bytes);
        screen.created(now, &surf, &[]).expect("create");
        screen.marked(true);
        screen.invalidated(full(8, 6), &surf).expect("invalidate");
        assert_eq!(screen.next(now), Pace::Send);
        screen.take_frame(now).expect("a frame");

        // The closure refuses the change: nothing becomes dirty.
        screen.change_pointer(|_| false);
        assert_eq!(screen.next(now), Pace::Idle);
        // A real change sends, after the interval.
        screen.change_pointer(|p| p.set_shape(3, 1, 0, 0, false, &[7; 12]));
        let later = now + Duration::from_millis(100);
        assert_eq!(screen.next(later), Pace::Send);
    }

    #[test]
    fn a_surface_of_another_size_is_a_protocol_error_and_keeps_the_old_picture() {
        let mut screen = Screen::new(30);
        let now = Instant::now();
        let old = color_surface(8, 6, 10, 20, 30);
        let surf_old = surface(8, 6, true, &old);
        screen.created(now, &surf_old, &[]).expect("create");
        screen.marked(true);
        screen.invalidated(full(8, 6), &surf_old).expect("invalidate");
        assert_eq!(screen.next(now), Pace::Send);
        screen.take_frame(now).expect("a frame");

        // An invalidate with a surface of another size is refused ...
        let other = color_surface(10, 4, 40, 50, 60);
        let surf_other = surface(10, 4, true, &other);
        let error = screen.invalidated(full(10, 4), &surf_other).expect_err("refused");
        assert_eq!(
            error,
            SpiceError::Protocol("the surface changed size without notice".into())
        );
        // ... and the old picture still works.
        screen.invalidated(Rect { x: 0, y: 0, width: 2, height: 2 }, &surf_old)
            .expect("invalidate");
        let later = now + Duration::from_millis(100);
        assert_eq!(screen.next(later), Pace::Send);
        let frame = screen.take_frame(later).expect("a frame");
        assert_eq!((frame.width, frame.height), (8, 6));

        // A created surface that is too large is ScreenTooLarge, and
        // the old picture still works afterwards.
        let huge = color_surface(8193, 4, 0, 0, 0);
        let surf_huge = surface(8193, 4, true, &huge);
        let error = screen.created(now, &surf_huge, &[]).expect_err("refused");
        assert_eq!(error, SpiceError::ScreenTooLarge);
        screen.invalidated(Rect { x: 4, y: 2, width: 2, height: 2 }, &surf_old)
            .expect("invalidate");
        let later = now + Duration::from_millis(200);
        assert_eq!(screen.next(later), Pace::Send);
        let frame = screen.take_frame(later).expect("a frame");
        assert_eq!((frame.width, frame.height), (8, 6));
    }

    /// Story 10.5, task 4c: on a still screen a place owes exactly one
    /// frame, and the pointer lands where the place said.
    #[test]
    fn place_pointer_on_a_still_screen_owes_one_frame() {
        let mut screen = Screen::new(30);
        let now = Instant::now();
        let later = now + Duration::from_millis(100);
        let after = later + Duration::from_millis(100);
        let bytes = color_surface(8, 6, 10, 20, 30);
        let surf = surface(8, 6, true, &bytes);
        screen.created(now, &surf, &[]).expect("create");
        screen.marked(true);
        screen.invalidated(full(8, 6), &surf).expect("invalidate");
        assert_eq!(screen.next(now), Pace::Send);
        screen.take_frame(now).expect("a frame");
        // The screen is still: nothing is owed.
        assert_eq!(screen.next(now), Pace::Idle);
        // A shape alone makes a frame owed after the interval; send it
        // so the screen is still again before the place.
        screen.change_pointer(|p| p.set_shape(2, 2, 0, 0, false, &[255; 16]));
        assert_eq!(screen.next(later), Pace::Send);
        screen.take_frame(later).expect("a frame");
        assert_eq!(screen.next(later), Pace::Idle);
        // The place alone owes the next frame, which goes out once the
        // interval has passed, and the pointer lands where the place
        // said.
        screen.place_pointer(3, 2);
        assert_eq!(screen.next(after), Pace::Send);
        let frame = screen.take_frame(after).expect("a frame");
        assert_eq!(at(&frame, 3, 2), [255, 255, 255, 255]);
        assert_eq!(at(&frame, 4, 3), [255, 255, 255, 255]);
        // The frame went out: still again, and a place at the same
        // position owes nothing.
        assert_eq!(screen.next(after), Pace::Idle);
        screen.place_pointer(3, 2);
        assert_eq!(screen.next(after), Pace::Idle);
    }
}