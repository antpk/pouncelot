//! Reading the library's display primary and cursor shape through the raw
//! struct (plan task 3c, P7 and C5). The library's own slices are unsafe:
//! `DisplayPrimary::data()` checks nothing, `CursorShape::data()` has the
//! wrong length for some types. Only place with `unsafe`; checked data only.

use spice_client_glib::{CursorShape, CursorType, DisplayChannel, SurfaceFormat as LibFormat};

use crate::picture::{SurfaceFormat, MAX_PIXELS, MAX_SIDE};
use crate::pointer::{Pointer, MAX_SIDE as MAX_POINTER_SIDE};
use crate::target::SpiceError;

/// One read of the display primary's surface: checked sizes and the
/// whole surface in its own pixel format (plan P7).
pub(crate) struct Surface<'a> {
    pub width: u32,
    pub height: u32,
    pub format: SurfaceFormat,
    pub stride: usize,
    pub marked: bool,
    pub bytes: &'a [u8],
}

/// Check the raw fields of a primary surface (pure, plan P7 and P9); returns
/// `(width, height, format, stride, len)` with `len = stride * height`.
fn check_surface(format: i32, width: i32, height: i32, stride: i32, has_data: bool) -> Result<(u32, u32, SurfaceFormat, usize, usize), SpiceError> {
    if width < 1 || height < 1 {
        return Err(SpiceError::Protocol("surface side is zero".into()));
    }
    // Both sides are positive here, so the product fits u64.
    let pixels = u64::from(width as u32) * u64::from(height as u32);
    if width > MAX_SIDE as i32 || height > MAX_SIDE as i32 || pixels > MAX_PIXELS {
        return Err(SpiceError::ScreenTooLarge);
    }
    let format = match LibFormat::try_from(format) {
        Ok(LibFormat::_32XRGB) => SurfaceFormat::Xrgb8888,
        Ok(LibFormat::_32ARGB) => SurfaceFormat::Argb8888,
        Ok(LibFormat::_16_555) => SurfaceFormat::Rgb555,
        Ok(LibFormat::_16_565) => SurfaceFormat::Rgb565,
        _ => return Err(SpiceError::Unsupported(format!("surface format {format} is not supported"))),
    };
    let bpp = format.bytes_per_pixel() as i32;
    if stride < 0 || stride < width * bpp {
        return Err(SpiceError::Protocol("surface stride is too short".into()));
    }
    let total = stride.checked_mul(height).ok_or_else(|| SpiceError::Protocol("surface size overflows".into()))?;
    if !has_data {
        return Err(SpiceError::Protocol("surface has no data".into()));
    }
    Ok((width as u32, height as u32, format, stride as usize, total as usize))
}

/// Read the display primary's surface and hand it to `read`; `None` when
/// the channel has no primary. The library frees the buffer when the surface
/// is destroyed, so `read` must copy what it needs and not call back into GLib.
pub(crate) fn with_primary<R>(
    display: &DisplayChannel,
    read: impl FnOnce(Result<Surface<'_>, SpiceError>) -> R,
) -> Option<R> {
    let primary = display.primary(0)?;
    // SAFETY: `primary` is alive here, so the raw struct is readable.
    let raw = unsafe { &*primary.as_ptr() };
    let checked = check_surface(raw.format, raw.width, raw.height, raw.stride, !raw.data.is_null());
    let surface = checked.map(|(width, height, format, stride, len)| {
        // SAFETY: `raw.data` is not null (checked above) and the C
        // library stores `stride * height` readable bytes in it.
        let bytes = unsafe { std::slice::from_raw_parts(raw.data, len) };
        Surface { width, height, format, stride, marked: raw.marked != 0, bytes }
    });
    Some(read(surface))
}

/// Store the cursor shape the server sent (plan C5). `false` refuses it:
/// null data, or a side outside `1..=512`. The bytes are always
/// `width * height * 4` of RGBA whatever the type says (channel-cursor.c).
pub(crate) fn set_pointer_shape(pointer: &mut Pointer, shape: &CursorShape) -> bool {
    // SAFETY: `shape` is alive for this call, so the raw struct is readable.
    let raw = unsafe { &*shape.as_ptr() };
    let Some((width, height, hot_x, hot_y, premultiplied, rgba)) = checked_shape(
        raw.type_, raw.width as i32, raw.height as i32,
        raw.hot_spot_x as i32, raw.hot_spot_y as i32, raw.data as *const u8,
    ) else {
        return false;
    };
    pointer.set_shape(width, height, hot_x, hot_y, premultiplied, &rgba)
}

/// The pure part of [`set_pointer_shape`]: the plain fields of a raw
/// cursor shape and its data pointer, which must point at
/// `width * height * 4` readable bytes. `None` refuses the shape: null
/// data or a side outside `1..=512`. Returns
/// `(width, height, hot_x, hot_y, premultiplied, rgba)`.
fn checked_shape(type_: i32, width: i32, height: i32, hot_x: i32, hot_y: i32, data: *const u8) -> Option<(i32, i32, i32, i32, bool, Vec<u8>)> {
    if !(1..=MAX_POINTER_SIDE).contains(&width) || !(1..=MAX_POINTER_SIDE).contains(&height) {
        return None;
    }
    if data.is_null() {
        return None;
    }
    // Both sides are at most 512 here, so the byte count fits usize.
    let len = width as usize * height as usize * 4;
    // SAFETY: `data` is not null and the caller guarantees `len`
    // readable bytes at it.
    let rgba = unsafe { std::slice::from_raw_parts(data, len) }.to_vec();
    let premultiplied = matches!(CursorType::try_from(type_), Ok(CursorType::Alpha));
    Some((width, height, hot_x, hot_y, premultiplied, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The library's cursor type numbers: Alpha 0 up to Color32 6.
    const TYPES: [i32; 7] = [0, 1, 2, 3, 4, 5, 6];

    /// One good surface of every accepted format, and a 16-bit surface
    /// with a stride of width * 4 (plan P7).
    #[test]
    fn check_surface_accepts_every_format() {
        let cases = [(32, SurfaceFormat::Xrgb8888, 4), (96, SurfaceFormat::Argb8888, 4), (16, SurfaceFormat::Rgb555, 2), (80, SurfaceFormat::Rgb565, 2)];
        for (raw_format, want, bpp) in cases {
            let got = check_surface(raw_format, 8, 2, 8 * bpp, true).unwrap();
            assert_eq!(got, (8, 2, want, (8 * bpp) as usize, (8 * bpp * 2) as usize), "format {raw_format}");
        }
        // A 16-bit surface may carry a stride of width * 4 bytes.
        assert_eq!(check_surface(16, 4, 3, 4 * 4, true).unwrap(), (4, 3, SurfaceFormat::Rgb555, 16, 48));
    }

    /// Every refused surface, in check order: (name, format, width,
    /// height, stride, has_data, expected error). The last two cases
    /// pin the order: a zero size beats a bad format, an over-limit
    /// side beats one too.
    #[test]
    fn check_surface_refuses_bad_values() {
        use SpiceError as E;
        let cases = [
            ("zero width", 32, 0, 2, 16, true, E::Protocol("surface side is zero".into())),
            ("zero height", 32, 4, 0, 16, true, E::Protocol("surface side is zero".into())),
            ("negative width", 32, -1, 2, 16, true, E::Protocol("surface side is zero".into())),
            ("zero size beats bad format", 999, 0, 0, -5, false, E::Protocol("surface side is zero".into())),
            ("side over the limit", 32, 8193, 1, 4, true, E::ScreenTooLarge),
            ("over-limit side beats bad format", 999, 9000, 1, 4, true, E::ScreenTooLarge),
            ("too many pixels", 32, 3840, 2161, 3840 * 4, true, E::ScreenTooLarge),
            ("unknown format", 999, 4, 2, 16, true, E::Unsupported("surface format 999 is not supported".into())),
            ("invalid format", 0, 4, 2, 16, true, E::Unsupported("surface format 0 is not supported".into())),
            ("negative stride", 32, 4, 2, -1, true, E::Protocol("surface stride is too short".into())),
            ("stride under one row", 32, 4, 2, 15, true, E::Protocol("surface stride is too short".into())),
            ("stride overflows", 32, 4, 2, i32::MAX, true, E::Protocol("surface size overflows".into())),
            ("no data", 32, 4, 2, 16, false, E::Protocol("surface has no data".into())),
        ];
        for (name, format, width, height, stride, has_data, want) in cases {
            assert_eq!(check_surface(format, width, height, stride, has_data), Err(want), "{name}");
        }
        // i32::MAX sides are over the limit, not a protocol error.
        assert_eq!(check_surface(32, i32::MAX, 1, 4, true), Err(E::ScreenTooLarge));
    }

    /// The pointer helper: a good shape of every cursor type, null data,
    /// and sides of 0 and 513 (plan C5).
    #[test]
    fn checked_shape_checks_fields() {
        let rgba = [7u8, 8, 9, 200].repeat(4); // one 2x2 shape
        for type_ in TYPES {
            let got = checked_shape(type_, 2, 2, 1, 1, rgba.as_ptr()).expect("good shape");
            assert_eq!((got.0, got.1, got.2, got.3), (2, 2, 1, 1));
            assert_eq!(got.5, rgba);
            // Only the Alpha type is premultiplied.
            assert_eq!(got.4, type_ == 0, "type {type_}");
        }
        // Null data is refused whatever the sides.
        assert!(checked_shape(0, 2, 2, 0, 0, std::ptr::null()).is_none());
        // Sides of 0 and 513 are refused even with data.
        for bad in [0, 513] {
            assert!(checked_shape(0, bad, 2, 0, 0, rgba.as_ptr()).is_none());
            assert!(checked_shape(0, 2, bad, 0, 0, rgba.as_ptr()).is_none());
        }
        // The largest accepted side is fine.
        let big = vec![0u8; 512 * 512 * 4];
        assert!(checked_shape(6, 512, 512, 0, 0, big.as_ptr()).is_some());
    }

    /// An Alpha shape blends premultiplied, every other type straight
    /// (plan C5), checked through [`Pointer::draw`].
    #[test]
    fn pointer_blend_alpha_vs_others() {
        // One grey pixel (200) at alpha 128 over a grey 50 background:
        // premultiplied gives 225, straight gives 125 (the same numbers
        // as the pointer.rs blend table).
        for type_ in TYPES {
            let rgba = [200u8, 200, 200, 128];
            let checked = checked_shape(type_, 1, 1, 0, 0, rgba.as_ptr()).expect("good shape");
            let (width, height, hot_x, hot_y, premultiplied, rgba) = checked;
            let mut pointer = Pointer::default();
            assert!(pointer.set_shape(width, height, hot_x, hot_y, premultiplied, &rgba));
            assert!(pointer.move_to(0, 0));
            let mut frame = vec![50u8, 50, 50, 255];
            pointer.draw(crate::picture::Rect { x: 0, y: 0, width: 1, height: 1 }, &mut frame);
            let want = if type_ == 0 { 225 } else { 125 };
            assert_eq!(frame, vec![want, want, want, 255], "type {type_}");
        }
    }
}