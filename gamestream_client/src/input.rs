//! Thin FFI wrapper around the moonlight-common-c input stream, plus the pure
//! translation helpers used by the GameStream input sink.
//!
//! All `LiSend*` functions enqueue into the library's internal bounded queue
//! and never block on the network, so they are safe to call from the winit
//! event-loop thread. When no session is live every call returns `-2`
//! (`NotInitialized`); when the queue is full they return `2`
//! (`LBQ_BOUND_EXCEEDED`). Callers decide how to treat those — the sink maps
//! them onto `SinkError` semantics.
//!
//! The pure functions ([`map_to_video_rect`], [`hid_mod_byte_to_moonlight`],
//! [`button_mask_bit_to_protocol`], [`wheel_to_protocol`],
//! [`translate_mouse_report`]) have no FFI dependency and are unit tested
//! without a session.

/// Errors returned by the `LiSend*` FFI layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamInputError {
    /// No streaming session is live (`-2`). Retrying later may succeed once a
    /// session is established; nothing was enqueued.
    NotInitialized,
    /// The internal bounded queue is full (`2`, `LBQ_BOUND_EXCEEDED`). The
    /// event should be retried; duplicates are harmless for idempotent
    /// events (key/button state).
    QueueFull,
    /// Any other non-zero return (`-1` allocation failure, `-3` bad action,
    /// or unexpected). Treated as a transient failure.
    Failed(i32),
}

/// Maps a raw `LiSend*` return code onto [`StreamInputError`].
fn check(rc: i32) -> Result<(), StreamInputError> {
    match rc {
        0 => Ok(()),
        -2 => Err(StreamInputError::NotInitialized),
        2 => Err(StreamInputError::QueueFull),
        other => Err(StreamInputError::Failed(other)),
    }
}

/// Stateful wrapper around the global moonlight input queue.
///
/// The queue is a process-global singleton inside moonlight-common-c, so this
/// type holds no channel handle; every clone/method talks to the same queue.
#[derive(Debug, Clone, Copy, Default)]
pub struct StreamInput;

impl StreamInput {
    /// Send a keyboard event.
    ///
    /// * `key_code` — virtual-key code ORed with `0x8000` (see
    ///   [`crate::keymap::wire_key_code`]).
    /// * `action` — `KEY_ACTION_DOWN` (3) or `KEY_ACTION_UP` (4).
    /// * `modifiers` — `MODIFIER_*` bitmask.
    pub fn keyboard_event(&self, key_code: i16, action: i8, modifiers: i8) -> Result<(), StreamInputError> {
        let rc = unsafe { moonlight_sys::LiSendKeyboardEvent(key_code, action, modifiers) };
        check(rc)
    }

    /// Send a relative mouse move (`delta_x`, `delta_y` in pixels).
    pub fn mouse_move(&self, delta_x: i16, delta_y: i16) -> Result<(), StreamInputError> {
        let rc = unsafe { moonlight_sys::LiSendMouseMoveEvent(delta_x, delta_y) };
        check(rc)
    }

    /// Send an absolute mouse position in the reference frame
    /// (`reference_width` x `reference_height`).
    pub fn mouse_position(&self, x: i16, y: i16, reference_width: i16, reference_height: i16) -> Result<(), StreamInputError> {
        let rc = unsafe {
            moonlight_sys::LiSendMousePositionEvent(x, y, reference_width, reference_height)
        };
        check(rc)
    }

    /// Send a mouse button press (`BUTTON_ACTION_PRESS`) or release
    /// (`BUTTON_ACTION_RELEASE`) for the given protocol button.
    pub fn mouse_button(&self, action: i8, button: i32) -> Result<(), StreamInputError> {
        let rc = unsafe { moonlight_sys::LiSendMouseButtonEvent(action, button) };
        check(rc)
    }

    /// Send a high-resolution vertical scroll (`scroll_amount` in protocol
    /// units; 120 per line notch).
    pub fn high_res_scroll(&self, scroll_amount: i16) -> Result<(), StreamInputError> {
        let rc = unsafe { moonlight_sys::LiSendHighResScrollEvent(scroll_amount) };
        check(rc)
    }

    /// Send a high-resolution horizontal scroll.
    pub fn high_res_hscroll(&self, scroll_amount: i16) -> Result<(), StreamInputError> {
        let rc = unsafe { moonlight_sys::LiSendHighResHScrollEvent(scroll_amount) };
        check(rc)
    }
}

// --- Protocol constants (mirrored from Limelight.h; moonlight_sys exposes the
// same values as u32 consts). ---

/// `KEY_ACTION_DOWN` from Limelight.h.
pub const KEY_ACTION_DOWN: i8 = 3;
/// `KEY_ACTION_UP` from Limelight.h.
pub const KEY_ACTION_UP: i8 = 4;
/// `MODIFIER_SHIFT` from Limelight.h.
pub const MODIFIER_SHIFT: i8 = 1;
/// `MODIFIER_CTRL` from Limelight.h.
pub const MODIFIER_CTRL: i8 = 2;
/// `MODIFIER_ALT` from Limelight.h.
pub const MODIFIER_ALT: i8 = 4;
/// `MODIFIER_META` from Limelight.h.
pub const MODIFIER_META: i8 = 8;
/// `BUTTON_ACTION_PRESS` from Limelight.h.
pub const BUTTON_ACTION_PRESS: i8 = 7;
/// `BUTTON_ACTION_RELEASE` from Limelight.h.
pub const BUTTON_ACTION_RELEASE: i8 = 8;
/// `BUTTON_LEFT` from Limelight.h.
pub const BUTTON_LEFT: i32 = 1;
/// `BUTTON_MIDDLE` from Limelight.h.
pub const BUTTON_MIDDLE: i32 = 2;
/// `BUTTON_RIGHT` from Limelight.h.
pub const BUTTON_RIGHT: i32 = 3;

/// CH9329 mouse-report button mask bits (bit0 = left, bit1 = right,
/// bit2 = middle), matching `send_mouse_report`'s `buttons` argument.
pub const MASK_BIT_LEFT: u8 = 0x01;
/// CH9329 right-button mask bit.
pub const MASK_BIT_RIGHT: u8 = 0x02;
/// CH9329 middle-button mask bit.
pub const MASK_BIT_MIDDLE: u8 = 0x04;
/// Mask of all recognized mouse buttons.
pub const MASK_ALL_BUTTONS: u8 = 0x07;

/// Protocol units per CH9329 wheel unit. CH9329 reports 4 units per line
/// notch; the GameStream protocol uses 120 per notch, hence 30 per unit.
const WHEEL_UNITS_PER_CH9329_UNIT: i16 = 30;

/// A single decoded action from a CH9329-style mouse report, in the order it
/// should be forwarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    /// Release the given protocol button.
    ButtonRelease(i32),
    /// Press the given protocol button.
    ButtonPress(i32),
    /// Relative move by `(dx, dy)` pixels.
    Move(i16, i16),
    /// Vertical scroll of `amount` protocol units.
    Scroll(i16),
}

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

/// Convert a HID modifier byte (layout bit0 = ctrl, bit1 = shift, bit2 = alt,
/// bit3 = logo) to the moonlight `MODIFIER_*` bitmask.
pub fn hid_mod_byte_to_moonlight(hid: u8) -> i8 {
    let mut mods = 0i8;
    if hid & 0x02 != 0 {
        mods |= MODIFIER_SHIFT;
    }
    if hid & 0x01 != 0 {
        mods |= MODIFIER_CTRL;
    }
    if hid & 0x04 != 0 {
        mods |= MODIFIER_ALT;
    }
    if hid & 0x08 != 0 {
        mods |= MODIFIER_META;
    }
    mods
}

/// Convert a CH9329 mouse-report button mask bit to the protocol button id.
///
/// Returns `None` for bits outside the three recognized buttons.
pub fn button_mask_bit_to_protocol(bit: u8) -> Option<i32> {
    match bit {
        MASK_BIT_LEFT => Some(BUTTON_LEFT),
        MASK_BIT_RIGHT => Some(BUTTON_RIGHT),
        MASK_BIT_MIDDLE => Some(BUTTON_MIDDLE),
        _ => None,
    }
}

/// Convert a CH9329 wheel delta (4 units per line notch) to protocol scroll
/// units (120 per line notch).
pub fn wheel_to_protocol(wheel: i8) -> i16 {
    wheel as i16 * WHEEL_UNITS_PER_CH9329_UNIT
}

/// Translate one CH9329-style mouse report into the ordered list of
/// GameStream actions to send.
///
/// * Button edges are computed against `prev_mask` (the last mask this sink
///   delivered): cleared bits become releases, set bits become presses. Only
///   the three recognized bits ([`MASK_ALL_BUTTONS`]) are tracked.
/// * A move is emitted only when there is a non-zero delta and absolute
///   positioning is not already driving the cursor (`absolute_active`);
///   otherwise the absolute path owns the cursor and a relative move would
///   double-apply it.
/// * A non-zero wheel becomes a high-resolution scroll.
///
/// Order: releases, presses, move, scroll.
pub fn translate_mouse_report(
    prev_mask: u8,
    buttons: u8,
    dx: i8,
    dy: i8,
    wheel: i8,
    absolute_active: bool,
) -> Vec<MouseAction> {
    let prev = prev_mask & MASK_ALL_BUTTONS;
    let next = buttons & MASK_ALL_BUTTONS;
    let mut actions = Vec::with_capacity(4);

    // Releases first so a swap (e.g. left -> right) does not briefly hold
    // both buttons on the host.
    let released = prev & !next;
    for bit in [MASK_BIT_LEFT, MASK_BIT_RIGHT, MASK_BIT_MIDDLE] {
        if released & bit != 0 {
            if let Some(button) = button_mask_bit_to_protocol(bit) {
                actions.push(MouseAction::ButtonRelease(button));
            }
        }
    }

    let pressed = next & !prev;
    for bit in [MASK_BIT_LEFT, MASK_BIT_RIGHT, MASK_BIT_MIDDLE] {
        if pressed & bit != 0 {
            if let Some(button) = button_mask_bit_to_protocol(bit) {
                actions.push(MouseAction::ButtonPress(button));
            }
        }
    }

    if (dx != 0 || dy != 0) && !absolute_active {
        actions.push(MouseAction::Move(dx as i16, dy as i16));
    }

    if wheel != 0 {
        actions.push(MouseAction::Scroll(wheel_to_protocol(wheel)));
    }

    actions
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

    #[test]
    fn exact_fit_maps_identity() {
        // Window == video: no bars, scale 1.
        let got = map_to_video_rect(1920, 1080, 1920, 1080, 100.0, 50.0);
        assert_eq!(got, Some((100, 50, 1920, 1080)));
        // Corner points.
        assert_eq!(map_to_video_rect(1920, 1080, 1920, 1080, 0.0, 0.0), Some((0, 0, 1920, 1080)));
        assert_eq!(map_to_video_rect(1920, 1080, 1920, 1080, 1919.0, 1079.0), Some((1919, 1079, 1920, 1080)));
        // Outside on both axes.
        assert_eq!(map_to_video_rect(1920, 1080, 1920, 1080, 1920.0, 500.0), None);
        assert_eq!(map_to_video_rect(1920, 1080, 1920, 1080, 500.0, 1080.0), None);
    }

    #[test]
    fn letterbox_tall_window_has_top_bottom_bars() {
        // 800x900 window, 800x400 video: scale = min(1, 2.25) = 1... wait:
        // scale = min(800/800, 900/400) = min(1, 2.25) = 1 -> display 800x400,
        // vertical bars of (900-400)/2 = 250 top and bottom.
        let got = map_to_video_rect(800, 900, 800, 400, 400.0, 250.0);
        // Point at top edge of video, horizontally centred -> (400, 0).
        assert_eq!(got, Some((400, 0, 800, 400)));
        // Point in the top bar -> None.
        assert_eq!(map_to_video_rect(800, 900, 800, 400, 400.0, 100.0), None);
        // Point in the bottom bar -> None.
        assert_eq!(map_to_video_rect(800, 900, 800, 400, 400.0, 800.0), None);
        // Middle of video.
        assert_eq!(map_to_video_rect(800, 900, 800, 400, 400.0, 450.0), Some((400, 200, 800, 400)));
    }

    #[test]
    fn pillarbox_wide_window_has_left_right_bars() {
        // 1600x400 window, 800x400 video: scale = min(2, 1) = 1 -> display
        // 800x400 centered, horizontal bars of 400 each side.
        let got = map_to_video_rect(1600, 400, 800, 400, 400.0, 200.0);
        // Point at left edge of video, vertically centred -> (0, 200).
        assert_eq!(got, Some((0, 200, 800, 400)));
        // Left bar.
        assert_eq!(map_to_video_rect(1600, 400, 800, 400, 100.0, 200.0), None);
        // Right bar.
        assert_eq!(map_to_video_rect(1600, 400, 800, 400, 1500.0, 200.0), None);
        // Middle.
        assert_eq!(map_to_video_rect(1600, 400, 800, 400, 800.0, 200.0), Some((400, 200, 800, 400)));
    }

    #[test]
    fn scaled_video_maps_proportionally() {
        // 1920x1080 window, 960x540 video: scale = min(2, 2) = 2 -> display
        // 1920x1080 fills window. Video point (100, 50) -> window (200, 100).
        let got = map_to_video_rect(1920, 1080, 960, 540, 200.0, 100.0);
        assert_eq!(got, Some((100, 50, 960, 540)));
        // Downscale: 3840x2160 window, 1920x1080 video, scale 2.
        let got = map_to_video_rect(3840, 2160, 1920, 1080, 100.0, 50.0);
        assert_eq!(got, Some((50, 25, 1920, 1080)));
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

    // --- hid_mod_byte_to_moonlight ---

    #[test]
    fn hid_modifier_translation() {
        assert_eq!(hid_mod_byte_to_moonlight(0x00), 0);
        assert_eq!(hid_mod_byte_to_moonlight(0x01), MODIFIER_CTRL);
        assert_eq!(hid_mod_byte_to_moonlight(0x02), MODIFIER_SHIFT);
        assert_eq!(hid_mod_byte_to_moonlight(0x04), MODIFIER_ALT);
        assert_eq!(hid_mod_byte_to_moonlight(0x08), MODIFIER_META);
        assert_eq!(
            hid_mod_byte_to_moonlight(0x0F),
            MODIFIER_CTRL | MODIFIER_SHIFT | MODIFIER_ALT | MODIFIER_META
        );
        // Bits outside the four modifiers are ignored.
        assert_eq!(hid_mod_byte_to_moonlight(0xF0), 0);
    }

    // --- button_mask_bit_to_protocol ---

    #[test]
    fn mask_bits_map_to_protocol_buttons() {
        assert_eq!(button_mask_bit_to_protocol(MASK_BIT_LEFT), Some(BUTTON_LEFT));
        assert_eq!(button_mask_bit_to_protocol(MASK_BIT_RIGHT), Some(BUTTON_RIGHT));
        assert_eq!(button_mask_bit_to_protocol(MASK_BIT_MIDDLE), Some(BUTTON_MIDDLE));
        assert_eq!(button_mask_bit_to_protocol(0x08), None);
        assert_eq!(button_mask_bit_to_protocol(0x00), None);
    }

    // --- wheel_to_protocol ---

    #[test]
    fn wheel_notch_is_120_protocol_units() {
        assert_eq!(wheel_to_protocol(1), 30);
        assert_eq!(wheel_to_protocol(4), 120);
        assert_eq!(wheel_to_protocol(-4), -120);
        assert_eq!(wheel_to_protocol(0), 0);
        // i8 extremes must not overflow i16.
        assert_eq!(wheel_to_protocol(127), 3810);
        assert_eq!(wheel_to_protocol(-128), -3840);
    }

    // --- translate_mouse_report ---

    #[test]
    fn translate_button_edges() {
        // Left press.
        assert_eq!(
            translate_mouse_report(0x00, 0x01, 0, 0, 0, false),
            vec![MouseAction::ButtonPress(BUTTON_LEFT)]
        );
        // Left release.
        assert_eq!(
            translate_mouse_report(0x01, 0x00, 0, 0, 0, false),
            vec![MouseAction::ButtonRelease(BUTTON_LEFT)]
        );
        // Swap left -> right: release first, then press.
        assert_eq!(
            translate_mouse_report(0x01, 0x02, 0, 0, 0, false),
            vec![
                MouseAction::ButtonRelease(BUTTON_LEFT),
                MouseAction::ButtonPress(BUTTON_RIGHT),
            ]
        );
        // No edge -> no button actions.
        assert_eq!(
            translate_mouse_report(0x03, 0x03, 0, 0, 0, false),
            vec![]
        );
        // Unrecognized bits are ignored.
        assert_eq!(translate_mouse_report(0x00, 0x08, 0, 0, 0, false), vec![]);
    }

    #[test]
    fn translate_move_suppressed_when_absolute_active() {
        assert_eq!(
            translate_mouse_report(0x00, 0x00, 5, -3, 0, false),
            vec![MouseAction::Move(5, -3)]
        );
        assert_eq!(
            translate_mouse_report(0x00, 0x00, 5, -3, 0, true),
            vec![]
        );
        // Zero delta never moves.
        assert_eq!(translate_mouse_report(0x00, 0x00, 0, 0, 0, false), vec![]);
    }

    #[test]
    fn translate_wheel_becomes_scroll() {
        assert_eq!(
            translate_mouse_report(0x00, 0x00, 0, 0, 4, false),
            vec![MouseAction::Scroll(120)]
        );
        assert_eq!(
            translate_mouse_report(0x00, 0x00, 0, 0, -1, false),
            vec![MouseAction::Scroll(-30)]
        );
    }

    #[test]
    fn translate_full_report_order() {
        // prev: left held; next: right + middle pressed; plus move and wheel.
        let actions = translate_mouse_report(0x01, 0x06, 10, 20, 4, false);
        assert_eq!(
            actions,
            vec![
                MouseAction::ButtonRelease(BUTTON_LEFT),
                MouseAction::ButtonPress(BUTTON_RIGHT),
                MouseAction::ButtonPress(BUTTON_MIDDLE),
                MouseAction::Move(10, 20),
                MouseAction::Scroll(120),
            ]
        );
    }

    #[test]
    fn check_maps_return_codes() {
        assert_eq!(check(0), Ok(()));
        assert_eq!(check(-2), Err(StreamInputError::NotInitialized));
        assert_eq!(check(2), Err(StreamInputError::QueueFull));
        assert_eq!(check(-1), Err(StreamInputError::Failed(-1)));
        assert_eq!(check(-3), Err(StreamInputError::Failed(-3)));
        assert_eq!(check(42), Err(StreamInputError::Failed(42)));
    }
}