//! The kept screen picture of a SPICE session (plan tasks 1a, 1b: P2, P7,
//! P8, P9).
//!
//! A SPICE server sends invalidate rectangles in the surface's own pixel
//! format; [`Picture::update`] converts the clipped part into the RGBA8
//! buffer the pipeline shows. A surface can hold several monitors side by
//! side; [`Picture::set_monitors`] picks the shown area (P8) and
//! [`Picture::shown_rgba`] hands out its pixels. Every size and length the
//! server sends is checked before it is used to index or slice: a bad value
//! is an error, never a panic (release builds abort on panic).

/// The largest accepted side of a screen, in pixels (plan P9).
pub(crate) const MAX_SIDE: u32 = 8192;
/// The largest accepted pixel count of a screen (plan P9).
pub(crate) const MAX_PIXELS: u64 = 8_294_400;

/// The pixel format of a SPICE display surface (plan P7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceFormat {
    /// 32-bit `B G R x` in memory; the fourth byte is padding.
    Xrgb8888,
    /// 32-bit `B G R A` in memory; the alpha byte is ignored.
    Argb8888,
    /// 16-bit `0RRRRRGGGGGBBBBB` in memory.
    Rgb555,
    /// 16-bit `RRRRRGGGGGGBBBBB` in memory.
    Rgb565,
}

impl SurfaceFormat {
    /// Bytes one surface pixel occupies in memory.
    pub fn bytes_per_pixel(&self) -> usize {
        match self {
            SurfaceFormat::Xrgb8888 | SurfaceFormat::Argb8888 => 4,
            SurfaceFormat::Rgb555 | SurfaceFormat::Rgb565 => 2,
        }
    }
}

/// A rectangle in surface coordinates. Coordinates and sizes may be
/// negative or so large that `x + width` overflows `i32`; they are always
/// handled in `i64` (plan P2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// One monitor of a SPICE server surface (plan P8).
///
/// A surface can hold several monitors side by side; only the entry with
/// `surface_id` 0 and the lowest `id` is shown. Coordinates and sizes are
/// surface pixels and are checked in u64 before they reach a `Rect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Monitor {
    /// Server-side monitor id; the lowest one wins.
    pub id: u32,
    /// The surface the monitor sits on; only surface 0 is shown.
    pub surface_id: u32,
    /// Left edge of the monitor in surface pixels.
    pub x: u32,
    /// Top edge of the monitor in surface pixels.
    pub y: u32,
    /// Width of the monitor in pixels.
    pub width: u32,
    /// Height of the monitor in pixels.
    pub height: u32,
}

/// Why a picture could not be made or updated.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PictureError {
    /// The screen is over [`MAX_SIDE`] a side or [`MAX_PIXELS`] pixels (P9).
    #[error("screen {width}x{height} is over {MAX_SIDE} a side or {MAX_PIXELS} pixels")]
    ScreenTooLarge { width: u32, height: u32 },
    /// The surface the server sent does not match what it claims (P7).
    #[error("bad surface: {0}")]
    BadSurface(&'static str),
}

/// Widen a 5-bit channel to 8 bits by bit repetition: `0b00001` becomes
/// `0b00001000`, `0b11111` becomes `0xff`.
fn widen5(v: u8) -> u8 {
    (v << 3) | (v >> 2)
}

/// Widen a 6-bit channel to 8 bits by bit repetition: `0b000001` becomes
/// `0b00000100`, `0b111111` becomes `0xff`.
fn widen6(v: u8) -> u8 {
    (v << 2) | (v >> 4)
}

/// The kept screen: tightly packed RGBA8, alpha 255, top row first.
#[derive(Debug, Clone)]
pub struct Picture {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    /// The part of the surface that is shown (plan P8). Always inside the
    /// picture; only [`Picture::set_shown`] writes it and keeps that
    /// invariant, which is what makes [`Picture::shown_rgba`] panic-free.
    shown: Rect,
}

impl Picture {
    /// A new black picture of `width` x `height` pixels.
    ///
    /// A zero side is [`PictureError::BadSurface`]; a side over [`MAX_SIDE`]
    /// or more than [`MAX_PIXELS`] pixels is [`PictureError::ScreenTooLarge`]
    /// (plan P9).
    pub fn new(width: u32, height: u32) -> Result<Self, PictureError> {
        if width == 0 || height == 0 {
            return Err(PictureError::BadSurface("a side is zero"));
        }
        if width > MAX_SIDE || height > MAX_SIDE {
            return Err(PictureError::ScreenTooLarge { width, height });
        }
        let pixels = u64::from(width) * u64::from(height);
        if pixels > MAX_PIXELS {
            return Err(PictureError::ScreenTooLarge { width, height });
        }
        // pixels is at most MAX_PIXELS here, so the byte count fits any usize.
        let mut rgba = vec![0u8; (pixels * 4) as usize];
        for pixel in rgba.chunks_exact_mut(4) {
            pixel[3] = 255; // black with alpha 255
        }
        Ok(Self {
            width,
            height,
            rgba,
            // The whole surface starts out shown. Both sides are at most
            // MAX_SIDE here, so the casts cannot fail.
            shown: Rect {
                x: 0,
                y: 0,
                width: width as i32,
                height: height as i32,
            },
        })
    }

    /// The picture width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The picture height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The tightly packed RGBA8 pixels, top row first, alpha 255.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// The part of the surface that is shown (plan P8); always inside the
    /// picture.
    pub fn shown(&self) -> Rect {
        self.shown
    }

    /// The rect covering the whole surface. Both sides are at most
    /// [`MAX_SIDE`], so the casts cannot fail.
    fn whole_surface(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: self.width as i32,
            height: self.height as i32,
        }
    }

    /// The one place `shown` is written. `rect` is kept only when it lies
    /// wholly inside the picture; anything else falls back to the whole
    /// surface. That invariant is what makes [`Picture::shown_rgba`] and the
    /// overlap check in [`Picture::update`] panic-free. Returns whether the
    /// shown area changed.
    fn set_shown(&mut self, rect: Rect) -> bool {
        // Every sum in i64: a caller could hand over values that overflow
        // i32 together.
        let inside = rect.width > 0
            && rect.height > 0
            && rect.x >= 0
            && rect.y >= 0
            && i64::from(rect.x) + i64::from(rect.width) <= i64::from(self.width)
            && i64::from(rect.y) + i64::from(rect.height) <= i64::from(self.height);
        let shown = if inside {
            rect
        } else {
            self.whole_surface()
        };
        if shown == self.shown {
            false
        } else {
            self.shown = shown;
            true
        }
    }

    /// The rect the given monitors ask to show, or the whole surface when no
    /// valid entry exists (plan P8).
    fn chosen_shown(&self, monitors: &[Monitor]) -> Rect {
        // Of the entries on surface 0, the lowest id wins; `min_by_key`
        // keeps the first entry on a tie.
        let Some(m) = monitors
            .iter()
            .filter(|m| m.surface_id == 0)
            .min_by_key(|m| m.id)
        else {
            return self.whole_surface();
        };
        if m.width == 0 || m.height == 0 {
            return self.whole_surface();
        }
        // The sums in u64: x + width can overflow u32 (plan P8).
        let right = u64::from(m.x) + u64::from(m.width);
        let bottom = u64::from(m.y) + u64::from(m.height);
        if right > u64::from(self.width) || bottom > u64::from(self.height) {
            return self.whole_surface();
        }
        // Every value is at most a surface side here (at most MAX_SIDE), so
        // the casts cannot fail.
        Rect {
            x: m.x as i32,
            y: m.y as i32,
            width: m.width as i32,
            height: m.height as i32,
        }
    }

    /// Show one monitor of the server surface (plan P8).
    ///
    /// Of the entries with `surface_id` 0, the one with the lowest `id` is
    /// shown when its width and height are above 0 and it lies wholly inside
    /// the surface (the sums are computed in u64); in every other case — no
    /// such entry included — the whole surface is shown. Returns whether the
    /// shown area changed.
    pub fn set_monitors(&mut self, monitors: &[Monitor]) -> bool {
        let shown = self.chosen_shown(monitors);
        self.set_shown(shown)
    }

    /// Show one monitor right after a new surface was created (plan P8).
    ///
    /// With 0 or 1 entries the whole surface is shown: an old monitor entry
    /// survives a resize, so a single entry can still describe the layout
    /// before the resize and must not be trusted. With 2 or more entries the
    /// list is fresh and this does the same as [`Picture::set_monitors`].
    /// Returns whether the shown area changed.
    pub fn set_monitors_after_create(&mut self, monitors: &[Monitor]) -> bool {
        if monitors.len() < 2 {
            self.set_shown(self.whole_surface())
        } else {
            self.set_monitors(monitors)
        }
    }

    /// Whether any pixel of the shown area is not black.
    pub fn has_content(&self) -> bool {
        let shown = self.shown;
        let stride = self.width as usize * 4;
        let left = shown.x as usize * 4;
        // `shown` is always inside the picture, as in `shown_rgba`.
        self.rgba
            .chunks_exact(stride)
            .skip(shown.y as usize)
            .take(shown.height as usize)
            .any(|row| {
                row[left..left + shown.width as usize * 4]
                    .chunks_exact(4)
                    .any(|pixel| pixel[..3] != [0, 0, 0])
            })
    }

    /// A tightly packed RGBA copy of the shown area (plan P8).
    ///
    /// When the whole surface is shown this is one plain copy of the buffer;
    /// otherwise the rows of the area are copied one by one. No panic is
    /// possible: `shown` is always inside the picture (kept by
    /// [`Picture::set_shown`]), so every slice below is inside `rgba`.
    pub fn shown_rgba(&self) -> Vec<u8> {
        let shown = self.shown;
        // `shown` is inside the picture, so these are all valid coordinates
        // and sizes here.
        let left = shown.x as usize;
        let top = shown.y as usize;
        let width = shown.width as usize;
        let height = shown.height as usize;
        if left == 0 && top == 0 && width == self.width as usize && height == self.height as usize
        {
            return self.rgba.clone();
        }
        let src_stride = self.width as usize * 4;
        let mut out = Vec::with_capacity(width * height * 4);
        for row in top..top + height {
            let start = row * src_stride + left * 4;
            // row < height and left + width <= width hold, so the slice is
            // inside the buffer.
            out.extend_from_slice(&self.rgba[start..start + width * 4]);
        }
        out
    }

    /// Convert one invalidation rectangle of a server surface into the
    /// picture (plan P2, P7, P8).
    ///
    /// `surface` is the whole surface, the same size as the picture, top row
    /// first; `stride` is the bytes per row (a 16-bit surface may carry a
    /// stride of `width * 4`, so every row start uses `stride`). `rect` may
    /// reach outside the picture and is clipped in `i64`; an empty or wholly
    /// outside result changes nothing and returns `Ok(false)`.
    ///
    /// The clipped rect is always converted into the buffer, but the result
    /// is `Ok(true)` only when it overlaps the shown area (plan P8): an
    /// invalidate wholly outside the shown area still lands its pixels, but
    /// the caller sends no frame for it.
    ///
    /// The surface is checked before any indexing: a stride shorter than one
    /// row, an overflowing `stride * height` or a buffer shorter than
    /// `stride * height` is [`PictureError::BadSurface`].
    pub fn update(
        &mut self,
        rect: Rect,
        format: SurfaceFormat,
        stride: usize,
        surface: &[u8],
    ) -> Result<bool, PictureError> {
        let width = self.width;
        let height = self.height;
        let bpp = format.bytes_per_pixel();

        // Check the surface before any indexing (plan, "Reading the surface").
        let row_bytes = (width as usize)
            .checked_mul(bpp)
            .ok_or(PictureError::BadSurface("row length overflows"))?;
        if stride < row_bytes {
            return Err(PictureError::BadSurface("stride is shorter than a row"));
        }
        let needed = stride
            .checked_mul(height as usize)
            .ok_or(PictureError::BadSurface("stride overflows"))?;
        if surface.len() < needed {
            return Err(PictureError::BadSurface("surface is shorter than stride * height"));
        }

        // Clip the rect to the picture in i64: x + width can overflow i32
        // and negative coordinates or sizes are possible (plan P2).
        let left = i64::from(rect.x).max(0);
        let top = i64::from(rect.y).max(0);
        let right = (i64::from(rect.x) + i64::from(rect.width)).min(i64::from(width));
        let bottom = (i64::from(rect.y) + i64::from(rect.height)).min(i64::from(height));
        if right <= left || bottom <= top {
            // Empty or wholly outside: nothing changes.
            return Ok(false);
        }
        // P8: does the clipped rect overlap the shown area? The pixels are
        // converted either way; only this decides the return value. `shown`
        // is inside the picture, so every term fits i64 without care.
        let shown = &self.shown;
        let touches_shown = left < i64::from(shown.x) + i64::from(shown.width)
            && top < i64::from(shown.y) + i64::from(shown.height)
            && right > i64::from(shown.x)
            && bottom > i64::from(shown.y);

        // Both pairs are within 0..=width and 0..=height here, so the casts
        // cannot fail.
        let left = left as usize;
        let top = top as usize;
        let right = right as usize;
        let bottom = bottom as usize;

        let columns = right - left;
        let dst_stride = width as usize * 4;
        // row < height and stride * height <= surface.len() hold, so every
        // slice below stays inside its buffer.
        for row in top..bottom {
            let src_start = row * stride + left * bpp;
            let src = &surface[src_start..src_start + columns * bpp];
            let dst_start = row * dst_stride + left * 4;
            let dst = &mut self.rgba[dst_start..dst_start + columns * 4];
            // The format match stays outside the pixel loop.
            match format {
                SurfaceFormat::Xrgb8888 | SurfaceFormat::Argb8888 => {
                    for (px, out) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                        out[0] = px[2]; // R
                        out[1] = px[1]; // G
                        out[2] = px[0]; // B
                        out[3] = 255; // the x or alpha byte is ignored
                    }
                }
                SurfaceFormat::Rgb555 => {
                    for (px, out) in src.chunks_exact(2).zip(dst.chunks_exact_mut(4)) {
                        let v = u16::from_le_bytes([px[0], px[1]]);
                        out[0] = widen5(((v >> 10) & 0x1f) as u8);
                        out[1] = widen5(((v >> 5) & 0x1f) as u8);
                        out[2] = widen5((v & 0x1f) as u8);
                        out[3] = 255;
                    }
                }
                SurfaceFormat::Rgb565 => {
                    for (px, out) in src.chunks_exact(2).zip(dst.chunks_exact_mut(4)) {
                        let v = u16::from_le_bytes([px[0], px[1]]);
                        out[0] = widen5(((v >> 11) & 0x1f) as u8);
                        out[1] = widen6(((v >> 5) & 0x3f) as u8);
                        out[2] = widen5((v & 0x1f) as u8);
                        out[3] = 255;
                    }
                }
            }
        }
        Ok(touches_shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A full-surface rect.
    fn full(width: u32, height: u32) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: width as i32,
            height: height as i32,
        }
    }

    /// A tightly packed surface of `width * height` pixels, given per pixel.
    fn packed<const B: usize>(pixels: &[[u8; B]]) -> Vec<u8> {
        let mut v = Vec::with_capacity(pixels.len() * B);
        for px in pixels {
            v.extend_from_slice(px);
        }
        v
    }

    fn pixel(p: &Picture, x: u32, y: u32) -> [u8; 4] {
        let i = (y * p.width() + x) as usize * 4;
        [p.rgba()[i], p.rgba()[i + 1], p.rgba()[i + 2], p.rgba()[i + 3]]
    }

    /// 32-bit pixels as they sit in memory: B, G, R, ignored.
    fn bgr(b: u8, g: u8, r: u8) -> [u8; 4] {
        [b, g, r, 0]
    }

    /// 16-bit pixels as they sit in memory, little-endian.
    fn rgb16(v: u16) -> [u8; 2] {
        v.to_le_bytes()
    }

    fn red() -> [u8; 4] {
        [255, 0, 0, 255]
    }
    fn green() -> [u8; 4] {
        [0, 255, 0, 255]
    }
    fn blue() -> [u8; 4] {
        [0, 0, 255, 255]
    }
    fn white() -> [u8; 4] {
        [255, 255, 255, 255]
    }

    // Build the 16-bit test values from the bit masks so the tests cannot
    // drift from the layout: 555 is 0RRRRRGGGGGBBBBB, 565 RRRRRGGGGGGBBBBB.
    // Full-scale channels give the pure primaries: widen5(31) and widen6(63)
    // are both 255 by bit repetition.
    const K555_R: u16 = 31 << 10;
    const K555_G: u16 = 31 << 5;
    const K555_B: u16 = 31;
    const K565_R: u16 = 31 << 11;
    const K565_G: u16 = 63 << 5;
    const K565_B: u16 = 31;

    /// One mid value per channel. `0x4A4D` reads as R=18, G=18, B=13 in
    /// 555 and R=9, G=18, B=13 in 565; bit repetition widens them to
    /// (148, 148, 107) and (74, 73, 107) — spelled out below so the test
    /// does not re-run the production widening.
    const MID555: u16 = 0x4A4D;
    const MID565: u16 = 0x4A4D;

    #[test]
    fn bytes_per_pixel() {
        assert_eq!(SurfaceFormat::Xrgb8888.bytes_per_pixel(), 4);
        assert_eq!(SurfaceFormat::Argb8888.bytes_per_pixel(), 4);
        assert_eq!(SurfaceFormat::Rgb555.bytes_per_pixel(), 2);
        assert_eq!(SurfaceFormat::Rgb565.bytes_per_pixel(), 2);
    }

    #[test]
    fn new_is_black_with_alpha() {
        let p = Picture::new(4, 3).unwrap();
        assert_eq!(p.width(), 4);
        assert_eq!(p.height(), 3);
        assert_eq!(p.rgba().len(), 4 * 3 * 4);
        for chunk in p.rgba().chunks_exact(4) {
            assert_eq!(chunk, [0, 0, 0, 255]);
        }
    }

    #[test]
    fn zero_side_is_bad_surface() {
        assert_eq!(
            Picture::new(0, 10).unwrap_err(),
            PictureError::BadSurface("a side is zero")
        );
        assert_eq!(
            Picture::new(10, 0).unwrap_err(),
            PictureError::BadSurface("a side is zero")
        );
    }

    #[test]
    fn size_limits() {
        // 8192 x 1012 is 8,290,304 pixels: within both limits.
        assert!(Picture::new(8192, 1012).is_ok());
        // One pixel over the side limit.
        assert_eq!(
            Picture::new(8193, 1).unwrap_err(),
            PictureError::ScreenTooLarge {
                width: 8193,
                height: 1
            }
        );
        // Sides fit, but 3840 x 2161 is 8,298,240 pixels: over the count.
        assert_eq!(
            Picture::new(3840, 2161).unwrap_err(),
            PictureError::ScreenTooLarge {
                width: 3840,
                height: 2161
            }
        );
    }

    #[test]
    fn formats_32bit_full_surface() {
        let pixels = [
            bgr(0, 0, 255),       // red
            bgr(255, 0, 0),       // blue
            bgr(0, 255, 0),       // green
            bgr(255, 255, 255),   // white
            bgr(64, 128, 192),    // mid
        ];
        let want = [red(), blue(), green(), white(), [192, 128, 64, 255]];
        let surface = packed(&pixels);
        for format in [SurfaceFormat::Xrgb8888, SurfaceFormat::Argb8888] {
            let mut p = Picture::new(5, 1).unwrap();
            assert!(p.update(full(5, 1), format, 5 * 4, &surface).unwrap());
            for (x, expected) in want.iter().enumerate() {
                assert_eq!(pixel(&p, x as u32, 0), *expected, "{format:?}");
            }
        }
    }

    #[test]
    fn format_32bit_ignores_alpha_byte() {
        // Same bytes, alpha byte set instead of zero: same result.
        let a = packed(&[bgr(10, 20, 30)]);
        let mut b = [0u8; 4];
        b.copy_from_slice(&a);
        b[3] = 255;
        let mut p1 = Picture::new(1, 1).unwrap();
        let mut p2 = Picture::new(1, 1).unwrap();
        assert!(p1.update(full(1, 1), SurfaceFormat::Xrgb8888, 4, &a).unwrap());
        assert!(p2.update(full(1, 1), SurfaceFormat::Argb8888, 4, &b).unwrap());
        assert_eq!(p1.rgba(), p2.rgba());
        assert_eq!(p1.rgba(), [30, 20, 10, 255]);
    }

    #[test]
    fn formats_16bit_full_surface() {
        // 555: red, green, blue, white (all bits), mid.
        let pixels_555 = [
            rgb16(K555_R),
            rgb16(K555_G),
            rgb16(K555_B),
            rgb16(0x7FFF),
            rgb16(MID555),
        ];
        let want_555 = [
            red(),
            green(),
            blue(),
            white(),
            [148, 148, 107, 255],
        ];
        // 565: red, green, blue, white (all bits), mid.
        let pixels_565 = [
            rgb16(K565_R),
            rgb16(K565_G),
            rgb16(K565_B),
            rgb16(0xFFFF),
            rgb16(MID565),
        ];
        let want_565 = [
            red(),
            green(),
            blue(),
            white(),
            [74, 73, 107, 255],
        ];

        let mut p = Picture::new(5, 1).unwrap();
        let surface = packed(&pixels_555);
        assert!(p.update(full(5, 1), SurfaceFormat::Rgb555, 5 * 2, &surface).unwrap());
        for (x, expected) in want_555.iter().enumerate() {
            assert_eq!(pixel(&p, x as u32, 0), *expected, "555");
        }

        let mut p = Picture::new(5, 1).unwrap();
        let surface = packed(&pixels_565);
        assert!(p.update(full(5, 1), SurfaceFormat::Rgb565, 5 * 2, &surface).unwrap());
        for (x, expected) in want_565.iter().enumerate() {
            assert_eq!(pixel(&p, x as u32, 0), *expected, "565");
        }
    }

    #[test]
    fn stride_larger_than_row() {
        // Two pixels per row, stride 12 for a 32-bit format: the second
        // pixel of each row sits at offset 4, the row gap is padding.
        let surface = [
            0, 0, 255, 0, 0, 255, 0, 0, 9, 9, 9, 9, // row 0: red, green + padding
            255, 0, 0, 0, 255, 255, 255, 0, 9, 9, 9, 9, // row 1: blue, white + padding
        ];
        let mut p = Picture::new(2, 2).unwrap();
        assert!(p
            .update(full(2, 2), SurfaceFormat::Xrgb8888, 12, &surface)
            .unwrap());
        assert_eq!(pixel(&p, 0, 0), red());
        assert_eq!(pixel(&p, 1, 0), green());
        assert_eq!(pixel(&p, 0, 1), blue());
        assert_eq!(pixel(&p, 1, 1), white());
    }

    #[test]
    fn stride_16bit_width_times_4() {
        // A 16-bit surface with a stride of width * 4 bytes, as SPICE
        // sends: two 2-pixel rows, each padded out to 8 bytes. A wrong row
        // start would read the 0xAA padding.
        let mut surface = vec![0xAA; 2 * 4 * 2];
        surface[0..2].copy_from_slice(&rgb16(K555_R)); // row 0, pixel 0
        surface[2..4].copy_from_slice(&rgb16(K555_G)); // row 0, pixel 1
        surface[8..10].copy_from_slice(&rgb16(K555_B)); // row 1, pixel 0
        surface[10..12].copy_from_slice(&rgb16(0x7FFF)); // row 1, pixel 1
        let mut p = Picture::new(2, 2).unwrap();
        assert!(p
            .update(full(2, 2), SurfaceFormat::Rgb555, 2 * 4, &surface)
            .unwrap());
        assert_eq!(pixel(&p, 0, 0), red());
        assert_eq!(pixel(&p, 1, 0), green());
        assert_eq!(pixel(&p, 0, 1), blue());
        assert_eq!(pixel(&p, 1, 1), white());
    }

    #[test]
    fn rect_inside_changes_only_itself() {
        // A 4x2 surface with one red pixel at (2,1); a 1x1 rect there must
        // change that pixel and nothing else.
        let mut surface = vec![0u8; 4 * 2 * 4];
        let i = 6 * 4; // row 1, column 2: (1 * 4 + 2) * 4
        surface[i..i + 4].copy_from_slice(&bgr(0, 0, 255));
        let mut p = Picture::new(4, 2).unwrap();
        let rect = Rect {
            x: 2,
            y: 1,
            width: 1,
            height: 1,
        };
        assert!(p.update(rect, SurfaceFormat::Xrgb8888, 4 * 4, &surface).unwrap());
        assert_eq!(pixel(&p, 2, 1), red());
        // Every other pixel is still the untouched black.
        for y in 0..2 {
            for x in 0..4 {
                if (x, y) != (2, 1) {
                    assert_eq!(pixel(&p, x, y), [0, 0, 0, 255], "({x},{y})");
                }
            }
        }
    }

    #[test]
    fn rect_partly_outside_all_four_sides() {
        // 6x6 picture; the surface is a grid of distinct colours so a
        // mis-clipped rect shows up as the wrong colour anywhere.
        let mut surface = vec![0u8; 6 * 6 * 4];
        for y in 0..6 {
            for x in 0..6 {
                let i = (y * 6 + x) * 4;
                surface[i..i + 4].copy_from_slice(&bgr(x as u8, y as u8, 0));
            }
        }
        let mut p = Picture::new(6, 6).unwrap();
        // A 6x4 rect hanging over the left edge (x = -2) and the top edge
        // (y = -1): the parts outside must not land.
        let rect = Rect {
            x: -2,
            y: -1,
            width: 6,
            height: 4,
        };
        assert!(p.update(rect, SurfaceFormat::Xrgb8888, 6 * 4, &surface).unwrap());
        // Rect columns -2..4 map to picture columns 0..4; rect rows -1..3
        // map to picture rows 0..3.
        for y in 0..3 {
            for x in 0..4 {
                assert_eq!(pixel(&p, x, y), [0, y as u8, x as u8, 255], "({x},{y})");
            }
        }
        // Outside the rect on every side: untouched black.
        assert_eq!(pixel(&p, 5, 0), [0, 0, 0, 255]);
        assert_eq!(pixel(&p, 0, 5), [0, 0, 0, 255]);
        assert_eq!(pixel(&p, 5, 5), [0, 0, 0, 255]);
        assert_eq!(pixel(&p, 4, 3), [0, 0, 0, 255]);
        assert_eq!(pixel(&p, 4, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn rect_partly_outside_right_and_bottom() {
        let mut surface = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let i = (y * 4 + x) * 4;
                surface[i..i + 4].copy_from_slice(&bgr(x as u8, y as u8, 0));
            }
        }
        let mut p = Picture::new(4, 4).unwrap();
        let rect = Rect {
            x: 2,
            y: 3,
            width: 4,
            height: 4,
        };
        assert!(p.update(rect, SurfaceFormat::Xrgb8888, 4 * 4, &surface).unwrap());
        assert_eq!(pixel(&p, 2, 3), [0, 3, 2, 255]);
        assert_eq!(pixel(&p, 3, 3), [0, 3, 3, 255]);
        // Rows and columns past the edge changed nothing.
        assert_eq!(pixel(&p, 0, 0), [0, 0, 0, 255]);
        assert_eq!(pixel(&p, 1, 2), [0, 0, 0, 255]);
    }

    #[test]
    fn rect_wholly_outside() {
        let mut p = Picture::new(4, 4).unwrap();
        let before = p.rgba().to_vec();
        let surface = vec![0xFF; 4 * 4 * 4];
        // Right of the picture.
        assert!(!p
            .update(
                Rect { x: 4, y: 0, width: 2, height: 2 },
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &surface,
            )
            .unwrap());
        // Below the picture.
        assert!(!p
            .update(
                Rect { x: 0, y: 4, width: 2, height: 2 },
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &surface,
            )
            .unwrap());
        // Entirely left of it.
        assert!(!p
            .update(
                Rect { x: -5, y: 0, width: 2, height: 2 },
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &surface,
            )
            .unwrap());
        // Touching an edge but zero wide.
        assert!(!p
            .update(
                Rect { x: 4, y: 0, width: 0, height: 2 },
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &surface,
            )
            .unwrap());
        assert_eq!(p.rgba(), before.as_slice());
    }

    #[test]
    fn rect_negative_size() {
        let mut p = Picture::new(4, 4).unwrap();
        let before = p.rgba().to_vec();
        let surface = vec![0xFF; 4 * 4 * 4];
        assert!(!p
            .update(
                Rect { x: 1, y: 1, width: -3, height: 2 },
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &surface,
            )
            .unwrap());
        assert!(!p
            .update(
                Rect { x: 1, y: 1, width: 2, height: -3 },
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &surface,
            )
            .unwrap());
        assert_eq!(p.rgba(), before.as_slice());
    }

    #[test]
    fn rect_i32_extremes() {
        let mut p = Picture::new(4, 4).unwrap();
        let before = p.rgba().to_vec();
        let surface = vec![0xFF; 4 * 4 * 4];
        // x + width overflows i32: handled in i64. The rect starts far past
        // the right edge, so nothing lands inside: Ok(false), not a panic.
        assert!(!p
            .update(
                Rect {
                    x: i32::MAX - 1,
                    y: 0,
                    width: i32::MAX,
                    height: 2,
                },
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &surface,
            )
            .unwrap());
        // Same for a rect at i32::MIN with a negative size.
        assert!(!p
            .update(
                Rect {
                    x: i32::MIN,
                    y: 0,
                    width: i32::MIN,
                    height: 2,
                },
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &surface,
            )
            .unwrap());
        assert_eq!(p.rgba(), before.as_slice());

        // A rect starting inside but reaching past i32::MAX still lands the
        // part inside the picture: the whole 4x4 is converted here.
        let mut surface2 = vec![0u8; 4 * 4 * 4];
        surface2[0..4].copy_from_slice(&bgr(0, 0, 255)); // red at (0,0)
        surface2[3 * 16..3 * 16 + 4].copy_from_slice(&bgr(255, 255, 0)); // yellow at (0,3)
        let mut p2 = Picture::new(4, 4).unwrap();
        assert!(p2
            .update(
                Rect {
                    x: 0,
                    y: 0,
                    width: i32::MAX,
                    height: i32::MAX,
                },
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &surface2,
            )
            .unwrap());
        assert_eq!(pixel(&p2, 0, 0), red());
        assert_eq!(pixel(&p2, 0, 3), [0, 255, 255, 255]);
        // The rest took the zero surface values.
        assert_eq!(pixel(&p2, 3, 3), [0, 0, 0, 255]);
    }

    #[test]
    fn short_buffer_is_bad_surface() {
        let mut p = Picture::new(4, 4).unwrap();
        // One byte short of stride * height.
        let err = p
            .update(
                full(4, 4),
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &[0u8; 4 * 4 * 4 - 1],
            )
            .unwrap_err();
        assert!(matches!(err, PictureError::BadSurface(_)));
        // Even an empty rect does not skip the check.
        let err = p
            .update(
                Rect { x: 9, y: 9, width: 1, height: 1 },
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &[],
            )
            .unwrap_err();
        assert!(matches!(err, PictureError::BadSurface(_)));
    }

    #[test]
    fn short_stride_is_bad_surface() {
        let mut p = Picture::new(4, 4).unwrap();
        // stride < width * 4 for a 32-bit format.
        let err = p
            .update(full(4, 4), SurfaceFormat::Xrgb8888, 4 * 4 - 1, &[0u8; 64])
            .unwrap_err();
        assert!(matches!(err, PictureError::BadSurface(_)));
        // A 16-bit format needs only width * 2, so the same stride is fine
        // there but one byte less is not.
        assert!(p
            .update(full(4, 4), SurfaceFormat::Rgb555, 4 * 2, &[0u8; 32])
            .unwrap());
        let err = p
            .update(full(4, 4), SurfaceFormat::Rgb555, 4 * 2 - 1, &[0u8; 32])
            .unwrap_err();
        assert!(matches!(err, PictureError::BadSurface(_)));
    }

    #[test]
    fn overflowing_stride_is_bad_surface() {
        let mut p = Picture::new(4, 4).unwrap();
        // stride * height overflows usize: caught by checked_mul before any
        // indexing.
        let huge = usize::MAX / 4 + 1;
        let err = p
            .update(full(4, 4), SurfaceFormat::Xrgb8888, huge, &[])
            .unwrap_err();
        assert!(matches!(err, PictureError::BadSurface(_)));
    }

    // --- plan task 1b: the shown area (P8) ---

    fn mon(id: u32, surface_id: u32, x: u32, y: u32, width: u32, height: u32) -> Monitor {
        Monitor {
            id,
            surface_id,
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn shown_starts_whole() {
        let p = Picture::new(4, 3).unwrap();
        assert_eq!(p.shown(), Rect { x: 0, y: 0, width: 4, height: 3 });
        // The whole surface shown: shown_rgba is one plain copy.
        assert_eq!(p.shown_rgba(), p.rgba());
    }

    #[test]
    fn lowest_id_wins_whatever_the_order() {
        let a = mon(2, 0, 0, 0, 4, 3);
        let b = mon(1, 0, 1, 1, 2, 2);
        for list in [[a, b], [b, a]] {
            let mut p = Picture::new(4, 3).unwrap();
            assert!(p.set_monitors(&list));
            assert_eq!(p.shown(), Rect { x: 1, y: 1, width: 2, height: 2 });
        }
        // An entry that reaches exactly to the edge is still inside.
        let mut p = Picture::new(4, 3).unwrap();
        assert!(p.set_monitors(&[mon(0, 0, 2, 1, 2, 2)]));
        assert_eq!(p.shown(), Rect { x: 2, y: 1, width: 2, height: 2 });
    }

    #[test]
    fn entries_on_other_surfaces_are_ignored() {
        // A lower id on another surface does not win over a valid entry on
        // surface 0.
        let mut p = Picture::new(4, 3).unwrap();
        assert!(p.set_monitors(&[mon(0, 1, 0, 0, 4, 3), mon(5, 0, 1, 1, 2, 2)]));
        assert_eq!(p.shown(), Rect { x: 1, y: 1, width: 2, height: 2 });
        // No entry on surface 0 at all: the whole surface is shown.
        assert!(p.set_monitors(&[mon(0, 1, 0, 0, 4, 3)]));
        assert_eq!(p.shown(), Rect { x: 0, y: 0, width: 4, height: 3 });
    }

    #[test]
    fn invalid_entries_show_the_whole_surface() {
        // Every case resolves to the whole surface; the picture already
        // shows it, so each call also returns false.
        let cases: Vec<(&str, Vec<Monitor>)> = vec![
            ("empty list", vec![]),
            ("zero width", vec![mon(0, 0, 0, 0, 0, 3)]),
            ("zero height", vec![mon(0, 0, 0, 0, 4, 0)]),
            ("partly outside right", vec![mon(0, 0, 3, 0, 2, 3)]),
            ("partly outside bottom", vec![mon(0, 0, 0, 2, 4, 2)]),
            ("u32::MAX x", vec![mon(0, 0, u32::MAX, 0, 1, 1)]),
            ("u32::MAX width", vec![mon(0, 0, 0, 0, u32::MAX, 1)]),
            ("u32::MAX y", vec![mon(0, 0, 0, u32::MAX, 1, 1)]),
            ("u32::MAX height", vec![mon(0, 0, 0, 0, 1, u32::MAX)]),
        ];
        for (name, list) in cases {
            let mut p = Picture::new(4, 3).unwrap();
            assert!(!p.set_monitors(&list), "{name}");
            assert_eq!(p.shown(), Rect { x: 0, y: 0, width: 4, height: 3 }, "{name}");
        }
    }

    #[test]
    fn nothing_changed_returns_false() {
        let mut p = Picture::new(4, 3).unwrap();
        // Already showing the whole surface: an empty list changes nothing.
        assert!(!p.set_monitors(&[]));
        // The same entry again changes nothing, whatever its id.
        assert!(p.set_monitors(&[mon(0, 0, 1, 1, 2, 2)]));
        assert!(!p.set_monitors(&[mon(0, 0, 1, 1, 2, 2)]));
        assert!(!p.set_monitors(&[mon(7, 0, 1, 1, 2, 2)]));
        // After a create an empty list shows the whole surface: from the
        // non-whole area above that is a change ...
        assert!(p.set_monitors_after_create(&[]));
        assert_eq!(p.shown(), Rect { x: 0, y: 0, width: 4, height: 3 });
        // ... and from the whole surface it changes nothing.
        assert!(!p.set_monitors_after_create(&[]));
    }

    #[test]
    fn after_create_ignores_a_single_entry() {
        let mut p = Picture::new(4, 3).unwrap();
        // One entry can be the stale one that survived a resize: ignored,
        // the whole surface stays shown.
        assert!(!p.set_monitors_after_create(&[mon(0, 0, 1, 1, 2, 2)]));
        assert_eq!(p.shown(), Rect { x: 0, y: 0, width: 4, height: 3 });
        // Two entries: the list is fresh, the lowest id is shown.
        assert!(p.set_monitors_after_create(&[mon(2, 0, 0, 0, 4, 3), mon(1, 0, 1, 1, 2, 2)]));
        assert_eq!(p.shown(), Rect { x: 1, y: 1, width: 2, height: 2 });
    }

    #[test]
    fn update_outside_the_shown_area_still_lands() {
        // Show the left half only.
        let mut p = Picture::new(4, 2).unwrap();
        assert!(p.set_monitors(&[mon(0, 0, 0, 0, 2, 2)]));
        // A surface that is red on the left half, blue on the right half.
        let mut surface = vec![0u8; 4 * 2 * 4];
        for row in 0..2 {
            for (col, px) in [(0, bgr(0, 0, 255)), (1, bgr(0, 0, 255)), (2, bgr(255, 0, 0)), (3, bgr(255, 0, 0))] {
                let i = (row * 4 + col) * 4;
                surface[i..i + 4].copy_from_slice(&px);
            }
        }
        // An update wholly in the right half: no frame (Ok(false)) ...
        assert!(!p
            .update(
                Rect { x: 2, y: 0, width: 2, height: 2 },
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &surface,
            )
            .unwrap());
        // ... but the pixels are in the buffer ...
        assert_eq!(pixel(&p, 2, 0), blue());
        // ... and shown once the shown area covers them.
        assert!(p.set_monitors(&[mon(0, 0, 2, 0, 2, 2)]));
        let mut want = Vec::new();
        for _ in 0..4 {
            want.extend_from_slice(&blue());
        }
        assert_eq!(p.shown_rgba(), want);
    }

    #[test]
    fn update_touching_the_shown_edge_returns_true() {
        // Show the left half of a 4x2 picture.
        let mut p = Picture::new(4, 2).unwrap();
        assert!(p.set_monitors(&[mon(0, 0, 0, 0, 2, 2)]));
        let surface = vec![0u8; 4 * 2 * 4];
        // A rect straddling the shown edge: part inside, part outside.
        assert!(p
            .update(
                Rect { x: 1, y: 0, width: 2, height: 1 },
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &surface,
            )
            .unwrap());
        // A rect that only touches the boundary line of the shown area (it
        // starts exactly where the shown area ends) does not overlap it.
        assert!(!p
            .update(
                Rect { x: 2, y: 0, width: 1, height: 1 },
                SurfaceFormat::Xrgb8888,
                4 * 4,
                &surface,
            )
            .unwrap());
    }

    #[test]
    fn shown_rgba_copies_a_middle_area() {
        // A 4x3 grid of distinct pixels; show the 2x2 area at (1,1).
        let mut surface = vec![0u8; 4 * 3 * 4];
        for y in 0..3 {
            for x in 0..4 {
                let i = (y * 4 + x) * 4;
                surface[i..i + 4].copy_from_slice(&bgr(x as u8, y as u8, 0));
            }
        }
        let mut p = Picture::new(4, 3).unwrap();
        assert!(p.set_monitors(&[mon(0, 0, 1, 1, 2, 2)]));
        assert!(p
            .update(full(4, 3), SurfaceFormat::Xrgb8888, 4 * 4, &surface)
            .unwrap());
        // Rows (1,1) and (2,1), columns 1 and 2, tightly packed. The
        // surface pixel (x, y) is bgr(x, y, 0), so the RGBA conversion
        // gives (0, y, x, 255).
        let want: Vec<u8> = [((1, 1), [0, 1, 1, 255]), ((2, 1), [0, 1, 2, 255]), ((1, 2), [0, 2, 1, 255]), ((2, 2), [0, 2, 2, 255])]
            .iter()
            .flat_map(|(_, px)| px.iter().copied())
            .collect();
        assert_eq!(p.shown_rgba(), want);
        assert_eq!(p.shown_rgba().len(), 2 * 2 * 4);
    }
}
