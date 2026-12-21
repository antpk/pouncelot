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
