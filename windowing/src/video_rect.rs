//! Where the video lies in the window, and which video pixel a window point is.

/// Contain-fit of a video in a window: `(scale, offset_x, offset_y)`, the
/// offsets being the width of the left bar and the height of the top bar.
/// `None` when any size is zero.
fn contain_fit(window_w: u32, window_h: u32, video_w: u32, video_h: u32) -> Option<(f64, f64, f64)> {
    if window_w == 0 || window_h == 0 || video_w == 0 || video_h == 0 {
        return None;
    }
    let (ww, wh) = (window_w as f64, window_h as f64);
    let (vw, vh) = (video_w as f64, video_h as f64);
    // The whole frame is visible; bars absorb the slack.
    let scale = (ww / vw).min(wh / vh);
    Some((scale, (ww - vw * scale) / 2.0, (wh - vh * scale) / 2.0))
}

/// Where to draw the video in the window: `(x, y, width, height)` in whole
/// window pixels, never outside the window. The same fit as
/// [`map_to_video_rect`], so a click lands where the picture shows it.
pub fn video_draw_rect(
    window_w: u32,
    window_h: u32,
    video_w: u32,
    video_h: u32,
) -> Option<(u32, u32, u32, u32)> {
    let (scale, offset_x, offset_y) = contain_fit(window_w, window_h, video_w, video_h)?;
    // Outwards to whole pixels: a bar thinner than a pixel disappears.
    let span = |offset: f64, length: f64, window: u32| {
        let start = (offset + 1e-6).floor() as u32;
        let end = ((offset + length - 1e-6).ceil() as u32).min(window);
        (start, end.saturating_sub(start).max(1))
    };
    let (x, w) = span(offset_x, video_w as f64 * scale, window_w);
    let (y, h) = span(offset_y, video_h as f64 * scale, window_h);
    Some((x, y, w, h))
}

/// Map a window point onto the letterboxed video rectangle.
///
/// The video is scaled with contain-fit (uniform scale, centered) inside the
/// window, leaving pillarbox or letterbox bars. Returns `(x, y, ref_w,
/// ref_h)` in video pixels — `x`/`y` relative to the video's top-left,
/// `ref_w`/`ref_h` the reference-frame size — or `None` when the point falls
/// outside the video area or the geometry is degenerate.
pub fn map_to_video_rect(
    window_w: u32,
    window_h: u32,
    video_w: u32,
    video_h: u32,
    x: f64,
    y: f64,
) -> Option<(i16, i16, i16, i16)> {
    let (scale, offset_x, offset_y) = contain_fit(window_w, window_h, video_w, video_h)?;
    let vw = video_w as f64;
    let vh = video_h as f64;

    let vx = (x - offset_x) / scale;
    let vy = (y - offset_y) / scale;

    if !(0.0..vw).contains(&vx) || !(0.0..vh).contains(&vy) {
        return None;
    }

    // video_w/video_h are u32 and fit the protocol's i16 reference frame in
    // practice; clamp defensively so a pathological size cannot wrap.
    let rx = video_w.min(i16::MAX as u32) as i16;
    let ry = video_h.min(i16::MAX as u32) as i16;
    Some((vx as i16, vy as i16, rx, ry))
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- video_draw_rect ---

    #[test]
    fn the_picture_is_drawn_with_bars_and_never_outside_the_window() {
        assert_eq!(video_draw_rect(1920, 1080, 1280, 720), Some((0, 0, 1920, 1080)));
        // 4:3 in 16:10: bars left and right. 16:9 in 16:10: top and bottom.
        assert_eq!(video_draw_rect(1280, 800, 1024, 768), Some((106, 0, 1068, 800)));
        assert_eq!(video_draw_rect(1280, 800, 1920, 1080), Some((0, 40, 1280, 720)));
        // A bar of a third of a pixel is no bar.
        assert_eq!(video_draw_rect(1366, 768, 1920, 1080), Some((0, 0, 1366, 768)));
        assert_eq!(video_draw_rect(0, 800, 1024, 768), None);
        assert_eq!(video_draw_rect(1280, 800, 1024, 0), None);
        for (ww, wh, vw, vh) in [(1, 1, 4000, 3), (1, 1000, 4000, 3), (1001, 777, 641, 479), (3, 5000, 7, 11)] {
            let (x, y, w, h) = video_draw_rect(ww, wh, vw, vh).expect("sizes are not zero");
            assert!(w > 0 && h > 0 && x + w <= ww && y + h <= wh, "{ww}x{wh} {vw}x{vh}: {x},{y} {w}x{h}");
        }
    }

    #[test]
    fn the_corners_of_the_drawn_picture_map_to_the_corners_of_the_video() {
        let (x, y, w, h) = video_draw_rect(1280, 800, 1024, 768).expect("sizes are not zero");
        let at = |px: u32, py: u32| map_to_video_rect(1280, 800, 1024, 768, px as f64, py as f64);
        assert_eq!(at(x + 1, y), Some((0, 0, 1024, 768)));
        assert_eq!(at(x + w - 1, y + h - 1), Some((1023, 767, 1024, 768)));
        assert_eq!(at(x - 1, y), None);
        assert_eq!(at(x + w, y), None);
    }

    // --- map_to_video_rect ---

    // map_to_video_rect(window_w, window_h, video_w, video_h, x, y): window
    // points map into video coordinates, or None outside the drawn picture.
    #[test]
    fn map_to_video_rect_table() {
        // (name, window w/h, video w/h, point x/y, expected)
        let rows: &[(&str, u32, u32, u32, u32, f64, f64, Option<(i16, i16, i16, i16)>)] = &[
            // Window == video: no bars, scale 1.
            ("exact fit", 1920, 1080, 1920, 1080, 100.0, 50.0, Some((100, 50, 1920, 1080))),
            // Corner points.
            ("exact fit, top-left corner", 1920, 1080, 1920, 1080, 0.0, 0.0, Some((0, 0, 1920, 1080))),
            ("exact fit, bottom-right corner", 1920, 1080, 1920, 1080, 1919.0, 1079.0, Some((1919, 1079, 1920, 1080))),
            // Outside on both axes.
            ("exact fit, x outside", 1920, 1080, 1920, 1080, 1920.0, 500.0, None),
            ("exact fit, y outside", 1920, 1080, 1920, 1080, 500.0, 1080.0, None),
            // 800x900 window, 800x400 video: scale = min(800/800, 900/400) =
            // min(1, 2.25) = 1 -> display 800x400, vertical bars of
            // (900-400)/2 = 250 top and bottom.
            // Point at top edge of video, horizontally centred -> (400, 0).
            ("letterbox, top edge of video", 800, 900, 800, 400, 400.0, 250.0, Some((400, 0, 800, 400))),
            // Point in the top bar -> None.
            ("letterbox, top bar", 800, 900, 800, 400, 400.0, 100.0, None),
            // Point in the bottom bar -> None.
            ("letterbox, bottom bar", 800, 900, 800, 400, 400.0, 800.0, None),
            // Middle of video.
            ("letterbox, middle", 800, 900, 800, 400, 400.0, 450.0, Some((400, 200, 800, 400))),
            // 1600x400 window, 800x400 video: scale = min(2, 1) = 1 ->
            // display 800x400 centered, horizontal bars of 400 each side.
            // Point at left edge of video, vertically centred -> (0, 200).
            ("pillarbox, left edge of video", 1600, 400, 800, 400, 400.0, 200.0, Some((0, 200, 800, 400))),
            ("pillarbox, left bar", 1600, 400, 800, 400, 100.0, 200.0, None),
            ("pillarbox, right bar", 1600, 400, 800, 400, 1500.0, 200.0, None),
            ("pillarbox, middle", 1600, 400, 800, 400, 800.0, 200.0, Some((400, 200, 800, 400))),
            // 1920x1080 window, 960x540 video: scale = min(2, 2) = 2 ->
            // display 1920x1080 fills window. Video point (100, 50) ->
            // window (200, 100).
            ("upscaled video", 1920, 1080, 960, 540, 200.0, 100.0, Some((100, 50, 960, 540))),
            // Downscale: 3840x2160 window, 1920x1080 video, scale 2.
            ("downscaled video", 3840, 2160, 1920, 1080, 100.0, 50.0, Some((50, 25, 1920, 1080))),
        ];
        for (name, ww, wh, vw, vh, x, y, expected) in rows {
            assert_eq!(
                map_to_video_rect(*ww, *wh, *vw, *vh, *x, *y),
                *expected,
                "{name}"
            );
        }
    }

    #[test]
    fn degenerate_geometry_returns_none() {
        assert_eq!(map_to_video_rect(0, 100, 100, 100, 10.0, 10.0), None);
        assert_eq!(map_to_video_rect(100, 0, 100, 100, 10.0, 10.0), None);
        assert_eq!(map_to_video_rect(100, 100, 0, 100, 10.0, 10.0), None);
        assert_eq!(map_to_video_rect(100, 100, 100, 0, 10.0, 10.0), None);
    }

    #[test]
    fn points_just_outside_return_none() {
        // Exact fit 100x100: x = -1 and x = 100 are outside.
        assert_eq!(map_to_video_rect(100, 100, 100, 100, -1.0, 50.0), None);
        assert_eq!(map_to_video_rect(100, 100, 100, 100, 100.0, 50.0), None);
        assert_eq!(map_to_video_rect(100, 100, 100, 100, 50.0, -1.0), None);
        assert_eq!(map_to_video_rect(100, 100, 100, 100, 50.0, 100.0), None);
        // Just inside.
        assert_eq!(map_to_video_rect(100, 100, 100, 100, 99.0, 99.0), Some((99, 99, 100, 100)));
    }

}
