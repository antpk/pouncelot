//! The kept screen image of one VNC connection (story 9.2, ticket 5).
//!
//! The driver thread applies every server event — raw rectangles, copies,
//! resizes — to a single RGBA8 buffer. The capture thread only ever sees
//! copies handed out when something actually changed: "nothing is sent to
//! the pipeline while the screen has not changed". The buffer is the only
//! state shared with the driver, and the driver is its sole writer.
//!
//! Frames are tightly packed RGBA8, row-major, alpha always 255
//! (E09-REQ-21). VNC servers send 0 in the padding alpha byte, so every
//! alpha byte is overwritten with 255 on the way in.

use log::warn;
use vnc::Rect;

/// The kept screen image: RGBA8, tightly packed, row-major, alpha 255.
///
/// The driver thread is the only writer; [`ScreenImage::take_frame`] hands
/// out a copy only while the image is dirty.
#[derive(Debug)]
pub struct ScreenImage {
    width: u32,
    height: u32,
    /// `width * height * 4` bytes in RGBA order.
    data: Vec<u8>,
    dirty: bool,
}

impl ScreenImage {
    /// An empty (0x0) screen — sized by the first `SetResolution` event.
    pub fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            data: Vec::new(),
            dirty: false,
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Whether something changed since the last [`ScreenImage::take_frame`].
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Size the image (the `SetResolution` / `DesktopUpdate` path).
    ///
    /// A size change clears the image to opaque black and marks it dirty so
    /// the next frame shows the new geometry. The same size keeps the
    /// pixels — vnc-rs documents same-size `DesktopUpdate`s as
    /// pixel-preserving, and a re-announcement is not a picture change.
    pub fn set_size(&mut self, width: u32, height: u32) {
        if width == self.width && height == self.height {
            return;
        }
        self.width = width;
        self.height = height;
        let mut data = vec![0u8; (width as usize) * (height as usize) * 4];
        // Cleared screen: opaque black, alpha 255 (never 0).
        for pixel in data.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        self.data = data;
        self.dirty = true;
    }

    /// Apply one raw rectangle.
    ///
    /// `pixels` are `rect.width * rect.height * 4` bytes in the negotiated
    /// RGBA order; the alpha padding byte is overwritten with 255. A
    /// rectangle outside the current image is ignored — vnc-rs bounds-checks
    /// rectangles against its own screen before emitting them, this is
    /// defence in depth: an out-of-bounds rect must never panic (release
    /// builds abort on panic).
    pub fn apply_raw(&mut self, rect: Rect, pixels: &[u8]) {
        let expected = usize::from(rect.width) * usize::from(rect.height) * 4;
        if pixels.len() != expected {
            warn!(
                "VNC raw rectangle {}x{} carried {} pixel bytes, expected {} — ignored",
                rect.width, rect.height, pixels.len(), expected
            );
            return;
        }
        let rect_x = u32::from(rect.x);
        let rect_y = u32::from(rect.y);
        let rect_w = u32::from(rect.width);
        let rect_h = u32::from(rect.height);
        let Some((w, h)) =
            visible_size(rect_x, rect_y, rect_w, rect_h, self.width, self.height)
        else {
            warn!(
                "VNC raw rectangle {}x{}+{}+{} outside the {}x{} screen — ignored",
                rect.width, rect.height, rect.x, rect.y, self.width, self.height
            );
            return;
        };
        // Rectangle origins are u16, so only the right/bottom edge can be
        // clipped: the visible part starts at the rectangle's own origin.
        let src_stride = rect_w as usize * 4;
        let dst_stride = self.width as usize * 4;
        let row_bytes = w as usize * 4;
        for row in 0..h as usize {
            let src = row * src_stride;
            let dst = (rect_y as usize + row) * dst_stride + rect_x as usize * 4;
            self.data[dst..dst + row_bytes]
                .copy_from_slice(&pixels[src..src + row_bytes]);
        }
        self.force_alpha(rect_x, rect_y, w, h);
        self.dirty = true;
    }

    /// Apply one copy rectangle: the server copied `src` onto `dst` in its
    /// framebuffer; reproduce the same copy here.
    ///
    /// Overlapping rectangles are handled with snapshot (memmove)
    /// semantics — the deterministic choice mainstream VNC clients make;
    /// RFB does not define overlap behaviour. Rectangles that are not
    /// fully inside the current image, empty rectangles and mismatched
    /// rectangle sizes are ignored, never a panic.
    pub fn apply_copy(&mut self, dst: Rect, src: Rect) {
        let dst_x = u32::from(dst.x);
        let dst_y = u32::from(dst.y);
        let dst_w = u32::from(dst.width);
        let dst_h = u32::from(dst.height);
        let src_x = u32::from(src.x);
        let src_y = u32::from(src.y);
        let src_w = u32::from(src.width);
        let src_h = u32::from(src.height);
        // Defence in depth: vnc-rs bounds-checks both rectangles against
        // its own screen, and RFB's CopyRect carries one width/height for
        // the copy. This re-check keeps an out-of-bounds or mismatched
        // rectangle from ever panicking (release builds abort on panic).
        let fully_inside = |x: u32, y: u32, w: u32, h: u32| {
            w > 0
                && h > 0
                && x.saturating_add(w) <= self.width
                && y.saturating_add(h) <= self.height
        };
        if !fully_inside(dst_x, dst_y, dst_w, dst_h)
            || !fully_inside(src_x, src_y, src_w, src_h)
        {
            warn!(
                "VNC copy {}x{}+{}+{}<-{}x{}+{}+{} not fully inside the {}x{} screen — ignored",
                dst_w, dst_h, dst_x, dst_y, src_w, src_h, src_x, src_y,
                self.width, self.height
            );
            return;
        }
        if dst_w != src_w || dst_h != src_h {
            warn!(
                "VNC copy rectangles differ in size ({}x{} vs {}x{}) — ignored",
                dst_w, dst_h, src_w, src_h
            );
            return;
        }
        let (w, h) = (dst_w, dst_h);
        let stride = self.width as usize * 4;
        let row_bytes = w as usize * 4;
        if regions_overlap(dst_x, dst_y, w, h, src_x, src_y, w, h) {
            // Snapshot the source region first: an in-place row-by-row copy
            // would read bytes the copy itself just wrote.
            let mut snapshot = Vec::with_capacity(h as usize * row_bytes);
            for row in 0..h as usize {
                let start = (src_y as usize + row) * stride + src_x as usize * 4;
                snapshot.extend_from_slice(&self.data[start..start + row_bytes]);
            }
            for row in 0..h as usize {
                let start = (dst_y as usize + row) * stride + dst_x as usize * 4;
                let from = row * row_bytes;
                self.data[start..start + row_bytes]
                    .copy_from_slice(&snapshot[from..from + row_bytes]);
            }
        } else {
            // Disjoint regions: stage each row through a buffer — the
            // borrow checker cannot see that the two slices of `self.data`
            // are disjoint, and one buffer per copy keeps it allocation
            // light.
            let mut row_buf = vec![0u8; row_bytes];
            for row in 0..h as usize {
                let dst_start = (dst_y as usize + row) * stride + dst_x as usize * 4;
                let src_start = (src_y as usize + row) * stride + src_x as usize * 4;
                row_buf.copy_from_slice(&self.data[src_start..src_start + row_bytes]);
                self.data[dst_start..dst_start + row_bytes]
                    .copy_from_slice(&row_buf);
            }
        }
        self.force_alpha(dst_x, dst_y, w, h);
        self.dirty = true;
    }

    /// Hand out the image as a tightly packed RGBA8 copy — only while the
    /// image is dirty. Hands out the copy and clears the dirty flag; `None`
    /// when the screen is empty or unchanged since the last hand-out.
    pub fn take_frame(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        if !self.dirty || self.data.is_empty() {
            return None;
        }
        self.dirty = false;
        Some((self.width, self.height, self.data.clone()))
    }

    /// Overwrite the alpha byte of every pixel in `[x0, y0, w, h)` with 255
    /// (E09-REQ-21: alpha always 255; servers send 0 in the padding byte).
    fn force_alpha(&mut self, x0: u32, y0: u32, w: u32, h: u32) {
        let stride = self.width as usize * 4;
        let row_bytes = w as usize * 4;
        for row in y0 as usize..y0 as usize + h as usize {
            let start = row * stride + x0 as usize * 4;
            for pixel in self.data[start..start + row_bytes].chunks_exact_mut(4) {
                pixel[3] = 255;
            }
        }
    }
}

/// The visible size of the rectangle `[x, y, w, h)` inside a
/// `screen_w x screen_h` image. Rectangle origins are `u16`, so only the
/// right/bottom edge can be clipped. `None` when nothing is visible or the
/// rectangle is empty.
fn visible_size(
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    screen_w: u32,
    screen_h: u32,
) -> Option<(u32, u32)> {
    if w == 0 || h == 0 || screen_w == 0 || screen_h == 0 {
        return None;
    }
    let x1 = x.saturating_add(w).min(screen_w);
    let y1 = y.saturating_add(h).min(screen_h);
    if x >= x1 || y >= y1 {
        return None;
    }
    Some((x1 - x, y1 - y))
}

/// Whether two axis-aligned rectangles of the same size overlap.
fn regions_overlap(
    ax: u32,
    ay: u32,
    aw: u32,
    ah: u32,
    bx: u32,
    by: u32,
    bw: u32,
    bh: u32,
) -> bool {
    ax < bx.saturating_add(bw) && bx < ax.saturating_add(aw)
        && ay < by.saturating_add(bh) && by < ay.saturating_add(ah)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u16, y: u16, w: u16, h: u16) -> Rect {
        Rect {
            x,
            y,
            width: w,
            height: h,
        }
    }

    /// Fill a pixel buffer with a recognisable pattern; alpha deliberately
    /// 0, the way servers send the padding byte.
    fn pattern_pixels(count: usize) -> Vec<u8> {
        let mut pixels = Vec::with_capacity(count * 4);
        for i in 0..count {
            pixels.extend_from_slice(&[
                (i % 256) as u8,
                ((i * 7) % 256) as u8,
                ((i * 13) % 256) as u8,
                0, // padding alpha — must come out 255
            ]);
        }
        pixels
    }

    fn pixel_at(data: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        let start = (y * width + x) * 4;
        [data[start], data[start + 1], data[start + 2], data[start + 3]]
    }

    #[test]
    fn starts_empty_and_undirty() {
        let mut screen = ScreenImage::new();
        assert_eq!(screen.width(), 0);
        assert_eq!(screen.height(), 0);
        assert!(!screen.is_dirty());
        assert!(screen.take_frame().is_none());
    }

    #[test]
    fn set_size_clears_to_opaque_black_and_marks_dirty() {
        let mut screen = ScreenImage::new();
        screen.set_size(4, 3);
        assert_eq!(screen.width(), 4);
        assert_eq!(screen.height(), 3);
        assert!(screen.is_dirty());

        let (w, h, data) = screen.take_frame().expect("dirty screen hands out a frame");
        assert_eq!((w, h), (4, 3));
        assert_eq!(data.len(), 4 * 3 * 4);
        for px in data.chunks_exact(4) {
            assert_eq!(&px[..], &[0, 0, 0, 255]);
        }
        // Handing out the frame clears the dirty flag.
        assert!(!screen.is_dirty());
        assert!(screen.take_frame().is_none());
    }

    #[test]
    fn same_size_set_size_keeps_pixels_and_stays_clean() {
        let mut screen = ScreenImage::new();
        screen.set_size(4, 3);
        let (_, _, data) = screen.take_frame().unwrap();
        assert_eq!(data.len(), 48);

        // A re-announcement of the same size is not a picture change.
        screen.set_size(4, 3);
        assert!(!screen.is_dirty());
        assert!(screen.take_frame().is_none());
    }

    #[test]
    fn apply_raw_writes_pixels_with_alpha_255() {
        let mut screen = ScreenImage::new();
        screen.set_size(8, 8);
        // One 4x4 rectangle of known pixels at (2, 3).
        let pixels = pattern_pixels(16);
        screen.apply_raw(rect(2, 3, 4, 4), &pixels);
        assert!(screen.is_dirty());

        let (w, h, data) = screen.take_frame().unwrap();
        assert_eq!((w, h), (8, 8));
        for (i, expected) in pixels.chunks_exact(4).enumerate() {
            let (x, y) = (i % 4, i / 4);
            assert_eq!(
                pixel_at(&data, 8, 2 + x, 3 + y),
                [expected[0], expected[1], expected[2], 255]
            );
        }
        // Pixels outside the rectangle keep the cleared opaque-black fill.
        assert_eq!(pixel_at(&data, 8, 0, 0), [0, 0, 0, 255]);
        assert_eq!(pixel_at(&data, 8, 7, 7), [0, 0, 0, 255]);
    }

    #[test]
    fn first_picture_64x48_matches_server_pixels() {
        // Matrix row "First picture": 64x48 raw rectangle, bytes match the
        // server's pixels as RGBA with alpha 255.
        let mut screen = ScreenImage::new();
        screen.set_size(64, 48);
        let pixels = pattern_pixels(64 * 48);
        screen.apply_raw(rect(0, 0, 64, 48), &pixels);

        let (w, h, data) = screen.take_frame().unwrap();
        assert_eq!((w, h), (64, 48));
        assert_eq!(data.len(), 64 * 48 * 4);
        for (i, expected) in pixels.chunks_exact(4).enumerate() {
            assert_eq!(
                pixel_at(&data, 64, i % 64, i / 64),
                [expected[0], expected[1], expected[2], 255]
            );
        }
    }

    #[test]
    fn partial_change_leaves_the_rest_of_the_frame_alone() {
        // Matrix row "Partial change": one 8x8 rectangle changes; the rest
        // of the frame is untouched.
        let mut screen = ScreenImage::new();
        screen.set_size(64, 48);
        let first_pixels = pattern_pixels(64 * 48);
        screen.apply_raw(rect(0, 0, 64, 48), &first_pixels);
        let (_, _, first) = screen.take_frame().unwrap();

        // Change a single 8x8 rectangle inside it.
        let patch = pattern_pixels(64);
        screen.apply_raw(rect(16, 24, 8, 8), &patch);
        let (_, _, second) = screen.take_frame().unwrap();

        for y in 0..48 {
            for x in 0..64 {
                let inside = (16..24).contains(&x) && (24..32).contains(&y);
                let a = pixel_at(&first, 64, x, y);
                let b = pixel_at(&second, 64, x, y);
                if inside {
                    assert_ne!(a, b, "pixel ({x},{y}) should have changed");
                    assert_eq!(b[3], 255);
                } else {
                    assert_eq!(a, b, "pixel ({x},{y}) must be untouched");
                }
            }
        }
    }

    #[test]
    fn apply_raw_out_of_bounds_is_ignored_not_a_panic() {
        let mut screen = ScreenImage::new();
        screen.set_size(8, 8);
        // Consume the resize frame so "dirty" from here on means only what
        // this test applies.
        screen.take_frame();
        let pixels = pattern_pixels(16);
        // Entirely outside.
        screen.apply_raw(rect(8, 8, 4, 4), &pixels);
        assert!(!screen.is_dirty());
        // Partially outside (6+4 > 8): the visible part is the top-left
        // 2x2 of the rectangle — the first 2x2 pixels of the buffer.
        screen.apply_raw(rect(6, 6, 4, 4), &pixels);
        assert!(screen.is_dirty());
        let (_, _, data) = screen.take_frame().unwrap();
        assert_eq!(pixel_at(&data, 8, 6, 6), [pixels[0], pixels[1], pixels[2], 255]);
        // Rect-local (1,1) is pattern pixel 5 (row-major, 4 columns).
        assert_eq!(
            pixel_at(&data, 8, 7, 7),
            [pixels[5 * 4], pixels[5 * 4 + 1], pixels[5 * 4 + 2], 255]
        );
        assert_eq!(pixel_at(&data, 8, 0, 0), [0, 0, 0, 255]);
        // Wrong pixel-buffer length: ignored, screen stays as it was.
        screen.apply_raw(rect(0, 0, 4, 4), &[0u8; 10]);
        assert!(!screen.is_dirty());
    }

    #[test]
    fn apply_copy_moves_pixels_between_regions() {
        // Matrix row "CopyRect".
        let mut screen = ScreenImage::new();
        screen.set_size(16, 8);
        let left = pattern_pixels(64); // 8x8 at (0,0)
        screen.apply_raw(rect(0, 0, 8, 8), &left);
        screen.apply_copy(rect(8, 0, 8, 8), rect(0, 0, 8, 8));
        let (_, _, data) = screen.take_frame().unwrap();
        for y in 0..8 {
            for x in 0..8 {
                assert_eq!(
                    pixel_at(&data, 16, 8 + x, y),
                    pixel_at(&data, 16, x, y),
                    "copied pixel ({x},{y}) differs from the source"
                );
                assert_eq!(pixel_at(&data, 16, 8 + x, y)[3], 255);
            }
        }
    }

    #[test]
    fn apply_copy_with_overlap_uses_snapshot_semantics() {
        // A one-column-overlapping copy must not smear: the destination
        // region ends up holding the source region as it was before.
        let mut screen = ScreenImage::new();
        screen.set_size(8, 1);
        let pixels = pattern_pixels(8);
        screen.apply_raw(rect(0, 0, 8, 1), &pixels);
        // Copy columns 0..4 onto columns 1..5 (overlap at columns 1..4).
        screen.apply_copy(rect(1, 0, 4, 1), rect(0, 0, 4, 1));
        let (_, _, data) = screen.take_frame().unwrap();
        // Destination column i holds source column i from BEFORE the copy.
        for i in 0..4 {
            assert_eq!(
                pixel_at(&data, 8, 1 + i, 0),
                [pixels[i * 4], pixels[i * 4 + 1], pixels[i * 4 + 2], 255],
                "overlapping copy column {i} is wrong"
            );
        }
    }

    #[test]
    fn apply_copy_out_of_bounds_is_ignored_not_a_panic() {
        let mut screen = ScreenImage::new();
        screen.set_size(8, 8);
        let pixels = pattern_pixels(64);
        screen.apply_raw(rect(0, 0, 8, 8), &pixels);
        assert!(screen.take_frame().is_some());
        // Source outside the screen: ignored.
        screen.apply_copy(rect(0, 0, 4, 4), rect(8, 8, 4, 4));
        assert!(!screen.is_dirty());
        // Destination rectangle smaller than the source is rejected.
        screen.apply_copy(rect(0, 0, 2, 2), rect(0, 0, 4, 4));
        assert!(!screen.is_dirty());
        // The ignored copies left the image untouched: nothing new to
        // hand out.
        assert!(screen.take_frame().is_none());
    }

    #[test]
    fn resize_replaces_the_frame() {
        // Matrix row "Resize": server announces 32x24, next frame is 32x24.
        let mut screen = ScreenImage::new();
        screen.set_size(64, 48);
        let pixels = pattern_pixels(64 * 48);
        screen.apply_raw(rect(0, 0, 64, 48), &pixels);
        let (_, _, before) = screen.take_frame().unwrap();
        assert_eq!(before.len(), 64 * 48 * 4);

        screen.set_size(32, 24);
        let (w, h, after) = screen.take_frame().unwrap();
        assert_eq!((w, h), (32, 24));
        assert_eq!(after.len(), 32 * 24 * 4);
        for px in after.chunks_exact(4) {
            assert_eq!(&px[..], &[0, 0, 0, 255]);
        }
    }

    #[test]
    fn take_frame_only_hands_out_when_dirty() {
        let mut screen = ScreenImage::new();
        screen.set_size(4, 4);
        assert!(screen.take_frame().is_some());
        assert!(screen.take_frame().is_none());
        assert!(screen.take_frame().is_none());
        let pixels = pattern_pixels(4);
        screen.apply_raw(rect(0, 0, 2, 2), &pixels);
        assert!(screen.take_frame().is_some());
        assert!(screen.take_frame().is_none());
    }
}