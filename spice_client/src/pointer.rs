//! The pointer of one SPICE session (plan task 1c, rows C1-C5).
//!
//! The server sends the pointer apart from the picture: a shape, moves,
//! hide and reset. [`Pointer`] keeps them and draws the pointer into a
//! copy of the shown area ([`Picture::shown_rgba`](crate::picture::Picture::shown_rgba));
//! the kept picture itself never holds the pointer. Every value the
//! server sends is checked before it is used: a refused shape keeps the
//! old one, and a pointer outside the shown area draws nothing.

use crate::picture::Rect;

/// The largest accepted side of a pointer shape, in pixels (plan C5).
pub(crate) const MAX_SIDE: i32 = 512;

/// One pointer shape the server sent: tightly packed RGBA, top row first.
#[derive(Debug, Clone)]
struct Shape {
    width: i32,
    height: i32,
    /// The pixel of the shape the position points at. `0..=width` and
    /// `0..=height`, so a hot spot on the last row or column is valid.
    hot_x: i32,
    hot_y: i32,
    /// Whether the server premultiplied the colours with the alpha (plan
    /// C5: alpha pointers are, the other types are not).
    premultiplied: bool,
    /// `width * height * 4` bytes.
    rgba: Vec<u8>,
}

/// The pointer of one session: the last shape, position and hidden flag
/// (plan C1-C5).
#[derive(Debug, Clone, Default)]
pub struct Pointer {
    shape: Option<Shape>,
    /// The hot spot in surface coordinates; `None` until the first move.
    /// The library drops the position that comes with a shape's first
    /// move report, so the pointer starts at the centre of the shown
    /// area (plan C1).
    position: Option<(i32, i32)>,
    /// Set by [`Pointer::hide`] (cursor-hide and cursor-reset alike);
    /// cleared by the next shape or move (plan C4).
    hidden: bool,
}

/// Round `value / 255` to the nearest integer, halves up.
fn round_div(value: u32) -> u32 {
    (value + 127) / 255
}

/// One channel of the pointer blend: `c` with alpha `a` over background
/// `d`, rounded and clamped to 255. The server can send a premultiplied
/// colour above its alpha; that clamps instead of wrapping.
fn blend_channel(c: u8, a: u8, d: u8, premultiplied: bool) -> u8 {
    let inv = 255 - u32::from(a);
    let value = if premultiplied {
        u32::from(c) + round_div(u32::from(d) * inv)
    } else {
        round_div(u32::from(c) * u32::from(a) + u32::from(d) * inv)
    };
    value.min(255) as u8
}

impl Pointer {
    /// Store the shape the server sent (plan C5).
    ///
    /// `rgba` is tightly packed RGBA, top row first. Refused — returns
    /// `false` and keeps everything as it was — when a side is outside
    /// `1..=512`, a hot spot lies outside `0..=width` or `0..=height`
    /// (equal to the side is valid), or `rgba` is shorter than
    /// `width * height * 4`. Otherwise the first `width * height * 4`
    /// bytes are stored, the pointer becomes visible again, and the
    /// result is `true`.
    pub fn set_shape(
        &mut self,
        width: i32,
        height: i32,
        hot_x: i32,
        hot_y: i32,
        premultiplied: bool,
        rgba: &[u8],
    ) -> bool {
        if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
            return false;
        }
        if hot_x < 0 || hot_x > width || hot_y < 0 || hot_y > height {
            return false;
        }
        // Both sides are at most 512 here, so the byte count fits usize.
        let len = width as usize * height as usize * 4;
        if rgba.len() < len {
            return false;
        }
        self.shape = Some(Shape {
            width,
            height,
            hot_x,
            hot_y,
            premultiplied,
            rgba: rgba[..len].to_vec(),
        });
        self.hidden = false;
        true
    }

    /// Store a move to the surface position `(x, y)` and make the pointer
    /// visible again (plan C1, C4). Returns `true` when the drawn result
    /// can differ: there is a shape and the position or the hidden flag
    /// changed.
    pub fn move_to(&mut self, x: i32, y: i32) -> bool {
        let changed = self.position != Some((x, y)) || self.hidden;
        self.position = Some((x, y));
        self.hidden = false;
        self.shape.is_some() && changed
    }

    /// Place the pointer at the surface position `(x, y)` the user's own
    /// pointer is at, without showing a hidden pointer again (story
    /// 10.5, task 4c, M4): the guest hid it, and only the next shape or
    /// move shows it. Returns `true` when the drawn result can differ:
    /// there is a shape, the pointer is not hidden and the position
    /// changed.
    pub fn place(&mut self, x: i32, y: i32) -> bool {
        let changed = self.position != Some((x, y));
        self.position = Some((x, y));
        self.shape.is_some() && !self.hidden && changed
    }

    /// Make a hidden pointer visible again where it is. Returns `true` when
    /// it was hidden and has a shape.
    pub fn show(&mut self) -> bool {
        let was_hidden = self.shape.is_some() && self.hidden;
        self.hidden = false;
        was_hidden
    }

    /// Hide the pointer; `cursor-hide` and `cursor-reset` both land here
    /// (plan C4). The shape and the position are kept, and the pointer
    /// stays hidden until the next shape or move. Returns `true` when the
    /// pointer was visible before.
    pub fn hide(&mut self) -> bool {
        let was_visible = self.shape.is_some() && !self.hidden;
        self.hidden = true;
        was_visible
    }

    /// Draw the pointer into `frame`, the tightly packed RGBA copy of the
    /// shown area (`Rect`, surface coordinates).
    ///
    /// Nothing is drawn when the pointer is hidden, has no shape, the
    /// shown area has no size, or `frame` is shorter than the shown area.
    /// The hot spot goes to the last position, or to the centre of the
    /// shown area when there was no move yet (plan C1); the shape is
    /// clipped to the shown area (plan C3) and blended over the frame,
    /// whose alpha bytes become 255.
    pub fn draw(&self, shown: Rect, frame: &mut [u8]) {
        let Some(shape) = self.shape.as_ref() else {
            return;
        };
        if self.hidden || shown.width <= 0 || shown.height <= 0 {
            return;
        }
        // Both sides are positive here, so the casts are safe and the
        // product fits u64.
        let needed = shown.width as u64 * shown.height as u64 * 4;
        if (frame.len() as u64) < needed {
            return;
        }

        // The hot spot sits at the last position, or at the centre of the
        // shown area when there was no move yet (plan C1).
        let (tip_x, tip_y) = match self.position {
            Some((x, y)) => (i64::from(x), i64::from(y)),
            None => (
                i64::from(shown.x) + i64::from(shown.width) / 2,
                i64::from(shown.y) + i64::from(shown.height) / 2,
            ),
        };
        let left = tip_x - i64::from(shape.hot_x);
        let top = tip_y - i64::from(shape.hot_y);
        // Clip the shape to the shown area in i64 (plan C3); every term
        // is at most i32::MAX in magnitude, so nothing overflows.
        let clip_l = left.max(i64::from(shown.x));
        let clip_t = top.max(i64::from(shown.y));
        let clip_r = (left + i64::from(shape.width))
            .min(i64::from(shown.x) + i64::from(shown.width));
        let clip_b = (top + i64::from(shape.height))
            .min(i64::from(shown.y) + i64::from(shown.height));
        if clip_r <= clip_l || clip_b <= clip_t {
            return;
        }

        let stride = shown.width as usize * 4;
        let shape_stride = shape.width as usize * 4;
        let cols = (clip_r - clip_l) as usize;
        // The first shape column of the clipped part and the first frame
        // column of it.
        let src_col = (clip_l - left) as usize * 4;
        let frame_x = (clip_l - i64::from(shown.x)) as usize;
        for sy in clip_t..clip_b {
            // shape_row < shape.height and frame_row < shown.height hold,
            // and the clipped columns lie inside both rects, so both
            // slices below stay inside their buffer.
            let src = (sy - top) as usize * shape_stride + src_col;
            let dst = (sy - i64::from(shown.y)) as usize * stride + frame_x * 4;
            for (px, out) in shape.rgba[src..src + cols * 4]
                .chunks_exact(4)
                .zip(frame[dst..dst + cols * 4].chunks_exact_mut(4))
            {
                let a = px[3];
                out[0] = blend_channel(px[0], a, out[0], shape.premultiplied);
                out[1] = blend_channel(px[1], a, out[1], shape.premultiplied);
                out[2] = blend_channel(px[2], a, out[2], shape.premultiplied);
                out[3] = 255;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE: Rect = Rect { x: 0, y: 0, width: 10, height: 10 };
    const BG: [u8; 4] = [7, 8, 9, 255];

    /// A frame of `BG`, `w * h` pixels, tightly packed.
    fn frame(w: i32, h: i32) -> Vec<u8> {
        BG.iter().copied().cycle().take((w * h * 4) as usize).collect()
    }

    /// Read one pixel of a frame at `(x, y)` inside `shown`.
    fn at(shown: Rect, frame: &[u8], x: i32, y: i32) -> [u8; 4] {
        let i = ((y - shown.y) * shown.width + (x - shown.x)) as usize * 4;
        [frame[i], frame[i + 1], frame[i + 2], frame[i + 3]]
    }

    /// A 2x2 opaque white shape with the hot spot at its top-left.
    fn white2x2() -> Vec<u8> {
        [255, 255, 255, 255].repeat(4)
    }

    /// A pointer with the 2x2 white shape and the hot spot at `(x, y)`.
    fn white_at(x: i32, y: i32) -> Pointer {
        let mut p = Pointer::default();
        assert!(p.set_shape(2, 2, 0, 0, false, &white2x2()));
        assert!(p.move_to(x, y));
        p
    }

    /// A 4x4 shape of distinct pixels, pixel `(col, row)` being
    /// `(col * 16, row * 16, 0, 255)`, hot spot at its top-left.
    fn grid4x4() -> Vec<u8> {
        let mut v = Vec::new();
        for row in 0..4 {
            for col in 0..4 {
                v.extend_from_slice(&[col as u8 * 16, row as u8 * 16, 0, 255]);
            }
        }
        v
    }

    fn grid_at(x: i32, y: i32) -> Pointer {
        let mut p = Pointer::default();
        assert!(p.set_shape(4, 4, 0, 0, false, &grid4x4()));
        assert!(p.move_to(x, y));
        p
    }

    /// Every frame pixel inside `(x0, y0)-(x1, y1)` of `shown` is `want`,
    /// every pixel outside is `BG`.
    #[allow(clippy::too_many_arguments)]
    fn check_region(
        ctx: &str,
        shown: Rect,
        frame: &[u8],
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        want: impl Fn(i32, i32) -> [u8; 4],
    ) {
        for y in shown.y..shown.y + shown.height {
            for x in shown.x..shown.x + shown.width {
                let got = at(shown, frame, x, y);
                if x0 <= x && x < x1 && y0 <= y && y < y1 {
                    assert_eq!(got, want(x, y), "{ctx} ({x},{y})");
                } else {
                    assert_eq!(got, BG, "{ctx} ({x},{y})");
                }
            }
        }
    }

    #[test]
    fn opaque_pixel_at_the_hot_spot() {
        // A 3x3 opaque red shape, hot spot in its centre, at (4, 3):
        // it covers surface (3,2)-(6,5).
        let mut p = Pointer::default();
        let red = [255, 0, 0, 255].repeat(9);
        assert!(p.set_shape(3, 3, 1, 1, false, &red));
        assert!(p.move_to(4, 3));
        let mut f = frame(10, 10);
        p.draw(WHOLE, &mut f);
        for y in 2..5 {
            for x in 3..6 {
                assert_eq!(at(WHOLE, &f, x, y), [255, 0, 0, 255], "({x},{y})");
            }
        }
        // Everything else is the untouched background.
        for y in 0..10 {
            for x in 0..10 {
                if !(3..6).contains(&x) || !(2..5).contains(&y) {
                    assert_eq!(at(WHOLE, &f, x, y), BG, "({x},{y})");
                }
            }
        }
    }

    #[test]
    fn centre_before_the_first_move() {
        // No move yet: the hot spot sits at the centre of the shown
        // area, (5, 3) for the whole 10x10.
        let mut p = Pointer::default();
        assert!(p.set_shape(2, 2, 0, 0, false, &white2x2()));
        let mut f = frame(10, 10);
        p.draw(WHOLE, &mut f);
        assert_eq!(at(WHOLE, &f, 5, 5), [255, 255, 255, 255]);
        assert_eq!(at(WHOLE, &f, 6, 6), [255, 255, 255, 255]);
        assert_eq!(at(WHOLE, &f, 4, 4), BG);

        // The centre follows the shown area even when it does not start
        // at 0,0: shown (100,200) 10x6, centre (105, 203).
        let shown = Rect { x: 100, y: 200, width: 10, height: 6 };
        let mut f = frame(10, 6);
        p.draw(shown, &mut f);
        assert_eq!(at(shown, &f, 105, 203), [255, 255, 255, 255]);
        assert_eq!(at(shown, &f, 104, 202), BG);
    }

    #[test]
    fn clipped_at_each_edge_and_corner() {
        // The 4x4 grid shape, hot spot top-left, hangs over one edge or
        // corner of the whole 10x10 shown area; only the part inside
        // lands, at the right shape pixels.
        let cases: Vec<(&str, i32, i32, i32, i32, i32, i32)> = vec![
            // name, x, y, frame x0, y0, x1, y1 (of the drawn part)
            ("left edge", -2, 5, 0, 5, 2, 9),
            ("right edge", 8, 5, 8, 5, 10, 9),
            ("top edge", 5, -2, 5, 0, 9, 2),
            ("bottom edge", 5, 8, 5, 8, 9, 10),
            ("top-left corner", -2, -1, 0, 0, 2, 3),
            ("bottom-right corner", 8, 8, 8, 8, 10, 10),
        ];
        for (name, x, y, x0, y0, x1, y1) in cases {
            let p = grid_at(x, y);
            let mut f = frame(10, 10);
            p.draw(WHOLE, &mut f);
            // The shape's top-left is at (x, y), so frame pixel (fx, fy)
            // shows shape pixel (fx - x, fy - y) = ((fx-x)*16, (fy-y)*16,
            // 0, 255).
            check_region(name, WHOLE, &f, x0, y0, x1, y1, |fx, fy| {
                [((fx - x) as u8) * 16, ((fy - y) as u8) * 16, 0, 255]
            });
        }
    }

    #[test]
    fn wholly_outside_and_i32_extremes_draw_nothing() {
        // Positions whose shape never reaches the shown 10x10 area, the
        // i32 extremes included: the sums stay in i64 and nothing lands.
        let cases: Vec<(&str, i32, i32)> = vec![
            ("right of the area", 100, 100),
            ("left of it", -100, 5),
            ("below it", 5, 100),
            ("i32::MIN both", i32::MIN, i32::MIN),
            ("i32::MAX both", i32::MAX, i32::MAX),
            ("i32::MAX x", i32::MAX, 5),
            ("i32::MIN y", 5, i32::MIN),
        ];
        for (name, x, y) in cases {
            let p = grid_at(x, y);
            let mut f = frame(10, 10);
            let before = f.clone();
            p.draw(WHOLE, &mut f);
            assert_eq!(f, before, "{name}");
        }
    }

    #[test]
    fn hidden_then_moved_or_shaped_again() {
        let mut p = white_at(3, 3);
        let mut f = frame(10, 10);
        p.draw(WHOLE, &mut f);
        assert_eq!(at(WHOLE, &f, 3, 3), [255, 255, 255, 255]);

        // Hide: nothing is drawn, the shape and position are kept.
        assert!(p.hide());
        let mut f = frame(10, 10);
        p.draw(WHOLE, &mut f);
        assert!(f.chunks_exact(4).all(|px| *px == BG));
        // A second hide changes nothing visible.
        assert!(!p.hide());

        // A move shows it again, at the new place.
        assert!(p.move_to(6, 6));
        let mut f = frame(10, 10);
        p.draw(WHOLE, &mut f);
        assert_eq!(at(WHOLE, &f, 6, 6), [255, 255, 255, 255]);
        assert_eq!(at(WHOLE, &f, 3, 3), BG);

        // Hide again, then a new shape shows it (at the kept position).
        assert!(p.hide());
        assert!(p.set_shape(2, 2, 0, 0, false, &white2x2()));
        let mut f = frame(10, 10);
        p.draw(WHOLE, &mut f);
        assert_eq!(at(WHOLE, &f, 6, 6), [255, 255, 255, 255]);
    }

    #[test]
    fn blend_modes_and_alphas() {
        // One grey pixel over a grey background, every alpha of interest,
        // in both blend modes. Straight: (c*a + d*(255-a) + 127) / 255;
        // premultiplied: c + (d*(255-a) + 127) / 255, clamped.
        let cases: Vec<(&str, bool, u8, u8, u8, u8)> = vec![
            // name, premultiplied, c, d, alpha, expected
            ("straight a=0", false, 200, 50, 0, 50),
            ("straight a=128", false, 200, 50, 128, 125),
            ("straight a=255", false, 200, 50, 255, 200),
            ("premult a=0", true, 200, 50, 0, 250),
            ("premult a=128", true, 200, 50, 128, 225),
            ("premult a=255", true, 200, 50, 255, 200),
            // Premultiplied colour above its alpha clamps instead of
            // wrapping (plan C5, "Reading the surface").
            ("premult c>a clamps", true, 200, 200, 100, 255),
            // Straight alpha 0 with a colour changes nothing.
            ("straight a=0 with colour", false, 255, 77, 0, 77),
        ];
        for (name, premultiplied, c, d, alpha, want) in cases {
            let mut p = Pointer::default();
            let rgba = vec![c, c, c, alpha];
            assert!(p.set_shape(1, 1, 0, 0, premultiplied, &rgba), "{name}");
            assert!(p.move_to(0, 0));
            let mut f = vec![d, d, d, 255];
            p.draw(Rect { x: 0, y: 0, width: 1, height: 1 }, &mut f);
            assert_eq!(f, vec![want, want, want, 255], "{name}");
        }
    }

    #[test]
    fn refused_shapes_keep_the_old_one() {
        let good = vec![1, 2, 3, 255]; // 1x1
        #[allow(clippy::type_complexity)]
        let cases: Vec<(&str, i32, i32, i32, i32, Vec<u8>)> = vec![
            ("zero width", 0, 1, 0, 0, vec![0; 4]),
            ("negative width", -1, 1, 0, 0, vec![0; 4]),
            ("zero height", 1, 0, 0, 0, vec![0; 4]),
            ("side over 512", 513, 1, 0, 0, vec![0; 513 * 4]),
            ("hot spot over width", 1, 1, 2, 0, vec![0; 4]),
            ("hot spot over height", 1, 1, 0, 2, vec![0; 4]),
            ("negative hot spot", 1, 1, -1, 0, vec![0; 4]),
            ("short rgba", 2, 2, 0, 0, vec![0; 15]),
            ("empty rgba", 1, 1, 0, 0, vec![]),
        ];
        for (name, w, h, hx, hy, rgba) in cases {
            let mut p = Pointer::default();
            assert!(p.set_shape(1, 1, 0, 0, false, &good), "{name}");
            assert!(p.move_to(0, 0));
            assert!(!p.set_shape(w, h, hx, hy, false, &rgba), "{name}");
            // The old shape and the position are still there and drawn.
            let mut f = frame(1, 1);
            p.draw(Rect { x: 0, y: 0, width: 1, height: 1 }, &mut f);
            assert_eq!(f, vec![1, 2, 3, 255], "{name}");
            // The position survived too: the same move changes nothing.
            assert!(!p.move_to(0, 0), "{name}");
        }
    }

    #[test]
    fn hot_spot_equal_to_the_size_is_accepted() {
        // Plan C5: a hot spot on the last row or column is valid. With
        // the hot spot at (4, 4) of the 4x4 grid and the position at
        // (2, 2), the shape hangs up-left of the position: its bottom
        // right quadrant lands on the whole 2x2 shown area.
        let mut p = Pointer::default();
        assert!(p.set_shape(4, 4, 4, 4, false, &grid4x4()));
        assert!(p.move_to(2, 2));
        let shown = Rect { x: 0, y: 0, width: 2, height: 2 };
        let mut f = frame(2, 2);
        p.draw(shown, &mut f);
        // Frame (x, y) shows shape pixel (x + 2, y + 2).
        assert_eq!(at(shown, &f, 0, 0), [32, 32, 0, 255]);
        assert_eq!(at(shown, &f, 1, 0), [48, 32, 0, 255]);
        assert_eq!(at(shown, &f, 0, 1), [32, 48, 0, 255]);
        assert_eq!(at(shown, &f, 1, 1), [48, 48, 0, 255]);
    }

    #[test]
    fn short_frame_is_left_alone() {
        let p = white_at(0, 0);
        let mut f = vec![0xAAu8; 3]; // one pixel short of the 2x2 shown area
        let before = f.clone();
        p.draw(WHOLE, &mut f);
        assert_eq!(f, before);
        // A zero-sized shown area draws nothing either.
        let mut f = frame(2, 2);
        let before = f.clone();
        p.draw(Rect { x: 0, y: 0, width: 0, height: 2 }, &mut f);
        p.draw(Rect { x: 0, y: 0, width: 2, height: -1 }, &mut f);
        assert_eq!(f, before);
    }

    #[test]
    fn move_and_place_return_values() {
        // Without a shape nothing can change on screen; the position is
        // still kept. With a shape: a move/place to a new position shows
        // it ... the same position again changes nothing ... a new
        // position does.
        for (name, move_or_place) in [
            ("move_to", Pointer::move_to as fn(&mut Pointer, i32, i32) -> bool),
            ("place", Pointer::place as fn(&mut Pointer, i32, i32) -> bool),
        ] {
            let mut p = Pointer::default();
            assert!(!move_or_place(&mut p, 5, 5), "{name}: no shape");
            assert!(p.set_shape(2, 2, 0, 0, false, &white2x2()), "{name}: the shape");
            assert!(move_or_place(&mut p, 6, 6), "{name}: a new position");
            assert!(!move_or_place(&mut p, 6, 6), "{name}: the same position");
            assert!(move_or_place(&mut p, 6, 5), "{name}: another new position");
        }
        // hide: true while visible, false once hidden; a move after a
        // hide shows it again, even at the same place.
        let mut p = Pointer::default();
        assert!(!p.hide(), "hide without a shape");
        assert!(p.set_shape(2, 2, 0, 0, false, &white2x2()));
        assert!(p.move_to(6, 5));
        assert!(p.hide());
        assert!(p.move_to(6, 5));
        assert!(p.hide());
        assert!(!p.hide());
    }

    #[test]
    fn place_keeps_a_hidden_pointer_hidden_until_show() {
        let mut p = white_at(3, 3);
        assert!(p.hide());
        // A place never shows a hidden pointer again: false, at a new
        // position, and nothing is drawn.
        assert!(!p.place(6, 6));
        let mut f = frame(10, 10);
        p.draw(WHOLE, &mut f);
        assert!(f.chunks_exact(4).all(|px| *px == BG));
        // Shown again, it is where the place put it.
        assert!(p.show());
        assert!(!p.show(), "already visible");
        let mut f = frame(10, 10);
        p.draw(WHOLE, &mut f);
        assert_eq!(at(WHOLE, &f, 6, 6), [255, 255, 255, 255]);
        assert!(p.hide());
        // The position was kept: the next shape shows it there.
        assert!(p.set_shape(2, 2, 0, 0, false, &white2x2()));
        let mut f = frame(10, 10);
        p.draw(WHOLE, &mut f);
        assert_eq!(at(WHOLE, &f, 6, 6), [255, 255, 255, 255]);
        assert_eq!(at(WHOLE, &f, 3, 3), BG);
    }
}