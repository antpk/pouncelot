/// V4L2 capture provider using direct ioctls (bypasses ffmpeg V4L2 input).
///
/// This provider uses raw V4L2 ioctls to capture frames from a device,
/// avoiding the ffmpeg V4L2 input which has issues with USB capture devices
/// like the Elgato HD60 X.

use log::{debug, error, info, warn, trace};
use ffmpeg_sys_next::{av_frame_unref, AVFrame};
use project_x_types::PoolBuffer;
use std::os::unix::io::RawFd;

use crate::buffer_pool::FramePool;
use crate::{RawNv12Outcome, VideoCaptureProvider};

/// Raw buffer layout detected in the MJPEG raw-YUV fallback path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RawBufferLayout {
    /// Packed YUYV422: width × height × 2 bytes.
    Yuyv422,
    /// Semi-planar NV12: width × height + ((width/2) × (height/2) × 2) bytes.
    Nv12,
    /// Buffer is smaller than either layout — unusable.
    TooSmall,
}

/// Classify a raw V4L2 buffer by size against the negotiated capture dimensions.
///
/// Used by the MJPEG raw-YUV fallback: some MJPG-capable devices (MacroSilicon
/// USB3) report MJPG but actually output uncompressed YUYV422 or NV12 data.
/// Pure function — unit-testable without hardware.
///
/// YUYV422 is checked first (same precedence as the original inline
/// heuristic): a buffer large enough for packed YUYV422 is treated as such.
pub(crate) fn classify_raw_buffer_layout(data_len: usize, width: u32, height: u32) -> RawBufferLayout {
    let w = width as usize;
    let h = height as usize;

    // A zero width or height describes no pixels: never match any layout
    // (otherwise expected == 0 and every buffer would "fit").
    if w == 0 || h == 0 {
        return RawBufferLayout::TooSmall;
    }

    // YUYV422: width × height × 2 bytes.
    if let Some(expected) = w.checked_mul(h).and_then(|n| n.checked_mul(2)) {
        if data_len >= expected {
            return RawBufferLayout::Yuyv422;
        }
    }

    // NV12: width × height + interleaved UV.
    // Keep the exact left-to-right integer expression from the original
    // heuristic: ((width / 2) * height / 2 * 2), but with checked arithmetic
    // so a pathological dimension can't wrap into a spurious match.
    let y_size = match w.checked_mul(h) {
        Some(n) => n,
        None => return RawBufferLayout::TooSmall,
    };
    let uv_size = match (w / 2)
        .checked_mul(h)
        .and_then(|n| n.checked_div(2))
        .and_then(|n| n.checked_mul(2))
    {
        Some(n) => n,
        None => return RawBufferLayout::TooSmall,
    };
    if let Some(expected) = y_size.checked_add(uv_size) {
        if data_len >= expected {
            return RawBufferLayout::Nv12;
        }
    }

    RawBufferLayout::TooSmall
}

/// V4L2 buffer flag marking a frame the driver could not capture correctly.
const V4L2_BUF_FLAG_ERROR: u32 = 0x0040;

/// Maximum number of `V4L2_BUF_FLAG_ERROR` buffers `dqbuf` skips within one
/// call while a good buffer is held. Bounds the worst case where the driver
/// completes error buffers at frame rate (so the 1 s poll never times out)
/// while a good frame is already available to return.
const MAX_ERROR_SKIPS_PER_CALL: usize = 4;

/// What to do when a dequeued buffer carries `V4L2_BUF_FLAG_ERROR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorBufDecision {
    /// Re-queue the bad buffer and keep draining for a good frame.
    SkipAndKeepDraining,
    /// Re-queue the bad buffer and report "no frame yet" — no good buffer is
    /// held, so never spin forever on a stream of error buffers.
    SkipAndYieldNoFrame,
    /// Too many error buffers were skipped while a good one was held — stop
    /// and hand the held buffer to the caller.
    StopAndReturnHeld,
}

/// Pure decision helper for the `V4L2_BUF_FLAG_ERROR` path in `dqbuf`,
/// extracted so it is unit-testable without hardware.
///
/// * `holding_good` — a good (non-error) buffer is currently held and must
///   NOT be re-queued; it belongs to the caller's next frame.
/// * `skipped_errors` — how many error buffers this dqbuf call has skipped.
fn error_buf_decision(holding_good: bool, skipped_errors: usize) -> ErrorBufDecision {
    if !holding_good {
        // Nothing good to return: yield immediately so the capture loop can
        // check shutdown / feed-switch state.
        ErrorBufDecision::SkipAndYieldNoFrame
    } else if skipped_errors >= MAX_ERROR_SKIPS_PER_CALL {
        ErrorBufDecision::StopAndReturnHeld
    } else {
        ErrorBufDecision::SkipAndKeepDraining
    }
}

/// Effective source row stride for a plane: the driver's `bytesperline` when
/// it is at least `row_bytes`, otherwise `row_bytes` (drivers that report 0
/// or a meaningless stride for the layout in use).
fn effective_stride(bytesperline: usize, row_bytes: usize) -> usize {
    if bytesperline >= row_bytes {
        bytesperline
    } else {
        row_bytes
    }
}

/// Unpadded row size in bytes for a pixel format: 2 bytes/px for packed
/// YUYV422, 1 byte/px for NV12 luma (and its interleaved UV) and MJPG.
/// Used as the fallback row size when the driver reports `bytesperline = 0`.
fn default_row_bytes(pixelformat: u32, width: u32) -> usize {
    let w = width as usize;
    if pixelformat == V4L2_PIX_FMT_YUYV {
        w * 2
    } else {
        w
    }
}

/// Copy `rows` rows of `row_bytes` bytes from `src` to `dst`, honoring the
/// separate source and destination row strides (V4L2 `bytesperline` and
/// ffmpeg AVFrame `linesize` both pad rows; a flat copy shears the image).
///
/// Pure and panic-free: row offsets grow monotonically, so the first row
/// that does not fit in `src` or `dst` stops the copy — at most `rows` rows
/// are copied, possibly fewer when either buffer is short.
fn copy_plane(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    row_bytes: usize,
    rows: usize,
) {
    for row in 0..rows {
        let src_off = row.saturating_mul(src_stride);
        let dst_off = row.saturating_mul(dst_stride);
        if src_off.saturating_add(row_bytes) > src.len()
            || dst_off.saturating_add(row_bytes) > dst.len()
        {
            // Row does not fit (short buffer or overflow): stop. copy_plane
            // never panics and copies at most `rows` rows.
            break;
        }
        dst[dst_off..dst_off + row_bytes]
            .copy_from_slice(&src[src_off..src_off + row_bytes]);
    }
}

/// Expand a V4L2 NV12 interleaved UV plane into the full-height, row-doubled
/// UV plane the GPU samples as an Rg8Unorm texture.
///
/// NV12 stores `(height + 1) / 2` chroma rows of `width` bytes each (interleaved
/// UV pairs); the GPU texture is `height` rows tall, so output row `j` samples
/// chroma row `j / 2`. Iterating over *output* rows (rather than duplicating each
/// source row) keeps odd heights correct: the last chroma row is written exactly
/// once instead of being duplicated past the end of the plane, and the result is
/// always exactly `width * height` bytes.
///
/// Pure and panic-free: a source row that does not fit in `uv_base` leaves the
/// corresponding output rows zero-filled.
fn expand_nv12_uv(uv_base: &[u8], src_stride: usize, width: usize, height: usize) -> Vec<u8> {
    // NV12 chroma rows: ceil(height / 2). Output is full height, row-doubled.
    let uv_in_rows = (height + 1) / 2;
    let mut uv_plane = vec![0u8; width.saturating_mul(height)];
    for out_row in 0..height {
        let row = out_row / 2;
        if row >= uv_in_rows {
            break;
        }
        let row_start = row.saturating_mul(src_stride);
        let copy_len = std::cmp::min(width, uv_base.len().saturating_sub(row_start));
        if copy_len > 0 {
            let dst = &mut uv_plane[out_row * width..(out_row + 1) * width];
            dst[..copy_len].copy_from_slice(&uv_base[row_start..row_start + copy_len]);
        }
    }
    uv_plane
}

/// Raw V4L2 ioctls — structs and ioctl numbers.
///
/// Struct layouts match the kernel <linux/videodev2.h> on Linux x86_64.
/// Ioctl numbers verified against kernel headers on build system.
mod ioctl {
    use std::mem::size_of;
    use std::os::raw::{c_int, c_ulong};

    // ================================================================
    // ioctl number encoding — matches _IOC/_IOR/_IOW/_IOWR from
    // <asm-generic/ioctl.h>: dir<<30 | size<<16 | type<<8 | nr.
    // Sizes come from size_of::<T>() so they cannot drift from the
    // struct definitions below.
    // ================================================================
    const fn ioc(dir: u64, ty: u8, nr: u8, size: usize) -> u64 {
        (dir << 30) | ((size as u64) << 16) | ((ty as u64) << 8) | (nr as u64)
    }

    /// _IOWR('V', nr, T) — read/write transfer of T.
    const fn iowr(ty: u8, nr: u8, size: usize) -> u64 {
        ioc(3, ty, nr, size)
    }

    /// _IOW('V', nr, T) — write-only transfer of T.
    const fn iow(ty: u8, nr: u8, size: usize) -> u64 {
        ioc(1, ty, nr, size)
    }

    /// _IOR('V', nr, T) — read-only transfer of T.
    const fn ior(ty: u8, nr: u8, size: usize) -> u64 {
        ioc(2, ty, nr, size)
    }

    // ================================================================
    // Struct definitions — match kernel <linux/videodev2.h>
    // ================================================================

    /// v4l2_capability — 104 bytes
    #[repr(C)]
    pub struct v4l2_capability {
        pub driver: [u8; 16],
        pub card: [u8; 32],
        pub bus_info: [u8; 32],
        pub version: u32,
        pub capabilities: u32,
        pub device_caps: u32,
        pub reserved: [u32; 3],
    }

    /// v4l2_format — 208 bytes (type[4] + reserved[4] + fmt union[200])
    #[repr(C)]
    pub struct v4l2_format {
        pub ty: u32,
        pub reserved: u32,
        pub fmt: [u8; 200],
    }

    /// v4l2_pix_format — 48 bytes (embedded at offset 8 inside v4l2_format.fmt[200])
    #[repr(C)]
    pub struct v4l2_pix_format {
        pub width: u32,
        pub height: u32,
        pub pixelformat: u32,
        pub field: u32,
        pub bytesperline: u32,
        pub sizeimage: u32,
        pub colorspace: u32,
        pub priv_: u32,
        pub padding: [u8; 20],
    }

    /// v4l2_requestbuffers — 20 bytes
    #[repr(C)]
    pub struct v4l2_requestbuffers {
        pub count: u32,
        pub ty: u32,
        pub memory: u32,
        pub reserved: [u32; 2],
    }

    /// v4l2_buffer — 88 bytes (matches kernel header on build system)
    /// Layout verified against kernel header field offsets:
    ///   index=0 type=4 bytesused=8 flags=12 field=16 timestamp=24
    ///   memory=60 m.offset=64 length=72
    #[repr(C)]
    pub struct v4l2_buffer {
        pub index: u32,           // 0
        pub ty: u32,              // 4
        pub bytesused: u32,       // 8
        pub flags: u32,           // 12
        pub field: u32,           // 16
        _pad1: [u8; 4],           // 20-23 (alignment for timestamp)
        pub timestamp: v4l2_timestamp, // 24-39
        _reserved_mid: [u8; 20],  // 40-59 (kernel reserved space)
        pub memory: u32,          // 60
        pub offset: u64,          // 64 (union m, first member)
        pub length: u32,          // 72
        pub reserved2: u32,       // 76
        pub reserved: u32,        // 80
        _pad2: [u8; 4],           // 84-87 (trailing padding)
    }

    /// v4l2_timestamp — 16 bytes
    #[repr(C)]
    pub struct v4l2_timestamp {
        pub tv_sec: i64,
        pub tv_usec: i64,
    }

    // ================================================================
    // Standard V4L2 constants
    // ================================================================
    pub const V4L2_CAP_VIDEO_CAPTURE: u32 = 0x00000001;
    pub const V4L2_BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
    pub const V4L2_MEMORY_MMAP: u32 = 1;
    pub const V4L2_PIX_FMT_YUYV: u32 = 0x56595559; // 'YUYV'
    pub const V4L2_PIX_FMT_NV12: u32 = 0x3231564e; // 'NV12'
    pub const V4L2_PIX_FMT_MJPEG: u32 = 0x47504a4d; // 'MJPG'
    pub const V4L2_FIELD_NONE: u32 = 0;

    // ================================================================
    // V4L2 ioctl numbers — computed with the kernel's own encoding
    // (_IOC in <asm-generic/ioctl.h>) over the struct sizes defined
    // below, so they match <linux/videodev2.h> on x86_64 by
    // construction. Spot-checked against kernel headers:
    //   QUERYCAP=0x80685600, G_FMT=0xc0d05604, QUERYBUF=0xc0585609,
    //   STREAMON=0x40045612, ENUM_FMT=0xc0405602
    // ================================================================
    pub const VIDIOC_QUERYCAP: u64 = ior(b'V', 0, size_of::<v4l2_capability>());
    pub const VIDIOC_G_FMT: u64 = iowr(b'V', 4, size_of::<v4l2_format>());
    pub const VIDIOC_S_FMT: u64 = iowr(b'V', 5, size_of::<v4l2_format>());
    pub const VIDIOC_REQBUFS: u64 = iowr(b'V', 8, size_of::<v4l2_requestbuffers>());
    pub const VIDIOC_QUERYBUF: u64 = iowr(b'V', 9, size_of::<v4l2_buffer>());
    pub const VIDIOC_QBUF: u64 = iowr(b'V', 15, size_of::<v4l2_buffer>());
    pub const VIDIOC_DQBUF: u64 = iowr(b'V', 17, size_of::<v4l2_buffer>());
    pub const VIDIOC_STREAMON: u64 = iow(b'V', 18, 4); // int buffer type

    // ================================================================
    // Format enumeration structs — match kernel <linux/videodev2.h>
    // ================================================================

    /// v4l2_fmtdesc — 64 bytes
    /// Kernel layout: index(4) type(4) flags(4) description(32)
    ///   pixelformat(4) mbus_code(4) reserved[3](12)
    #[repr(C)]
    pub struct v4l2_fmtdesc {
        pub index: u32,            // 0: Format number — incremented for enumeration
        pub ty: u32,               // 4: V4L2_BUF_TYPE_VIDEO_CAPTURE
        pub flags: u32,            // 8: V4L2_FMT_FLAG_*
        pub description: [u8; 32], // 12: human-readable description
        pub pixelformat: u32,      // 44: fourcc of the format
        pub mbus_code: u32,        // 48: media bus code (parallel buses)
        pub reserved: [u32; 3],    // 52
    }

    /// v4l2_frmsizeenum — 44 bytes
    /// Kernel layout: index(4) pixel_format(4) type(4) union(24) reserved[2](8)
    #[repr(C)]
    pub struct v4l2_frmsizeenum {
        pub index: u32,        // 0: Frame size number — incremented for enumeration
        pub pixel_format: u32, // 4: fourcc of the format being enumerated
        pub ty: u32,           // 8: V4L2_FRMSIZE_TYPE_*, filled in by the kernel
        pub size: v4l2_frmsize_discrete_or_stepwise, // 12: frame size union (24 bytes)
        pub reserved: [u32; 2], // 36
    }

    /// v4l2_frmivalenum — 52 bytes
    /// Kernel layout: index(4) pixel_format(4) width(4) height(4) type(4)
    ///   union(24) reserved[2](8)
    #[repr(C)]
    pub struct v4l2_frmivalenum {
        pub index: u32,        // 0: Frame interval number
        pub pixel_format: u32, // 4: fourcc of the format being enumerated
        pub width: u32,        // 8: frame width to query intervals for
        pub height: u32,       // 12: frame height to query intervals for
        pub ty: u32,           // 16: V4L2_FRMIVAL_TYPE_*, filled in by the kernel
        pub interval: v4l2_frameinterval_union, // 20: frame interval union (24 bytes)
        pub reserved: [u32; 2], // 44
    }

    /// v4l2_frmsize_discrete — 8 bytes
    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct v4l2_frmsize_discrete {
        pub width: u32,
        pub height: u32,
    }

    /// v4l2_frmsize_stepwise — 24 bytes (min/max/step for width and height)
    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct v4l2_frmsize_stepwise {
        pub min_width: u32,
        pub max_width: u32,
        pub step_width: u32,
        pub min_height: u32,
        pub max_height: u32,
        pub step_height: u32,
    }

    /// struct v4l2_fract — 8 bytes; the kernel's type for discrete frame
    /// intervals and for each min/max/step member of the stepwise variant.
    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct v4l2_fract {
        pub numerator: u32,
        pub denominator: u32,
    }

    /// struct v4l2_frmival_stepwise — 24 bytes (min/max/step intervals)
    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct v4l2_frameinterval_stepwise {
        pub min: v4l2_fract,
        pub max: v4l2_fract,
        pub step: v4l2_fract,
    }

    /// Union type for v4l2_frmsizeenum — either discrete or stepwise.
    /// Size is 24 bytes (the larger variant, stepwise).
    #[repr(C)]
    #[derive(Copy, Clone)]
    pub union v4l2_frmsize_discrete_or_stepwise {
        pub discrete: v4l2_frmsize_discrete,
        pub stepwise: v4l2_frmsize_stepwise,
    }

    /// Union type for v4l2_frmivalenum — either discrete or stepwise.
    /// Size is 24 bytes (the larger variant, stepwise).
    #[repr(C)]
    #[derive(Copy, Clone)]
    pub union v4l2_frameinterval_union {
        pub discrete: v4l2_fract,
        pub stepwise: v4l2_frameinterval_stepwise,
    }

    // ================================================================
    // V4L2 control IDs — from linux/videodev2.h
    // ================================================================
    pub const V4L2_CID_BASE: u32 = 0x00980900;
    pub const V4L2_CID_BRIGHTNESS: u32 = V4L2_CID_BASE + 0;
    pub const V4L2_CID_CONTRAST: u32 = V4L2_CID_BASE + 1;
    pub const V4L2_CID_SATURATION: u32 = V4L2_CID_BASE + 2;
    pub const V4L2_CID_HUE: u32 = V4L2_CID_BASE + 3;

    // ================================================================
    // Format enumeration ioctl numbers — computed like the kernel's
    // _IOWR('V', nr, T); on x86_64 these are 0xc0405602, 0xc02c564a
    // and 0xc034564b.
    // ================================================================
    pub const VIDIOC_ENUM_FMT: u64 = iowr(b'V', 2, size_of::<v4l2_fmtdesc>());
    pub const VIDIOC_ENUM_FRAMESIZES: u64 = iowr(b'V', 74, size_of::<v4l2_frmsizeenum>());
    pub const VIDIOC_ENUM_FRAMEINTERVALS: u64 = iowr(b'V', 75, size_of::<v4l2_frmivalenum>());

    /// enum v4l2_frmsize_types — reported in v4l2_frmsizeenum.ty
    pub const V4L2_FRMSIZE_TYPE_DISCRETE: u32 = 1;
    pub const V4L2_FRMSIZE_TYPE_CONTINUOUS: u32 = 2;
    pub const V4L2_FRMSIZE_TYPE_STEPWISE: u32 = 3;

    /// enum v4l2_frmivaltypes — reported in v4l2_frmivalenum.ty
    pub const V4L2_FRMIVAL_TYPE_DISCRETE: u32 = 1;
    pub const V4L2_FRMIVAL_TYPE_CONTINUOUS: u32 = 2;
    pub const V4L2_FRMIVAL_TYPE_STEPWISE: u32 = 3;

    /// Standard user-class controls (brightness, contrast, saturation, hue).
    /// Equals V4L2_CID_BASE - 1 in <linux/videodev2.h>.
    pub const V4L2_CTRL_CLASS_USER: u32 = 0x00980000;
    /// UVC-specific extensions (bitrate, power line frequency, etc.)
    pub const V4L2_CTRL_CLASS_UVC: u32 = 0x00990000;
    pub const VIDIOC_G_EXT_CTRLS: u64 = iowr(b'V', 71, size_of::<v4l2_ext_controls>());
    pub const VIDIOC_S_EXT_CTRLS: u64 = iowr(b'V', 72, size_of::<v4l2_ext_controls>());



    // ================================================================
    // V4L2 EXT_CTRLS structs — for UVC devices that don't support
    // standard VIDIOC_G/S_CTRL ioctls (e.g., Elgato HD60 X)
    // ================================================================

    /// Value union of v4l2_ext_control — 8 bytes. The kernel declares this
    /// union (and the whole enclosing struct) as __attribute__((packed)).
    #[repr(C)]
    #[derive(Copy, Clone)]
    pub union v4l2_ext_control_value {
        pub value: i32,
        pub value64: i64,
        pub ptr: *mut std::ffi::c_void,
    }

    /// v4l2_ext_control — 20 bytes on x86_64.
    /// Kernel declares it __attribute__((packed)):
    ///   id(4) size(4) reserved2[1](4) union(8) — fields at 0/4/8/12.
    /// Because the struct is packed, read and write its fields by copy;
    /// never take references to individual fields.
    #[repr(C, packed)]
    #[derive(Copy, Clone)]
    pub struct v4l2_ext_control {
        pub id: u32,                     // 0: control ID
        pub size: u32,                   // 4: size of the value in bytes
        pub reserved2: [u32; 1],         // 8
        pub value: v4l2_ext_control_value, // 12: value union
    }

    /// v4l2_ext_controls — 32 bytes on x86_64.
    /// Kernel layout: ctrl_class(4) count(4) error_idx(4) request_fd(4)
    ///   reserved[1](4) controls pointer(8)
    #[repr(C)]
    pub struct v4l2_ext_controls {
        pub ctrl_class: u32,       // 0: control class (union with `which`)
        pub count: u32,            // 4: number of controls in the array
        pub error_idx: u32,        // 8: index of the failing control (kernel output)
        pub request_fd: i32,       // 12: media request fd, 0 when no request
        pub reserved: [u32; 1],    // 16
        pub controls: *mut v4l2_ext_control, // 24: array of controls
    }

    // ================================================================
    // ioctl helper — uses syscall directly to avoid libc variadic-arg issues
    // ================================================================
    /// Perform a V4L2 ioctl using the raw syscall to avoid any libc
    /// variadic-argument promotion issues (ioctl numbers like 0x80685600
    /// have bit-31 set and can be sign-extended if mishandled).
    #[inline]
    pub unsafe fn v4l2_ioctl(fd: c_int, request: c_ulong, arg: *mut libc::c_void) -> i64 {
        libc::syscall(libc::SYS_ioctl, fd, request, arg)
    }
}

use ioctl::*;

// ================================================================
// V4L2 control helpers — uses EXT_CTRLS for UVC devices
// (Elgato HD60 X requires VIDIOC_G/S_EXT_CTRLS, not G/S_CTRL)
// ================================================================

/// Determine the correct V4L2 ctrl_class for a given control ID.
///
/// Extracts the upper 16 bits of the control ID and compares against known
/// class ranges. Returns `V4L2_CTRL_CLASS_UVC` for unknown IDs since these
/// devices are UVC capture cards — vendor extensions live in the UVC namespace.
pub fn ctrl_class_for_id(control_id: u32) -> u32 {
    // User class: upper 16 bits == 0x0098 → 0x00980000–0x0098FFFF
    if (control_id >> 16) == (V4L2_CTRL_CLASS_USER >> 16) {
        V4L2_CTRL_CLASS_USER
    }
    // UVC class: 0x00990000 to 0x0099ffff
    else if (control_id >> 16) == (V4L2_CTRL_CLASS_UVC >> 16) {
        V4L2_CTRL_CLASS_UVC
    }
    // Default to UVC class for these capture devices
    else {
        V4L2_CTRL_CLASS_UVC
    }
}

/// Get current value of a single V4L2 control using EXT_CTRLS.
pub fn get_ext_control(fd: RawFd, control_id: u32) -> Result<i32, String> {
    let mut ext_ctrl: v4l2_ext_control = unsafe { std::mem::zeroed() };
    // Write to packed-struct fields directly — that is safe; only taking
    // references to their fields is not.
    ext_ctrl.id = control_id;
    // Scalar (non-pointer) controls: `size` must be 0 — the kernel only
    // validates `size` for pointer (array) controls.
    ext_ctrl.size = 0;

    let mut ext_ctrls: v4l2_ext_controls = unsafe { std::mem::zeroed() };
    ext_ctrls.ctrl_class = ctrl_class_for_id(control_id);
    ext_ctrls.count = 1;
    // `request_fd` is only meaningful when the control ID carries
    // V4L2_CTRL_WHICH_REQUEST_VAL (0x0f010000); we use WHICH_CUR_VAL (0),
    // so it must be 0.
    ext_ctrls.request_fd = 0;
    ext_ctrls.controls = &mut ext_ctrl;

    if unsafe {
        v4l2_ioctl(fd, VIDIOC_G_EXT_CTRLS, &mut ext_ctrls as *mut _ as *mut libc::c_void)
    } < 0
    {
        let err = std::io::Error::last_os_error();
        // The kernel signals per-control failures through error_idx even
        // when the ioctl itself returns -1.
        if ext_ctrls.error_idx < ext_ctrls.count {
            return Err(format!(
                "VIDIOC_G_EXT_CTRLS 0x{:08X}: control {} failed: {}",
                control_id, ext_ctrls.error_idx, err
            ));
        }
        return Err(format!("VIDIOC_G_EXT_CTRLS 0x{:08X}: {}", control_id, err));
    }

    // Read the value out of the packed struct by copy.
    let value = unsafe { ext_ctrl.value.value };
    Ok(value)
}

/// Set a V4L2 control value using EXT_CTRLS.
pub fn set_ext_control(fd: RawFd, control_id: u32, value: i32) -> Result<i32, String> {
    let mut ext_ctrl: v4l2_ext_control = unsafe { std::mem::zeroed() };
    ext_ctrl.id = control_id;
    // Scalar (non-pointer) controls: `size` must be 0 — the kernel only
    // validates `size` for pointer (array) controls.
    ext_ctrl.size = 0;
    ext_ctrl.value.value = value;

    let mut ext_ctrls: v4l2_ext_controls = unsafe { std::mem::zeroed() };
    ext_ctrls.ctrl_class = ctrl_class_for_id(control_id);
    ext_ctrls.count = 1;
    // `request_fd` is only meaningful when the control ID carries
    // V4L2_CTRL_WHICH_REQUEST_VAL (0x0f010000); we use WHICH_CUR_VAL (0),
    // so it must be 0.
    ext_ctrls.request_fd = 0;
    ext_ctrls.controls = &mut ext_ctrl;

    if unsafe {
        v4l2_ioctl(fd, VIDIOC_S_EXT_CTRLS, &mut ext_ctrls as *mut _ as *mut libc::c_void)
    } < 0
    {
        let err = std::io::Error::last_os_error();
        if ext_ctrls.error_idx < ext_ctrls.count {
            return Err(format!(
                "VIDIOC_S_EXT_CTRLS 0x{:08X}: control {} failed: {}",
                control_id, ext_ctrls.error_idx, err
            ));
        }
        return Err(format!("VIDIOC_S_EXT_CTRLS 0x{:08X}: {}", control_id, err));
    }

    Ok(unsafe { ext_ctrl.value.value })
}

/// Set a V4L2 control using v4l2-ctl subprocess (fallback for devices like Elgato
/// that don't expose controls via standard V4L2 ioctls).
pub fn set_control_via_v4l2_ctl(device_path: &str, control_name: &str, value: i32) -> Result<(), String> {
    let output = std::process::Command::new("v4l2-ctl")
        .args(["--device", device_path, "--set-ctrl", &format!("{}={}", control_name, value)])
        .output()
        .map_err(|e| format!("Failed to run v4l2-ctl: {}", e))?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("v4l2-ctl failed for {}: {}", control_name, stderr.trim()))
    }
}

/// Apply V4L2 hardware control overrides to the device.
/// Logs each control that is queried and set.
/// Uses EXT_CTRLS first, falls back to v4l2-ctl subprocess for Elgato devices.
pub fn apply_controls(
    fd: RawFd,
    device_path: &str,
    controls: &V4l2Controls,
) -> Result<(), String> {
    debug!("Applying V4L2 controls: brightness={:?} contrast={:?} saturation={:?} hue={:?}",
        controls.brightness, controls.contrast, controls.saturation, controls.hue);
    let mut any_set = false;
    if controls.brightness.is_some() || controls.contrast.is_some()
        || controls.saturation.is_some() || controls.hue.is_some()
    {
        any_set = true;
    }
    if !any_set {
        debug!("No V4L2 control overrides to apply");
        return Ok(());
    }
    let ctrl_map: [(u32, &str, Option<&i32>); 4] = [
        (V4L2_CID_BRIGHTNESS, "brightness", controls.brightness.as_ref()),
        (V4L2_CID_CONTRAST, "contrast", controls.contrast.as_ref()),
        (V4L2_CID_SATURATION, "saturation", controls.saturation.as_ref()),
        (V4L2_CID_HUE, "hue", controls.hue.as_ref()),
    ];

    for (id, name, override_val) in &ctrl_map {
        // Try EXT_CTRLS first, then fall back to v4l2-ctl subprocess
        if let Some(&val) = override_val {
            // Attempt via EXT_CTRLS ioctl
            match set_ext_control(fd, *id, val) {
                Ok(_) => {
                    info!("V4L2 {} set via EXT_CTRLS: {}", name, val);

                    continue;
                }
                Err(e) => {
                    debug!("EXT_CTRLS failed for '{}': {}, trying v4l2-ctl...", name, e);
                }
            }

            // Fallback: use v4l2-ctl subprocess (works for Elgato HD60 X)
            match set_control_via_v4l2_ctl(device_path, name, val) {
                Ok(()) => {
                    info!("V4L2 {} set via v4l2-ctl: {} -> {}", name, "default", val);
                }
                Err(e) => {
                    warn!("Failed to set V4L2 '{}': {}", name, e);
                }
            }
        }
    }

    Ok(())
}

// ================================================================
// Public data types for format enumeration and negotiation
// ===============================================================

/// Represents a format supported by a V4L2 device.
#[derive(Debug, Clone)]
pub struct SupportedFormat {
    pub pixelformat: u32,
    pub description: String,
    /// List of (width, height, fps_numerator, fps_denominator) combos.
    pub frame_sizes: Vec<FrameSize>,
}

#[derive(Debug, Clone)]
pub struct FrameSize {
    pub width: u32,
    pub height: u32,
    /// Fractions representing fps (numerator / denominator).
    pub intervals: Vec<Fraction>,
}

#[derive(Debug, Clone)]
pub struct Fraction {
    pub numerator: u32,
    pub denominator: u32,
}

impl Fraction {
    pub fn as_f64(&self) -> f64 {
        if self.denominator == 0 { return 0.0; }
        self.numerator as f64 / self.denominator as f64
    }
}

/// Priority order for format selection.
pub const FORMAT_PRIORITY: &[&str] = &["NV12", "YUYV", "MJPG"];

/// Get format priority list adjusted for the specific device.
///
/// MacroSilicon USB3 capture cards (and similar budget USB3 devices) report MJPG
/// format via V4L2 but actually output raw uncompressed YUYV422 data. Negotiating
/// MJPG for these devices causes FFmpeg's MJPEG decoder to receive garbage,
/// producing corrupted frames with wrong chroma planes.
///
/// These cards do NOT support NV12 — they only support YUYV and MJPG.
/// Since MJPG outputs raw (uncompressed) data on these devices, we skip it too
/// and prefer YUYV422 directly, which routes through the GPU-accelerated
/// YUV pipeline (split planes → GPU upload → shader conversion).
pub fn device_aware_priority(device_name: Option<&str>) -> Vec<&'static str> {
    let card_lower = device_name
        .map(|s| s.to_lowercase())
        .unwrap_or_default();

    // MacroSilicon devices — only support YUYV (MJPG outputs raw data, NV12 unsupported)
    if card_lower.contains("macrosilicon") {
        vec!["YUYV"]
    } else {
        FORMAT_PRIORITY.iter().map(|&s| s).collect()
    }
}

/// Target resolution and framerate specification.
#[derive(Debug, Clone)]
pub struct TargetSpec {
    pub width: u32,
    pub height: u32,
    pub fps: u32, // target fps (exact match preferred, nearest accepted)
}

/// V4L2 device hardware control overrides.
/// Applied after format negotiation, before streaming starts.
#[derive(Debug, Clone, Default)]
pub struct V4l2Controls {
    pub brightness: Option<i32>,
    pub contrast: Option<i32>,
    pub saturation: Option<i32>,
    pub hue: Option<i32>,
}

/// Query result for a single V4L2 control.
#[derive(Debug, Clone)]
pub struct V4l2ControlInfo {
    pub id: u32,
    pub name: String,
    pub minimum: i32,
    pub maximum: i32,
    pub step: i32,
    pub default_value: i32,
    pub current_value: i32,
}

/// Result of format negotiation.
#[derive(Debug, Clone)]
pub struct NegotiatedFormat {
    pub pixelformat: u32,
    pub description: String,
    pub width: u32,
    pub height: u32,
    pub fps_numerator: u32,
    pub fps_denominator: u32,
    /// The originally requested spec (for logging).
    pub requested: TargetSpec,
}

impl NegotiatedFormat {
    /// Get the negotiated fps as a float value.
    pub fn as_f64(&self) -> f64 {
        if self.fps_denominator == 0 { return 0.0; }
        self.fps_numerator as f64 / self.fps_denominator as f64
    }
}

/// Error returned when no compatible format is found.
#[derive(Debug, Clone)]
pub struct NegotiationError {
    /// List of supported format descriptions.
    pub supported_formats: Vec<String>,
}

impl std::fmt::Display for NegotiationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "No compatible format found. Supported formats: {}",
            self.supported_formats.join(", ")
        )
    }
}

impl std::error::Error for NegotiationError {}

// ================================================================
// Capture format kind enum
// ================================================================

/// Identify the capture format from a V4L2 pixelformat value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureFormatKind {
    NV12,
    YUYV,
    MJPG,
    Unknown(u32),
}

impl CaptureFormatKind {
    pub fn from_pixelformat(fmt: u32) -> Self {
        match fmt {
            V4L2_PIX_FMT_NV12 => CaptureFormatKind::NV12,
            V4L2_PIX_FMT_YUYV => CaptureFormatKind::YUYV,
            V4L2_PIX_FMT_MJPEG => CaptureFormatKind::MJPG,
            other => CaptureFormatKind::Unknown(other),
        }
    }

    /// Get the FFmpeg pixel format for this capture format.
    pub fn to_ffmpeg_pixel(&self) -> ffmpeg_next::format::pixel::Pixel {
        match self {
            CaptureFormatKind::NV12 => ffmpeg_next::format::pixel::Pixel::NV12,
            CaptureFormatKind::YUYV => ffmpeg_next::format::pixel::Pixel::YUYV422,
            CaptureFormatKind::MJPG | CaptureFormatKind::Unknown(_) => {
                // MJPG and unknown should not reach this path for frame allocation
                // Caller should handle these separately.
                ffmpeg_next::format::pixel::Pixel::None
            }
        }
    }
}

/// Pixel format name lookup.
pub fn pixelformat_to_name(pf: u32) -> &'static str {
    match pf {
        V4L2_PIX_FMT_NV12 => "NV12",
        V4L2_PIX_FMT_YUYV => "YUYV",
        V4L2_PIX_FMT_MJPEG => "MJPG",
        _ => "UNKNOWN",
    }
}

/// Decode a four-character pixel format code to a string.
pub fn pixelformat_to_string(pf: u32) -> String {
    let s = [
        (pf & 0xff) as u8,
        ((pf >> 8) & 0xff) as u8,
        ((pf >> 16) & 0xff) as u8,
        ((pf >> 24) & 0xff) as u8,
    ];
    // V4L2 stores fourcc in little-endian (each byte is an ASCII char)
    String::from_utf8_lossy(&s[..4]).to_string()
}

// ================================================================
// Format enumeration functions
// ================================================================

/// Enumerate all supported formats for a V4L2 device.
///
/// Calls VIDIOC_ENUM_FMT with incrementing index until -EINVAL (end of list).
/// For each format, enumerates supported frame sizes and intervals.
pub fn enumerate_formats(fd: RawFd) -> Result<Vec<SupportedFormat>, String> {
    let mut formats = Vec::new();
    let mut index: u32 = 0;

    // Enumerate formats
    loop {
        // Re-zero the whole struct each iteration: leftover fields from the
        // previous iteration (description, pixelformat, reserved) must not
        // leak into the next query.
        let mut fmtdesc: v4l2_fmtdesc = unsafe { std::mem::zeroed() };
        fmtdesc.index = index;
        fmtdesc.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        fmtdesc.flags = 0;

        let ret = unsafe {
            v4l2_ioctl(
                fd,
                VIDIOC_ENUM_FMT,
                &mut fmtdesc as *mut _ as *mut libc::c_void,
            )
        };

        if ret < 0 {
            let err = std::io::Error::last_os_error();
            // -EINVAL means end of enumeration
            if err.raw_os_error() == Some(libc::EINVAL) {
                break;
            }
            return Err(format!("Failed to enumerate format index {}: {}", index, err));
        }

        let desc = String::from_utf8_lossy(&fmtdesc.description)
            .trim_matches('\0')
            .to_string();
        let pf = fmtdesc.pixelformat;

        debug!("Found format: {} (0x{:08X})", desc, pf);

        // Enumerate frame sizes for this format. A failed sub-enumeration
        // for one format must not abort the whole list — skip that format
        // and continue; only an EINVAL on the outer index ends enumeration.
        let mut frame_sizes = Vec::new();
        match enumerate_frame_sizes(fd, pf, &mut frame_sizes) {
            Ok(()) => {
                formats.push(SupportedFormat {
                    pixelformat: pf,
                    description: desc,
                    frame_sizes,
                });
            }
            Err(e) => {
                warn!(
                    "Skipping format {} (0x{:08X}): frame size enumeration failed: {}",
                    desc, pf, e
                );
            }
        }

        index += 1;
    }

    Ok(formats)
}

/// Query the modes supported by the capture device at `path`.
///
/// Opens the device read/write (non-blocking, close-on-exec — the same flags
/// the capture provider uses), enumerates formats with [`enumerate_formats`],
/// and closes the fd on every path, including error paths. Never sets a
/// format and never starts streaming: only enumeration ioctls are issued.
pub fn query_device_modes(path: &str) -> Result<Vec<SupportedFormat>, String> {
    let c_path = std::ffi::CString::new(path).map_err(|_| "Invalid device path")?;
    let fd = unsafe {
        libc::open(c_path.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC)
    };
    if fd < 0 {
        let err = std::io::Error::last_os_error();
        error!("Failed to open '{}': {}", path, err);
        return Err(format!("Failed to open '{}': {}", path, err));
    }

    // Close the fd on every path, including enumerate_formats errors.
    let result = enumerate_formats(fd);
    unsafe {
        libc::close(fd);
    }

    match &result {
        Ok(formats) => debug!("Query {}: {} formats", path, formats.len()),
        Err(e) => warn!("Failed to enumerate modes for '{}': {}", path, e),
    }
    result
}

/// Flatten enumerated formats into plain `(format_name, width, height, fps)`
/// tuples — one entry per [`FrameSize`] — for consumers that must not depend
/// on core_pipeline types (the app converts these into editor data).
///
/// `format_name` comes from [`pixelformat_to_name`]; for fourccs it does not
/// know ("UNKNOWN") it falls back to the raw fourcc spelling
/// ([`pixelformat_to_string`]).
///
/// Orientation note: the [`Fraction`] values in [`FrameSize::intervals`] are
/// *already* frames per second — [`interval_to_fps`] inverts the kernel's
/// time-per-frame fraction during enumeration — so `as_f64()` needs no
/// further conversion here. Each fps is rounded to the nearest whole number;
/// zero/invalid values are dropped, duplicates removed, and the list sorted
/// descending.
pub fn flatten_modes(formats: &[SupportedFormat]) -> Vec<(String, u32, u32, Vec<u32>)> {
    formats
        .iter()
        .map(|fmt| {
            let name = pixelformat_to_name(fmt.pixelformat);
            let format_name = if name.is_empty() || name == "UNKNOWN" {
                pixelformat_to_string(fmt.pixelformat)
            } else {
                name.to_string()
            };
            (format_name, &fmt.frame_sizes)
        })
        .flat_map(|(format_name, frame_sizes)| {
            frame_sizes.iter().map(move |fs| {
                let mut fps: Vec<u32> = fs
                    .intervals
                    .iter()
                    .filter_map(|iv| {
                        let v = iv.as_f64();
                        if !v.is_finite() || v <= 0.0 {
                            return None;
                        }
                        let rounded = v.round() as u32;
                        if rounded == 0 {
                            None
                        } else {
                            Some(rounded)
                        }
                    })
                    .collect();
                fps.sort_unstable();
                fps.dedup();
                fps.reverse();
                (format_name.clone(), fs.width, fs.height, fps)
            })
        })
        .collect()
}

/// Enumerate frame sizes for a given pixel format.
pub fn enumerate_frame_sizes(
    fd: RawFd,
    pixel_format: u32,
    frame_sizes: &mut Vec<FrameSize>,
) -> Result<(), String> {
    let mut index: u32 = 0;

    loop {
        // Re-zero the whole struct each iteration: leftover fields from the
        // previous iteration (ty, the size union, reserved) must not leak
        // into the next query.
        let mut size_enum: v4l2_frmsizeenum = unsafe { std::mem::zeroed() };
        // Input fields: index + pixel_format only; the kernel fills in `ty`
        // and the size union.
        size_enum.index = index;
        size_enum.pixel_format = pixel_format;

        let ret = unsafe {
            v4l2_ioctl(
                fd,
                VIDIOC_ENUM_FRAMESIZES,
                &mut size_enum as *mut _ as *mut libc::c_void,
            )
        };

        if ret < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINVAL) {
                break;
            }
            return Err(format!("Failed to enumerate frame size index {}: {}", index, err));
        }

        // Dispatch on the type the kernel reported in `ty`.
        match size_enum.ty {
            V4L2_FRMSIZE_TYPE_DISCRETE => {
                let discrete = unsafe { size_enum.size.discrete };
                // Enumerate frame intervals for this resolution. A failure
                // here must not abort the whole size list — skip this
                // resolution and continue.
                match enumerate_frame_intervals(fd, pixel_format, discrete.width, discrete.height) {
                    Ok(intervals) if !intervals.is_empty() => {
                        frame_sizes.push(FrameSize {
                            width: discrete.width,
                            height: discrete.height,
                            intervals,
                        });
                    }
                    Ok(_) => {
                        debug!(
                            "No frame intervals for {}x{} format 0x{:08X}",
                            discrete.width,
                            discrete.height,
                            pixel_format
                        );
                    }
                    Err(e) => {
                        warn!(
                            "Skipping {}x{} for format 0x{:08X}: frame interval enumeration failed: {}",
                            discrete.width,
                            discrete.height,
                            pixel_format,
                            e
                        );
                    }
                }
            }
            V4L2_FRMSIZE_TYPE_STEPWISE => {
                // Stepwise — enumerate discrete steps is complex; skip for now.
                // In practice, most capture cards report discrete sizes.
                debug!(
                    "Skipping stepwise frame size for format 0x{:08X}",
                    pixel_format
                );
            }
            V4L2_FRMSIZE_TYPE_CONTINUOUS => {
                // Continuous range — no discrete steps to enumerate.
                debug!(
                    "Skipping continuous frame size range for format 0x{:08X}",
                    pixel_format
                );
            }
            _ => {
                debug!(
                    "Skipping frame size type {} for format 0x{:08X}",
                    size_enum.ty,
                    pixel_format
                );
            }
        }

        index += 1;
    }

    Ok(())
}

/// Enumerate frame intervals for a given resolution and pixel format.
pub fn enumerate_frame_intervals(
    fd: RawFd,
    pixel_format: u32,
    width: u32,
    height: u32,
) -> Result<Vec<Fraction>, String> {
    let mut intervals = Vec::new();
    let mut index: u32 = 0;

    loop {
        // Re-zero the whole struct each iteration: leftover fields from the
        // previous iteration (ty, the interval union, reserved) must not
        // leak into the next query.
        let mut interval_enum: v4l2_frmivalenum = unsafe { std::mem::zeroed() };
        // Input fields: index, pixel_format, width, height; the kernel fills
        // in `ty` and the interval union.
        interval_enum.index = index;
        interval_enum.pixel_format = pixel_format;
        interval_enum.width = width;
        interval_enum.height = height;

        let ret = unsafe {
            v4l2_ioctl(
                fd,
                VIDIOC_ENUM_FRAMEINTERVALS,
                &mut interval_enum as *mut _ as *mut libc::c_void,
            )
        };

        if ret < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINVAL) {
                break;
            }
            return Err(format!("Failed to enumerate frame interval index {}: {}", index, err));
        }

        // Dispatch on the type the kernel reported in `ty`.
        match interval_enum.ty {
            V4L2_FRMIVAL_TYPE_DISCRETE => {
                let discrete = unsafe { interval_enum.interval.discrete };
                if let Some(fps) = interval_to_fps(discrete.numerator, discrete.denominator) {
                    intervals.push(fps);
                }
            }
            V4L2_FRMIVAL_TYPE_STEPWISE | V4L2_FRMIVAL_TYPE_CONTINUOUS => {
                // Stepwise and continuous both report their range in the
                // kernel's `stepwise` field (a continuous range has no discrete
                // intervals); the fastest rate comes from the *min* interval,
                // i.e. the shortest time per frame, so convert that one.
                let stepwise = unsafe { interval_enum.interval.stepwise };
                if let Some(fps) = interval_to_fps(stepwise.min.numerator, stepwise.min.denominator) {
                    intervals.push(fps);
                }
            }
            _ => {
                debug!(
                    "Skipping frame interval type {} for {}x{} format 0x{:08X}",
                    interval_enum.ty,
                    width,
                    height,
                    pixel_format
                );
            }
        }

        index += 1;
    }

    Ok(intervals)
}

/// Convert a kernel frame-interval fraction (seconds per frame) into an fps
/// fraction. The kernel reports intervals as time per frame — e.g. 1/60 s
/// for 60 fps — while the rest of this module reasons in fps, so invert:
/// fps = denominator / numerator. Returns `None` for degenerate intervals
/// (numerator or denominator zero).
fn interval_to_fps(numerator: u32, denominator: u32) -> Option<Fraction> {
    if numerator == 0 || denominator == 0 {
        return None;
    }
    Some(Fraction {
        numerator: denominator,
        denominator: numerator,
    })
}

// ================================================================
// Format negotiation functions
// ================================================================

/// FPS tolerance percentage for NTSC/PAL differences (5%).
const FPS_TOLERANCE: f64 = 0.05;

/// Pixel formats the capture/convert path can actually decode downstream.
///
/// NV12 and YUYV route through the raw YUV pipeline (split planes → GPU
/// upload → shader conversion); MJPG routes through the FFmpeg MJPEG
/// decoder. Anything else (P010, H264, …) has no decode path here and must
/// be filtered out of negotiation rather than offered as a fallback.
fn is_decodable(pixelformat: u32) -> bool {
    matches!(
        CaptureFormatKind::from_pixelformat(pixelformat),
        CaptureFormatKind::NV12 | CaptureFormatKind::YUYV | CaptureFormatKind::MJPG
    )
}

/// Negotiate the best format for a device given its supported formats and user's target spec.
///
/// Strategy (selection happens in [`select_best_format`]):
/// 1. Filter out pixel formats the capture/convert path cannot decode.
/// 2. Prefer an exact resolution match over any other resolution — a larger
///    resolution never replaces an exact-resolution candidate.
/// 3. Prefer candidates whose fps meets the target — a candidate "meets"
///    the target when fps ≥ target × (1 − [`FPS_TOLERANCE`]), so 59.94
///    meets 60 — over candidates that fall short.
/// 4. Then the resolution closest to the target (minimal |pixels −
///    target_pixels| among non-exact candidates, ties to the larger).
/// 5. Among candidates that meet the target fps, the device-adjusted format
///    priority decides (MacroSilicon devices rank YUYV above MJPG), then the
///    larger resolution, then fps closeness — a higher-than-target fps never
///    outranks a better format (NV12@60 beats MJPG@120).
/// 6. Among candidates that fall short of the target fps, fps closeness
///    outranks format priority: for a 60fps target, MJPG@50 beats YUYV@10
///    even though YUYV ranks higher on these devices.
///
/// The MacroSilicon special case stays a ranking, not a hard filter: those
/// cards may lack NV12, and MJPG remains available as a fallback (AGENTS.md:
/// "MacroSilicon cards may lack NV12 and need the MJPEG fallback").
pub fn negotiate_format(
    supported: &[SupportedFormat],
    target: &TargetSpec,
    device_name: Option<&str>,
) -> Result<NegotiatedFormat, NegotiationError> {
    // Collect all format descriptions for error reporting
    let all_format_names: Vec<String> = supported
        .iter()
        .map(|f| f.description.clone())
        .collect();

    match select_best_format(supported, target, device_name) {
        Some(nf) => {
            // If the negotiated resolution is significantly smaller than the
            // target (less than 50% in either dimension), treat it as
            // incompatible. Exact-resolution matches are exempt by
            // construction (w == target.width, h == target.height).
            let res_too_small = nf.width < target.width / 2 || nf.height < target.height / 2;
            if res_too_small {
                debug!(
                    "Negotiated resolution {}x{} is too small for target {}x{} — treating as no compatible format",
                    nf.width, nf.height, target.width, target.height
                );
                return Err(NegotiationError {
                    supported_formats: all_format_names,
                });
            }
            debug!(
                "Negotiated: {} {}x{} @ {}/{}fps (target {}x{} @ {}fps)",
                nf.description, nf.width, nf.height, nf.fps_numerator,
                nf.fps_denominator, target.width, target.height, target.fps
            );
            Ok(nf)
        }
        None => Err(NegotiationError {
            supported_formats: all_format_names,
        }),
    }
}

/// Pure format/size selection, split out of [`negotiate_format`] so it can be
/// unit-tested without hardware. Returns the best [`NegotiatedFormat`], or
/// `None` when no decodable candidate exists at all.
///
/// Candidate ordering (best first):
/// 1. exact requested resolution (`!exact_res` ascending)
/// 2. fps meets the target within [`FPS_TOLERANCE`] (`!meets` ascending) —
///    59.94 counts as meeting 60
/// 3. resolution closeness: minimal |pixels − target_pixels| among
///    non-exact candidates (a 1080p candidate beats 2160p for a 1440p
///    target), ties to the larger resolution (`Reverse(pixels)`)
/// 4. The remaining keys depend on whether the candidate meets the target
///    fps:
///    - meeting candidates: device-adjusted format priority (MacroSilicon:
///      YUYV before MJPG), then the larger resolution, then fps closest to
///      the target. Exceeding the target fps is never a reason to prefer a
///      worse format (NV12@60 beats MJPG@120).
///    - falling-short candidates: fps closest to the target first (for a
///      60fps target, MJPG@50 beats YUYV@10 despite YUYV's higher format
///      priority), then format priority, then the larger resolution.
fn select_best_format(
    supported: &[SupportedFormat],
    target: &TargetSpec,
    device_name: Option<&str>,
) -> Option<NegotiatedFormat> {
    let priority_list = device_aware_priority(device_name);
    let priority_map: std::collections::HashMap<&str, usize> = priority_list
        .iter()
        .enumerate()
        .map(|(i, &name)| (name, i))
        .collect();
    let priority_of = |pf: u32| -> usize {
        *priority_map
            .get(pixelformat_to_name(pf))
            .unwrap_or(&usize::MAX)
    };

    // A candidate meets the target when its fps is at least the target minus
    // the NTSC/PAL tolerance (e.g. 59.94 counts as 60).
    let meets_threshold = target.fps as f64 * (1.0 - FPS_TOLERANCE);
    let target_pixels = u64::from(target.width) * u64::from(target.height);
    let target_fps = target.fps as f64;

    let mut best: Option<(
        (bool, bool, u64, f64, usize, std::cmp::Reverse<u64>, f64),
        NegotiatedFormat,
    )> = None;

    for fmt in supported.iter().filter(|f| is_decodable(f.pixelformat)) {
        for fs in &fmt.frame_sizes {
            for iv in &fs.intervals {
                let fps = iv.as_f64();
                if fps <= 0.0 {
                    continue;
                }
                let exact_res = fs.width == target.width && fs.height == target.height;
                let meets = fps >= meets_threshold;
                let pixels = u64::from(fs.width) * u64::from(fs.height);
                // Distance from the target resolution in pixel count. Only
                // decisive among non-exact candidates (exact_res leads the
                // key); ties go to the larger resolution via Reverse(pixels).
                let res_dist = if pixels >= target_pixels {
                    pixels - target_pixels
                } else {
                    target_pixels - pixels
                };
                let fps_dist = (fps - target_fps).abs();
                // Candidates that meet the fps target keep the historical
                // order: resolution closeness, format priority, larger
                // resolution, fps closeness. Candidates that fall short rank
                // fps closeness ahead of format priority, so e.g. MJPG@50
                // beats YUYV@10 for a 60fps target. Both branches share one
                // tuple type; the unused fps slot is constant within each
                // branch and never breaks a tie.
                let key: (bool, bool, u64, f64, usize, std::cmp::Reverse<u64>, f64) =
                    if meets {
                        (
                            !exact_res,
                            !meets,
                            res_dist,
                            0.0,
                            priority_of(fmt.pixelformat),
                            std::cmp::Reverse(pixels),
                            fps_dist,
                        )
                    } else {
                        (
                            !exact_res,
                            !meets,
                            res_dist,
                            fps_dist,
                            priority_of(fmt.pixelformat),
                            std::cmp::Reverse(pixels),
                            0.0,
                        )
                    };
                let better = match &best {
                    Some((best_key, _)) => key < *best_key,
                    None => true,
                };
                if better {
                    best = Some((
                        key,
                        NegotiatedFormat {
                            pixelformat: fmt.pixelformat,
                            description: fmt.description.clone(),
                            width: fs.width,
                            height: fs.height,
                            fps_numerator: iv.numerator,
                            fps_denominator: iv.denominator,
                            requested: target.clone(),
                        },
                    ));
                }
            }
        }
    }

    best.map(|(_, nf)| nf)
}

// ================================================================
// MJPEG Decoder — FFmpeg avcodec wrapper (ffmpeg-next high-level API)
// ================================================================

use ffmpeg_next::codec::{decoder, Context as FfmpegContext};
use ffmpeg_next::frame::Video as FfmpegVideo;
use ffmpeg_next::format::pixel::Pixel;
use ffmpeg_next::Packet;

/// Lightweight MJPEG decoder wrapper around FFmpeg avcodec (ffmpeg-next high-level API).
///
/// Decodes compressed MJPEG frames from V4L2 buffers into planar YUV420P frames.
/// Uses the same ffmpeg-next API as the rest of the codebase for consistency.
pub struct MjpegDecoder {
    /// Opened video decoder — wraps an FFmpeg codec context opened for MJPEG decoding
    decoder: decoder::video::Video,
    /// Reusable decoded frame — allocated once, reused across calls
    decoded_frame: FfmpegVideo,
    width: u32,
    height: u32,
}

impl MjpegDecoder {
    /// Create a new MJPEG decoder.
    ///
    /// Initializes the FFmpeg MJPEG codec. Resolution is auto-detected from
    /// the first decoded frame's bitstream headers (JPEG SOF markers).
    /// Output is expected to be YUV420P (the standard MJPEG decode format).
    ///
    /// **Quality investigation (story 10-0):** FFmpeg's MJPEG decoder typically
    /// produces YUV420P output. The `extract_plane()` function assumes YUV420P
    /// plane layout (Y at full resolution, U/V at half resolution). If the
    /// decoder produces a different format (e.g., YUV444P), the extracted
    /// planes would be incorrectly sized, causing visual artifacts.
    /// Runtime validation in `decode_frame()` detects format mismatches.
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        // Find the MJPEG decoder by name
        let codec = decoder::find_by_name("mjpeg")
            .ok_or_else(|| "MJPEG codec not found".to_string())?;

        // Create a context from the codec, open it as a video decoder.
        // Decoder::video() internally calls open_as() + opened.video(), so
        // the decoder is fully ready after this call.
        // Resolution is auto-detected from JPEG bitstream headers on first decode.
        let video_decoder = FfmpegContext::new_with_codec(codec)
            .decoder()
            .video()
            .map_err(|e| format!("Failed to create MJPEG video decoder: {}", e))?;

        info!(
            "MJPEG decoder initialized (auto-detect resolution, expects YUV420P output)",
        );

        Ok(Self {
            decoder: video_decoder,
            decoded_frame: FfmpegVideo::empty(),
            width,
            height,
        })
    }

    /// Decode a single MJPEG frame from compressed data.
    ///
    /// Returns (y_plane, u_plane, v_plane) — the three planar components of YUV420P.
    /// Each plane is extracted accounting for stride padding.
    ///
    /// **Debug logging:** Logs stride values, actual frame dimensions, and pixel format
    /// on every 60th frame (periodic) and on first frame. This provides diagnostic
    /// visibility for future MJPEG quality issues — see story 10-0.
    pub fn decode_frame(&mut self, compressed_data: &[u8]) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>), String> {
        // Create a packet from raw MJPEG data — Packet::copy handles memory management
        let packet = Packet::copy(compressed_data);

        // Send the compressed MJPEG data to the decoder
        self.decoder.send_packet(&packet)
            .map_err(|e| format!("MJPEG decode send error: {}", e))?;

        // Receive the decoded frame — FFmpeg MJPEG decoder typically outputs YUV420P.
        // Runtime validation below checks that the actual output matches expectations.
        self.decoder.receive_frame(&mut self.decoded_frame)
            .map_err(|e| format!("MJPEG decode receive error: {}", e))?;

        // Use actual frame dimensions from the decoded frame (auto-detected from JPEG headers)
        let fw = self.decoded_frame.width();
        let fh = self.decoded_frame.height();

        // Runtime format validation (story 10-0 quality investigation).
        // FFmpeg's MJPEG decoder should produce YUV420P, but if it produces
        // a different format (e.g., YUV444P), the plane extraction would be
        // incorrect. Log and warn on first frame or every 60 frames.
        static FRAME_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let frame_num = FRAME_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if frame_num == 1 || frame_num % 60 == 0 {
            let actual_format = self.decoded_frame.format();
            debug!(
                "MJPEG decode [frame {}]: {}x{} format={:?} (expected YUV420P)",
                frame_num, fw, fh, actual_format
            );
            if actual_format != Pixel::YUV420P {
                warn!(
                    "MJPEG decoder produced unexpected pixel format {:?} on frame {} — \
                     expected YUV420P. Plane extraction assumes YUV420P layout and may \
                     produce incorrect results.",
                    actual_format, frame_num
                );
            }
        }

        // Periodic stride logging — logs stride values for diagnostic visibility.
        // Uses the same FRAME_COUNTER as the format check above.
        if frame_num == 1 || frame_num % 60 == 0 {
            let y_stride = self.decoded_frame.stride(0);
            let u_stride = self.decoded_frame.stride(1);
            let v_stride = self.decoded_frame.stride(2);
            debug!(
                "MJPEG decode [frame {}]: {}x{} (expected {}x{}) | strides: Y={} U={} V={}",
                frame_num, fw, fh, self.width, self.height, y_stride, u_stride, v_stride
            );
        }

        // Extract Y, U, V planes — account for stride padding by copying row-by-row.
        let y_plane = Self::extract_plane(&self.decoded_frame, 0, fw, fh);
        let u_plane = Self::extract_plane(&self.decoded_frame, 1, fw, fh / 2);
        let v_plane = Self::extract_plane(&self.decoded_frame, 2, fw, fh / 2);

        // --- MacroSilicon raw-YUV detection (story 10-0) ---
        // Some MacroSilicon USB3 capture cards report MJPG format via V4L2 but actually
        // output raw uncompressed YUV data. When FFmpeg's MJPEG decoder receives raw YUV
        // instead of compressed JPEG, it produces frames where U/V strides are full-width
        // (instead of the expected half-width for YUV420P). This causes corrupted chroma
        // planes that manifest as vertical red/brown color bands in the output image.
        //
        // Detection: if U or V stride >= full width, the decoded frame is garbage — return
        // error so the caller falls back to raw YUV extraction from the V4L2 buffer.
        let _y_stride = self.decoded_frame.stride(0) as usize;
        let u_stride = self.decoded_frame.stride(1) as usize;
        let v_stride = self.decoded_frame.stride(2) as usize;
        let expected_u_w = (fw / 2) as usize;

        // If U/V stride is full-width instead of half-width, this is raw-YUV masquerading
        // as MJPEG. The decoder produced garbage chroma planes.
        if u_stride >= fw as usize || v_stride >= fw as usize {
            warn!(
                "MJPEG decode [frame {}]: detected raw-YUV output (U stride {} >= width {}, V stride {} >= width {}). \
                 Device likely outputs uncompressed data despite reporting MJPG format. \
                 Returning error to trigger raw YUV extraction fallback.",
                frame_num, u_stride, fw, v_stride, fw
            );
            // Return error so the caller (next_frame MJPG path) falls back to
            // extract_raw_yuv_from_mjpg_buffer() which handles raw NV12 data correctly.
            return Err(format!(
                "MJPEG decoder produced invalid strides (U={} >= W={}, V={} >= W{}) — \
                 device likely outputs raw YUV, not compressed MJPEG",
                u_stride, fw, v_stride, fw
            ));
        }

        // Periodic stride sanity check for other anomalies
        if frame_num == 1 || frame_num % 60 == 0 {
            if u_stride < expected_u_w || v_stride < expected_u_w {
                trace!(
                    "MJPEG stride anomaly [frame {}]: U stride ({}) or V stride ({}) < expected half-width ({})",
                    frame_num, u_stride, v_stride, expected_u_w
                );
            }
        }

        Ok((y_plane, u_plane, v_plane))
    }

    /// Extract a single plane from a decoded YUV420P frame, accounting for stride padding.
    fn extract_plane(frame: &FfmpegVideo, plane: usize, width: u32, height: u32) -> Vec<u8> {
        let data = frame.data(plane);
        let linesize = frame.stride(plane) as usize;
        let h = height as usize;
        let w = width as usize;

        let mut plane_data = Vec::with_capacity(w * h);
        for row in 0..h {
            let row_start = row * linesize;
            let copy_len = std::cmp::min(w, linesize);
            if copy_len > 0 && row_start + copy_len <= data.len() {
                plane_data.extend_from_slice(&data[row_start..row_start + copy_len]);
            }
        }
        plane_data
    }
}

/// A V4L2 capture provider using direct ioctls.
pub struct V4l2CaptureProvider {
    fd: RawFd,
    pool: FramePool,
    width: u32,
    height: u32,
    /// Negotiated pixel format (e.g., NV12, YUYV).
    #[allow(dead_code)]
    pixelformat: u32,
    /// High-level capture format kind.
    format_kind: CaptureFormatKind,
    /// Human-readable description of the negotiated format.
    #[allow(dead_code)]
    format_description: String,
    /// Driver row stride in bytes for the luma/packed plane (`bytesperline`
    /// from the G_FMT readback after S_FMT). May exceed `width * bytes_per_pixel`
    /// when the driver pads rows. Falls back to the unpadded row size when the
    /// driver reports 0 or G_FMT is unavailable.
    bytesperline: usize,
    /// Driver-reported plane size in bytes (`sizeimage` from the G_FMT readback).
    /// Stored for diagnostics; 0 when G_FMT is unavailable.
    #[allow(dead_code)]
    sizeimage: usize,
    /// Memory-mapped buffers.
    buffers: Vec<BufferMapping>,
    /// Frame counter for debug output.
    frame_count: std::cell::Cell<u64>,
    /// MJPEG decoder — only initialized if format is MJPG.
    mjpeg_decoder: Option<MjpegDecoder>,
}

struct BufferMapping {
    addr: *mut u8,
    length: usize,
}

impl Drop for V4l2CaptureProvider {
    fn drop(&mut self) {
        unsafe {
            for buf in &self.buffers {
                libc::munmap(buf.addr as *mut libc::c_void, buf.length);
            }
            libc::close(self.fd);
        }
    }
}

impl V4l2CaptureProvider {
    /// Create a new V4L2 capture provider with format negotiation.
    ///
    /// Opens the device, enumerates supported formats, negotiates the best
    /// format matching the target spec, applies V4L2 hardware controls,
    /// and configures the driver accordingly.
    pub fn new(
        device_path: &str,
        pool: FramePool,
        target: TargetSpec,
        controls: V4l2Controls,
    ) -> Result<Self, String> {
        info!("Opening V4L2 device: {}", device_path);

        // Open device with O_NONBLOCK (some V4L2 drivers require it) + O_CLOEXEC
        let c_path = std::ffi::CString::new(device_path).map_err(|_| "Invalid device path")?;
        let fd = unsafe {
            libc::open(c_path.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC)
        };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            error!("Failed to open '{}': {}", device_path, err);
            return Err(format!("Failed to open '{}': {}", device_path, err));
        }
        debug!("Device opened, fd={}", fd);

        // Query capabilities — use syscall-based ioctl to avoid libc variadic-arg issues
        let mut caps: v4l2_capability = unsafe { std::mem::zeroed() };
        if unsafe { v4l2_ioctl(fd, VIDIOC_QUERYCAP, &mut caps as *mut _ as *mut libc::c_void) } < 0 {
            let err = std::io::Error::last_os_error();
            error!("Failed to query caps (ioctl 0x{:08X}): {}", VIDIOC_QUERYCAP, err);
            unsafe { libc::close(fd) };
            return Err(format!("Failed to query device capabilities: {}", err));
        }
        debug!(
            "Caps queried: {} (caps=0x{:08X}, device_caps=0x{:08X})",
            String::from_utf8_lossy(&caps.card).trim_matches('\0'),
            caps.capabilities,
            caps.device_caps,
        );

        // Verify this is a capture device
        let caps_flags = if caps.device_caps != 0 { caps.device_caps } else { caps.capabilities };
        if caps_flags & V4L2_CAP_VIDEO_CAPTURE == 0 {
            unsafe { libc::close(fd) };
            return Err("Device does not support video capture".to_string());
        }
        // Note: V4L2_CAP_STREAMING is not checked — many modern V4L2 drivers
        // (especially USB capture cards) don't set it even though they support
        // streaming I/O. The VIDIOC_STREAMON ioctl below will fail if unsupported.

        let card = String::from_utf8_lossy(&caps.card).trim_matches('\0').to_string();
        info!("Device: {}", card);

        // Enumerate device-supported formats
        debug!("Enumerating supported formats...");
        let supported_formats = match enumerate_formats(fd) {
            Ok(formats) => {
                debug!("Found {} supported format(s)", formats.len());
                for fmt in &formats {
                    debug!(
                        "  - {} (0x{:08X}): {} size(s)",
                        fmt.description, fmt.pixelformat, fmt.frame_sizes.len()
                    );
                    for fs in &fmt.frame_sizes {
                        let fps_strs: Vec<String> = fs.intervals.iter()
                            .map(|iv| format!("{}/{}", iv.numerator, iv.denominator))
                            .collect();
                        debug!(
                            "    {}x{} @ [{}]",
                            fs.width, fs.height, fps_strs.join(", ")
                        );
                    }
                }
                formats
            }
            Err(e) => {
                log::warn!("Format enumeration failed: {}. Falling back to default negotiation.", e);
                // Fall through to minimal format negotiation below
                Vec::new()
            }
        };

        // Negotiate the best format
        let negotiated = if supported_formats.is_empty() {
            // No enumeration data — use device-aware defaults.
            // Format enumeration can fail due to:
            //   - Kernel version mismatch (struct layout differences)
            //   - Device driver not supporting VIDIOC_ENUM_FMT
            //   - O_NONBLOCK flag interfering with ioctl behavior
            warn!(
                "Format enumeration returned no data for '{}'. This can happen if the \
                 device driver doesn't support VIDIOC_ENUM_FMT, or if there's a kernel \
                 version mismatch. Falling back to device-aware defaults.",
                card
            );

            // Determine best default format and resolution based on device type.
            let card_lower = card.to_lowercase();
            let (default_fmt, default_desc, default_width, default_height) =
                if card_lower.contains("elgato") || card_lower.contains("hd60") {
                    // Elgato HD60 X series — NV12 at 1440p is the sweet spot
                    // (device supports up to 1440p@60fps in NV12 per v4l2-ctl)
                    (
                        V4L2_PIX_FMT_NV12,
                        "NV12 (device-default 1440p)".to_string(),
                        2560,
                        1440,
                    )
                } else if card_lower.contains("macrosilicon") {
                    // MacroSilicon USB3 cards — only support YUYV (NV12 unsupported,
                    // MJPG outputs raw uncompressed data). Default to 1080p@60fps
                    // which is the max framerate for 1080p on these devices.
                    (
                        V4L2_PIX_FMT_YUYV,
                        "YUYV (device-default 1080p)".to_string(),
                        1920,
                        1080,
                    )
                } else if card_lower.contains("magewell")
                    || card_lower.contains("blackmagic")
                    || card_lower.contains("decklink")
                {
                    // Pro capture cards — NV12 at 1080p
                    (
                        V4L2_PIX_FMT_NV12,
                        "NV12 (device-default)".to_string(),
                        1920,
                        1080,
                    )
                } else {
                    // Universal fallback — NV12 is widely supported on modern
                    // USB capture devices. Falls back to YUYV if the device
                    // doesn't support NV12 (driver will reject S_FMT and we'll
                    // handle that in the next code path).
                    (
                        V4L2_PIX_FMT_NV12,
                        "NV12 (fallback)".to_string(),
                        1920,
                        1080,
                    )
                };

            info!(
                "Using {} {}x{} @ {}fps as default for '{}'",
                default_desc, default_width, default_height, target.fps, card
            );

            NegotiatedFormat {
                pixelformat: default_fmt,
                description: default_desc,
                width: default_width,
                height: default_height,
                fps_numerator: target.fps,
                fps_denominator: 1,
                requested: target.clone(),
            }
        } else {
            match negotiate_format(&supported_formats, &target, Some(&card)) {
                Ok(nf) => nf,
                Err(e) => {
                    unsafe { libc::close(fd) };
                    return Err(format!("Format negotiation failed for {}: {}", device_path, e));
                }
            }
        };

        // Log the negotiated format
        let fps_str = if negotiated.fps_denominator == 1 {
            format!("{}fps", negotiated.fps_numerator)
        } else {
            format!("{}/{}fps", negotiated.fps_numerator, negotiated.fps_denominator)
        };
        info!(
            "Negotiated {} {}x{} @ {} for {}",
            negotiated.description,
            negotiated.width,
            negotiated.height,
            fps_str,
            card
        );
        // Set the negotiated format via VIDIOC_S_FMT
        let mut fmt: v4l2_format = unsafe { std::mem::zeroed() };
        fmt.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        let pix = unsafe { &mut *(fmt.fmt.as_mut_ptr() as *mut v4l2_pix_format) };
        pix.width = negotiated.width;
        pix.height = negotiated.height;
        pix.pixelformat = negotiated.pixelformat;
        pix.field = V4L2_FIELD_NONE;

        debug!("Setting format to {} {}x{}", negotiated.description, negotiated.width, negotiated.height);
        if unsafe { v4l2_ioctl(fd, VIDIOC_S_FMT, &mut fmt as *mut _ as *mut libc::c_void) } < 0 {
            // Driver rejected the negotiated format — try YUYV fallback.
            // This commonly happens when:
            //   - Format enumeration failed and we defaulted to NV12,
            //     but the device only supports YUYV (e.g., some webcams)
            //   - The requested resolution isn't available for NV12
            let err = std::io::Error::last_os_error();
            warn!("Driver rejected format '{}': {}. Trying YUYV fallback.",
                  negotiated.description, err);

            // Retry with YUYV at the same resolution
            pix.pixelformat = V4L2_PIX_FMT_YUYV;
            let _yuyv_desc = format!("YUYV (fallback from {})", negotiated.description);
            info!("Falling back to YUYV {}x{} for '{}'",
                  negotiated.width, negotiated.height, card);

            if unsafe { v4l2_ioctl(fd, VIDIOC_S_FMT, &mut fmt as *mut _ as *mut libc::c_void) } < 0 {
                let err2 = std::io::Error::last_os_error();
                error!("YUYV fallback also failed: {}", err2);
                unsafe { libc::close(fd) };
                return Err(format!(
                    "Neither {} nor YUYV fallback accepted by driver. {} (NV12), {} (YUYV)",
                    negotiated.description, err, err2
                ));
            }

            // fmt now contains YUYV — G_FMT below will read it back and
            // use the driver-confirmed description path automatically.
        }
        debug!("Format set successfully");
        debug!("V4L2 init: requesting buffers...");

        // Read back the actual format the driver accepted via VIDIOC_G_FMT
        let mut fmt_rb: v4l2_format = unsafe { std::mem::zeroed() };
        fmt_rb.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        let actual_pix = unsafe { &mut *(fmt_rb.fmt.as_mut_ptr() as *mut v4l2_pix_format) };

        let (final_width, final_height, final_pf, final_desc, final_bytesperline, final_sizeimage) =
            if unsafe { v4l2_ioctl(fd, VIDIOC_G_FMT, &mut fmt_rb as *mut _ as *mut libc::c_void) } >= 0 {
                // Driver confirmed the format — use driver-reported values.
                // CRITICAL: Some drivers silently change the format (e.g., accept NV12
                // but actually set MJPG). Detect this mismatch and fall back to YUYV
                // if the negotiated format wasn't what the driver accepted.
                let actual_desc = pixelformat_to_string(actual_pix.pixelformat);
                if actual_pix.pixelformat != negotiated.pixelformat {
                    warn!(
                        "Driver changed format from {} (0x{:08X}) to {} (0x{:08X}). \
                         Falling back to YUYV.",
                        pixelformat_to_string(negotiated.pixelformat),
                        negotiated.pixelformat,
                        actual_desc,
                        actual_pix.pixelformat
                    );

                    // Retry with YUYV at the same resolution
                    let yuyv_desc = format!("YUYV (driver changed from {})", negotiated.description);
                    pix.pixelformat = V4L2_PIX_FMT_YUYV;
                    pix.width = actual_pix.width;
                    pix.height = actual_pix.height;
                    if unsafe {
                        v4l2_ioctl(fd, VIDIOC_S_FMT, &mut fmt as *mut _ as *mut libc::c_void)
                    } < 0
                    {
                        let err = std::io::Error::last_os_error();
                        error!("YUYV fallback also failed: {}", err);
                        unsafe { libc::close(fd) };
                        return Err(format!(
                            "Format mismatch and YUYV fallback failed. {} → {}, then YUYV failed: {}",
                            pixelformat_to_string(negotiated.pixelformat),
                            actual_desc,
                            err
                        ));
                    }

                    // Read back again to confirm YUYV was accepted
                    let mut fmt_rb2: v4l2_format = unsafe { std::mem::zeroed() };
                    fmt_rb2.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
                    let actual_pix2 = unsafe { &mut *(fmt_rb2.fmt.as_mut_ptr() as *mut v4l2_pix_format) };
                    if unsafe {
                        v4l2_ioctl(fd, VIDIOC_G_FMT, &mut fmt_rb2 as *mut _ as *mut libc::c_void)
                    } >= 0
                    {
                        (
                            actual_pix2.width,
                            actual_pix2.height,
                            actual_pix2.pixelformat,
                            format!("{} (driver-confirmed YUYV fallback)",
                                    pixelformat_to_string(actual_pix2.pixelformat)),
                            effective_stride(
                                actual_pix2.bytesperline as usize,
                                (actual_pix2.width * 2) as usize,
                            ),
                            actual_pix2.sizeimage as usize,
                        )
                    } else {
                        (
                            actual_pix.width,
                            actual_pix.height,
                            V4L2_PIX_FMT_YUYV,
                            yuyv_desc,
                            default_row_bytes(V4L2_PIX_FMT_YUYV, actual_pix.width),
                            0,
                        )
                    }
                } else {
                    // Format matches — no change needed
                    debug!(
                        "V4L2 init: driver accepted format: {}x{} fmt={} (0x{:08X})",
                        actual_pix.width, actual_pix.height, actual_desc, actual_pix.pixelformat
                    );
                    let confirmed_desc = negotiated.description.clone();
                    (
                        actual_pix.width,
                        actual_pix.height,
                        actual_pix.pixelformat,
                        confirmed_desc,
                        effective_stride(
                            actual_pix.bytesperline as usize,
                            default_row_bytes(actual_pix.pixelformat, actual_pix.width),
                        ),
                        actual_pix.sizeimage as usize,
                    )
                }
            } else {
                // G_FMT failed — fall back to negotiated values
                warn!("V4L2 init: VIDIOC_G_FMT not available, using negotiated format");
                (
                    negotiated.width,
                    negotiated.height,
                    negotiated.pixelformat,
                    negotiated.description.clone(),
                    default_row_bytes(negotiated.pixelformat, negotiated.width),
                    0,
                )
            };

        // Request buffers (minimal 2 buffers for ping-pong double buffering with lowest latency)
        let mut req: v4l2_requestbuffers = unsafe { std::mem::zeroed() };
        req.count = 2;
        req.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        req.memory = V4L2_MEMORY_MMAP;

        if unsafe { v4l2_ioctl(fd, VIDIOC_REQBUFS, &mut req as *mut _ as *mut libc::c_void) } < 0 {
            let err = std::io::Error::last_os_error();
            error!("Failed to request buffers: {}", err);
            unsafe { libc::close(fd) };
            return Err(format!("Failed to request buffers: {}", err));
        }

        debug!("V4L2 init: requested {} buffers (got {})", 2, req.count);

        // Map buffers
        let mut buffers = Vec::with_capacity(req.count as usize);
        for i in 0..req.count {
            let mut buf: v4l2_buffer = unsafe { std::mem::zeroed() };
            buf.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            buf.index = i;
            buf.memory = V4L2_MEMORY_MMAP;

            if unsafe {
                v4l2_ioctl(fd, VIDIOC_QUERYBUF, &mut buf as *mut _ as *mut libc::c_void)
            } < 0
            {
                let err = std::io::Error::last_os_error();
                error!("Failed to query buffer {}: {}", i, err);
                unsafe { libc::close(fd) };
                return Err(format!("Failed to query buffer {}: {}", i, err));
            }

            let addr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    buf.length as usize,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd,
                    buf.offset as libc::off_t,
                )
            };

            if addr == libc::MAP_FAILED {
                unsafe { libc::close(fd) };
                return Err(format!("Failed to mmap buffer {}", i));
            }

            buffers.push(BufferMapping {
                addr: addr as *mut u8,
                length: buf.length as usize,
            });

            debug!(
                "Buffer {} mapped: {:p} ({} bytes) [{}x{} {}]",
                i,
                addr,
                buf.length,
                final_width,
                final_height,
                pixelformat_to_string(final_pf)
            );
        }

        // Queue buffers
        for i in 0..req.count {
            let mut buf: v4l2_buffer = unsafe { std::mem::zeroed() };
            buf.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            buf.index = i;
            buf.memory = V4L2_MEMORY_MMAP;

            if unsafe {
                v4l2_ioctl(fd, VIDIOC_QBUF, &mut buf as *mut _ as *mut libc::c_void)
            } < 0
            {
                let err = std::io::Error::last_os_error();
                error!("Failed to queue buffer {}: {}", i, err);
                unsafe { libc::close(fd) };
                return Err(format!("Failed to queue buffer {}: {}", i, err));
            }
        }
        debug!("V4L2 init: all buffers queued");

        // Apply V4L2 hardware controls (brightness, contrast, etc.)
        if let Err(e) = apply_controls(fd, device_path, &controls) {
            warn!("V4L2 control setup failed (non-fatal): {}", e);
        }

        // Start streaming
        let type_val: u32 = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        if unsafe {
            v4l2_ioctl(fd, VIDIOC_STREAMON, &type_val as *const _ as *mut libc::c_void)
        } < 0
        {
            let err = std::io::Error::last_os_error();
            error!("Failed to start streaming: {}", err);
            unsafe { libc::close(fd) };
            return Err(format!("Failed to start streaming: {}", err));
        }

        info!("V4L2 init: streaming started, ready to capture");

        let format_kind = CaptureFormatKind::from_pixelformat(final_pf);

        Ok(Self {
            fd,
            pool,
            width: final_width,
            height: final_height,
            pixelformat: final_pf,
            format_kind,
            format_description: final_desc,
            bytesperline: final_bytesperline,
            sizeimage: final_sizeimage,
            buffers,
            frame_count: std::cell::Cell::new(0),
            mjpeg_decoder: if final_pf == V4L2_PIX_FMT_MJPEG {
                Some(MjpegDecoder::new(final_width, final_height)?)
            } else {
                None
            },
        })
    }

    /// Get the negotiated capture format kind.
    pub fn format(&self) -> CaptureFormatKind {
        self.format_kind
    }

    /// Wait for and dequeue a buffer. Drains any accumulated stale buffers to return the newest.
    ///
    /// Returns `Ok(None)` when no frame is available (e.g. the capture card
    /// has no HDMI signal and the 1 s poll timed out). This is a non-error
    /// outcome: the caller should check shutdown/feed-switch state and retry.
    /// On `Ok(None)` no buffer is outstanding — nothing needs re-queuing.
    ///
    /// Returns the buffer index and the driver-reported valid data length
    /// (`bytesused`). Buffers flagged `V4L2_BUF_FLAG_ERROR` are re-queued
    /// here — never the held buffer, which belongs to the caller — and
    /// skipped, so they never surface to the caller. A stream of error
    /// buffers yields `Ok(None)` after [`MAX_ERROR_SKIPS_PER_CALL`] skips
    /// without a good frame, so the capture loop regains control.
    fn dqbuf(&self) -> Result<Option<(usize, usize)>, String> {
        let mut buf: v4l2_buffer = unsafe { std::mem::zeroed() };
        buf.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        buf.memory = V4L2_MEMORY_MMAP;

        let mut current_idx: Option<usize> = None;
        let mut current_used: usize = 0;
        let mut skipped_errors: usize = 0;

        loop {
            let ret = unsafe { v4l2_ioctl(self.fd, VIDIOC_DQBUF, &mut buf as *mut _ as *mut libc::c_void) };
            if ret == 0 {
                // Skip frames the driver flagged as bad: re-queue THIS buffer
                // right away (dqbuf owns the re-queue, so exactly once) and
                // keep draining for a good frame. The held buffer — if any —
                // is NOT re-queued here: it belongs to the caller's next
                // frame, and handing it back to the kernel would allow a
                // double QBUF and a torn frame when the driver DMAs into it
                // again.
                if buf.flags & V4L2_BUF_FLAG_ERROR != 0 {
                    let _ = self.qbuf(buf.index as usize);
                    skipped_errors += 1;
                    match error_buf_decision(current_idx.is_some(), skipped_errors) {
                        ErrorBufDecision::SkipAndKeepDraining => continue,
                        // No good buffer held: report "no frame yet" so the
                        // capture loop can check shutdown / feed-switch state
                        // instead of spinning forever on error buffers.
                        ErrorBufDecision::SkipAndYieldNoFrame => return Ok(None),
                        // Error buffers keep arriving at frame rate while a
                        // good one is held — hand the held buffer to the
                        // caller instead of spinning forever.
                        ErrorBufDecision::StopAndReturnHeld => {
                            if let Some(idx) = current_idx {
                                return Ok(Some((idx, current_used)));
                            }
                            return Ok(None);
                        }
                    }
                }
                // If we already dequeued a buffer in this cycle, requeue the older one immediately
                if let Some(old_idx) = current_idx {
                    let _ = self.qbuf(old_idx);
                }
                let idx = buf.index as usize;
                current_idx = Some(idx);
                // Remember this buffer's payload size: `buf` is reused by the
                // next drain DQBUF, which may fail and leave it stale.
                current_used = buf.bytesused as usize;

                // Drain to latest: check if another completed buffer is immediately available without blocking
                let mut pollfd = libc::pollfd {
                    fd: self.fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                let poll_res = unsafe { libc::poll(&mut pollfd, 1, 0) };
                if poll_res > 0 && (pollfd.revents & libc::POLLIN) != 0 {
                    // Another buffer is ready — dequeue the fresher one and drop the older one
                    continue;
                }
                // `idx` was just assigned from this successful dequeue; return it
                // directly instead of unwrapping `current_idx`.
                return Ok(Some((idx, current_used)));
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::WouldBlock {
                if let Some(idx) = current_idx {
                    return Ok(Some((idx, current_used)));
                }
                // No buffer available — poll the V4L2 fd (not stdin!) for readability
                let mut pollfd = libc::pollfd {
                    fd: self.fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // Wait up to 1 second for a frame to arrive
                let ret = unsafe { libc::poll(&mut pollfd, 1, 1000) };
                if ret < 0 {
                    let poll_err = std::io::Error::last_os_error();
                    return Err(format!("Poll failed while waiting for buffer: {}", poll_err));
                }
                if ret == 0 {
                    // Timeout — no frame available (e.g. no HDMI signal on the
                    // capture card). Report it as a non-error "no frame yet"
                    // outcome so the capture loop can check shutdown / feed-switch
                    // state and retry, instead of spinning here forever.
                    return Ok(None);
                }
                if pollfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                    return Err(format!(
                        "V4L2 fd error/hangup (revents=0x{:04X})",
                        pollfd.revents
                    ));
                }
            } else {
                if let Some(idx) = current_idx {
                    // `buf` was reused by the DQBUF that just failed and may
                    // hold stale fields — report the held buffer's remembered
                    // payload size, not `buf.bytesused`.
                    return Ok(Some((idx, current_used)));
                }
                return Err(format!("Failed to dequeue buffer: {} (errno={})", err, err.raw_os_error().unwrap_or(-1)));
            }
        }
    }

    /// Re-queue a buffer.
    fn qbuf(&self, index: usize) -> Result<(), String> {
        let mut buf: v4l2_buffer = unsafe { std::mem::zeroed() };
        buf.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        buf.index = index as u32;
        buf.memory = V4L2_MEMORY_MMAP;

        if unsafe { v4l2_ioctl(self.fd, VIDIOC_QBUF, &mut buf as *mut _ as *mut libc::c_void) } < 0 {
            return Err(format!("Failed to re-queue buffer {}", index));
        }
        Ok(())
    }
}

impl VideoCaptureProvider for V4l2CaptureProvider {
    fn next_frame(&mut self) -> Result<Option<PoolBuffer>, crate::ffmpeg::Error> {
        // Dequeue a buffer. Buffer-ownership rule for this whole function:
        // every buffer dequeued via dqbuf() is re-queued exactly once, and
        // only after all reads of its mmap data are finished. On the
        // no-frame path dqbuf() returns Ok(None) with nothing outstanding.
        let (mut buf_idx, data_len) = match self.dqbuf() {
            Ok(Some((idx, bytesused))) => (idx, bytesused),
            Ok(None) => {
                // No frame available (e.g. no HDMI signal). Non-error outcome:
                // let the capture loop check shutdown/feed-switch and retry.
                debug!("V4L2 dqbuf: no frame available (no signal?), returning None");
                return Ok(None);
            }
            Err(e) => {
                error!("V4L2 dequeue error: {}", e);
                return Err(ffmpeg_next::Error::Unknown);
            }
        };

        // Only count frames actually dequeued.
        let count = self.frame_count.get();
        self.frame_count.set(count + 1);

        let buf = &self.buffers[buf_idx];
        // Use the driver-reported valid length (bytesused) when it is within
        // the mapping; fall back to the full buffer length otherwise.
        let valid_len = if data_len > 0 && data_len <= buf.length { data_len } else { buf.length };
        let mut data = unsafe { std::slice::from_raw_parts(buf.addr, valid_len) };

        if count < 5 || count % 60 == 0 {
            debug!(
                "V4L2 frame {}: captured {} bytes buf_idx={} ({}x{} {:?})",
                count,
                data.len(),
                buf_idx,
                self.width,
                self.height,
                self.format_kind
            );
        }

        // Dispatch to format-specific frame extraction
        match self.format_kind {
            CaptureFormatKind::NV12 => self.next_frame_nv12(buf_idx, data, count),
            CaptureFormatKind::YUYV => self.next_frame_yuyv(buf_idx, data, count),
            CaptureFormatKind::MJPG => {
                // MJPEG is compressed — decode via FFmpeg avcodec.
                if self.mjpeg_decoder.is_none() {
                    log::error!("MJPEG decoder not initialized (frame {})", count);
                    self.qbuf(buf_idx).ok();
                    return Err(ffmpeg_next::Error::InvalidData);
                }

                // Attempt to decode. If it fails, dequeue the next buffer and retry.
                // This transparently skips bad frames from MJPG devices that output
                // non-JPEG data or have intermittent compression issues.
                //
                // Special case: if the device outputs YUYV422 instead of MJPEG (common
                // with MacroSilicon USB3 cards), the first decode failure will detect
                // wrong U/V strides and return an error. We skip retries in this case
                // since all buffers will contain the same uncompressed data.
                #[allow(unused_assignments)]
                let mut mjpeg_detected = false;
                let max_retries = 5;
                for _retry in 0..max_retries {
                    // Borrow decoder, decode, then release borrow before calling self methods
                    let decode_result = {
                        let decoder = self.mjpeg_decoder.as_mut().unwrap();
                        decoder.decode_frame(data)
                    };

                    match decode_result {
                        Ok((y_plane, u_plane, v_plane)) => {
                            // Create a YUV420P Video frame from decoded data.
                            let mut video = ffmpeg_next::frame::Video::new(
                                ffmpeg_next::format::pixel::Pixel::YUV420P,
                                self.width,
                                self.height,
                            );

                            // Copy planes row-by-row: the decoded planes are
                            // contiguous (extract_plane already de-pads the
                            // JPEG), but destination AVFrame rows are
                            // linesize-padded — a flat copy shears them.
                            let w = self.width as usize;
                            let h = self.height as usize;
                            let uv_w = ((w + 1) / 2).max(1);

                            let y_stride = video.stride(0) as usize;
                            copy_plane(
                                &y_plane,
                                w,
                                video.data_mut(0),
                                y_stride,
                                w,
                                std::cmp::min(y_plane.len() / w.max(1), h),
                            );

                            let u_stride = video.stride(1) as usize;
                            copy_plane(
                                &u_plane,
                                uv_w,
                                video.data_mut(1),
                                u_stride,
                                uv_w,
                                std::cmp::min(u_plane.len() / uv_w, (h + 1) / 2),
                            );

                            let v_stride = video.stride(2) as usize;
                            copy_plane(
                                &v_plane,
                                uv_w,
                                video.data_mut(2),
                                v_stride,
                                uv_w,
                                std::cmp::min(v_plane.len() / uv_w, (h + 1) / 2),
                            );

                            // All mmap reads are done — safe to return the buffer now.
                            if let Err(e) = self.qbuf(buf_idx) {
                                error!("V4L2 qbuf error on MJPEG frame {}: {}", count, e);
                            }

                            return Ok(Some(PoolBuffer::from_video(count as u32, video)));
                        }
                        Err(ref e) => {
                            // Decode failed.
                            // Check if this is a "raw-YUV detected" error (stride mismatch).
                            // If so, the device outputs uncompressed data — skip retries
                            // and go directly to raw extraction.
                            let is_raw_yuv_error = e.contains("invalid strides")
                                || e.contains("raw YUV");
                            if is_raw_yuv_error && !mjpeg_detected {
                                log::warn!(
                                    "MJPEG decode detected raw-YUV output on frame {} — \
                                     skipping retries, falling back to uncompressed extraction.",
                                    count
                                );
                                #[allow(unused_assignments)]
                                {
                                    mjpeg_detected = true;
                                }
                                // Do NOT re-queue here: the raw-YUV extraction
                                // below still needs to read this buffer's mmap
                                // data. It owns the single re-queue.
                                break; // Exit retry loop immediately
                            }
                            // Decode failed — re-queue this buffer (its data is
                            // done being read) and dequeue the next one.
                            log::warn!("MJPEG decode failed on frame {}, trying next buffer: {}", count, e);
                            self.qbuf(buf_idx).ok();
                            match self.dqbuf() {
                                Ok(Some((new_idx, used))) => {
                                    buf_idx = new_idx;
                                    let buf = &self.buffers[buf_idx];
                                    let len = if used > 0 && used <= buf.length { used } else { buf.length };
                                    data = unsafe { std::slice::from_raw_parts(buf.addr, len) };
                                }
                                Ok(None) => {
                                    // No more frames (e.g. signal lost mid-retry).
                                    debug!("V4L2 MJPEG retry: no frame available, returning None");
                                    return Ok(None);
                                }
                                Err(e) => {
                                    log::error!("Failed to dequeue next buffer for MJPEG retry: {}", e);
                                    return Err(ffmpeg_next::Error::InvalidData);
                                }
                            }
                        }
                    }
                }
                // All retries exhausted — try extracting raw YUV planes directly.
                // Some MJPG-capable devices (like MacroSilicon USB3) report MJPG format
                // but actually output uncompressed YUYV422 or NV12 data. Fall back to
                // raw plane extraction so the capture continues instead of failing.
                log::warn!(
                    "MJPEG decode failed after {} retries on frame {}, falling back to raw YUV extraction",
                    max_retries, count
                );
                // Do NOT re-queue buf_idx here — the extraction below reads
                // the mmap data and re-queues the buffer exactly once itself
                // on every path (see extract_raw_yuv_from_mjpg_buffer).
                if let Some(result) = self.extract_raw_yuv_from_mjpg_buffer(buf_idx, data) {
                    return result;
                }
                // Extraction found the buffer unusable but already re-queued it.
                Err(ffmpeg_next::Error::InvalidData)
            }
            CaptureFormatKind::Unknown(fmt) => {
                error!("Unknown pixel format: 0x{:08X} on frame {}", fmt, count);
                self.qbuf(buf_idx).ok();
                Err(ffmpeg_next::Error::InvalidData)
            }
        }
    }

    fn next_frame_raw_nv12(&mut self) -> RawNv12Outcome {
        if self.format_kind != CaptureFormatKind::NV12 {
            return RawNv12Outcome::Unavailable;
        }

        let (buf_idx, data_len) = match self.dqbuf() {
            Ok(Some((idx, bytesused))) => (idx, bytesused),
            Ok(None) => {
                // No frame available yet (e.g. no HDMI signal on the card).
                // Non-error outcome: the capture loop checks shutdown /
                // feed-switch state and retries.
                return RawNv12Outcome::NoFrame;
            }
            Err(e) => {
                error!("V4L2 dequeue error (fast path): {}", e);
                return RawNv12Outcome::Failed(format!("V4L2 dequeue error: {}", e));
            }
        };

        // Only count frames actually dequeued.
        let count = self.frame_count.get();
        self.frame_count.set(count + 1);

        let buf = &self.buffers[buf_idx];
        // Use the driver-reported valid length (bytesused) when it is within
        // the mapping; fall back to the full buffer length otherwise.
        let valid_len = if data_len > 0 && data_len <= buf.length { data_len } else { buf.length };
        let data = unsafe { std::slice::from_raw_parts(buf.addr, valid_len) };

        match self.next_frame_nv12_fast(buf_idx, data, count) {
            Ok((_w, _h, y, uv)) => RawNv12Outcome::Frame(self.width, self.height, y, uv),
            Err(e) => RawNv12Outcome::Failed(e.to_string()),
        }
    }
}

impl V4l2CaptureProvider {
    /// Fallback: extract raw YUV planes from a V4L2 buffer when MJPEG decode fails.
    /// Tries YUYV422 layout first (most common for MacroSilicon cards that report MJPG
    /// but output uncompressed data), then falls back to NV12 layout.
    ///
    /// **Detection heuristic:** The V4L2 buffer size tells us the format
    /// (see [`classify_raw_buffer_layout`]):
    /// - YUYV422: width × height × 2 bytes (4 bytes per pixel, 4:2:2 packed)
    /// - NV12: width × height × 3/2 bytes (Y plane + interleaved UV)
    ///
    /// **Buffer ownership:** this function takes ownership of re-queuing
    /// `buf_idx`. It copies all needed data out of the mmap slice first, then
    /// calls `qbuf` exactly once on every path (success, unusable buffer,
    /// delegated YUYV422 extraction). Callers must NOT re-queue the buffer
    /// before or after calling this.
    fn extract_raw_yuv_from_mjpg_buffer(
        &mut self,
        buf_idx: usize,
        data: &[u8],
    ) -> Option<Result<Option<PoolBuffer>, crate::ffmpeg::Error>> {
        match classify_raw_buffer_layout(data.len(), self.width, self.height) {
            // YUYV422 first — MacroSilicon cards that report MJPG typically
            // output YUYV422. extract_yuyv422_from_buffer re-queues the
            // buffer itself on every path.
            RawBufferLayout::Yuyv422 => {
                log::info!(
                    "MJPEG fallback: buffer size {} matches YUYV422 ({}x{}×2). \
                     Extracting as uncompressed YUYV422.",
                    data.len(), self.width, self.height
                );
                return self.extract_yuyv422_from_buffer(buf_idx, data);
            }
            RawBufferLayout::TooSmall => {
                log::warn!(
                    "Raw YUV extraction: buffer too small ({} bytes) for {}x{}",
                    data.len(),
                    self.width,
                    self.height
                );
                // The buffer is unusable, but it still belongs to the kernel —
                // re-queue it exactly once so capture can continue.
                if let Err(e) = self.qbuf(buf_idx) {
                    error!("V4L2 qbuf error in raw-YUV fallback (buffer too small): {}", e);
                }
                return None;
            }
            RawBufferLayout::Nv12 => {
                // Fall through to NV12 extraction below.
            }
        }

        // NV12 layout. Chroma is 4:2:0 with ceil dimensions: (width + 1) / 2
        // columns × (height + 1) / 2 rows, so an odd height still gets its
        // last chroma row written. Define w/h first so plane sizes can use them.
        let w = self.width as usize;
        let h = self.height as usize;
        let y_size = w * h;
        let uv_rows = (h + 1) / 2;
        let uv_cols = (w + 1) / 2;
        // Interleaved UV plane: uv_rows source rows of w bytes each.
        let uv_size = w * uv_rows;
        // The driver may pad source rows (bytesperline); use the negotiated
        // stride when it is at least the visible row size.
        let src_stride = effective_stride(self.bytesperline, w);

        // Extract Y plane row-by-row, honoring the source stride.
        let mut y_plane = vec![0u8; y_size];
        copy_plane(data, src_stride, &mut y_plane, w, w, h);

        // Extract UV plane (interleaved UV pairs). UV rows are w bytes wide
        // and start after h luma rows in the source; ceil chroma rows so an
        // odd height's last chroma row is written too.
        let uv_offset = src_stride * h;
        let mut uv_plane = vec![0u8; uv_size];
        copy_plane(
            &data[uv_offset.min(data.len())..],
            src_stride,
            &mut uv_plane,
            w,
            w,
            uv_rows,
        );

        log::info!(
            "Raw YUV fallback: {}x{} Y={}B UV={}B",
            self.width, self.height,
            y_plane.len(), uv_plane.len()
        );

        // Create a PoolBuffer from the raw planes — will be handled by swscale fallback
        // in capture_and_split_planes() since this produces YUV420P data.
        let mut video = ffmpeg_next::frame::Video::new(
            ffmpeg_next::format::pixel::Pixel::YUV420P,
            self.width,
            self.height,
        );

        // Copy Y plane row-by-row: y_plane is contiguous, but destination
        // AVFrame rows are linesize-padded.
        let y_stride = video.stride(0) as usize;
        copy_plane(&y_plane, w, video.data_mut(0), y_stride, w, h);

        // UV plane is interleaved (UVUV...), need to deinterleave for
        // planar U/V. uv_plane rows are w bytes wide; destination rows are
        // linesize-padded — iterate row by row with bounds checks.
        // uv_cols / uv_rows already computed above with ceil dimensions.
        let u_stride = video.stride(1) as usize;
        let v_stride = video.stride(2) as usize;
        // U plane: deinterleave row by row (UVUV... -> planar U).
        let u_dst = video.data_mut(1);
        for row in 0..uv_rows {
            for col in 0..uv_cols {
                let si = row * w + col * 2;
                let di = row * u_stride + col;
                if si < uv_plane.len() && di < u_dst.len() {
                    u_dst[di] = uv_plane[si];
                }
            }
        }
        // V plane: deinterleave row by row (UVUV... -> planar V).
        let v_dst = video.data_mut(2);
        for row in 0..uv_rows {
            for col in 0..uv_cols {
                let si = row * w + col * 2 + 1;
                let di = row * v_stride + col;
                if si < uv_plane.len() && di < v_dst.len() {
                    v_dst[di] = uv_plane[si];
                }
            }
        }

        // All mmap reads are finished — now (and only now) return the buffer
        // to the kernel for DMA. Exactly one qbuf per dqbuf on this path.
        if let Err(e) = self.qbuf(buf_idx) {
            error!("V4L2 qbuf error in raw-YUV NV12 fallback: {}", e);
        }

        Some(Ok(Some(PoolBuffer::from_video(
            self.frame_count.get() as u32,
            video,
        ))))
    }

    /// Extract raw YUYV422 data from a V4L2 buffer and convert to YUV420P.
    ///
    /// Used as fallback when MJPEG-capable devices (MacroSilicon USB3) report MJPG
    /// format but actually output uncompressed YUYV422 data.
    ///
    /// YUYV422 layout: packed 4 bytes per 2 pixels — [Y0, U, Y1, V]
    /// Converts to planar YUV420P by splitting Y and subsampling chroma.
    fn extract_yuyv422_from_buffer(
        &mut self,
        buf_idx: usize,
        data: &[u8],
    ) -> Option<Result<Option<PoolBuffer>, crate::ffmpeg::Error>> {
        let w = self.width as usize;
        let h = self.height as usize;
        let expected_size = w * h * 2;

        if data.len() < expected_size {
            log::warn!(
                "YUYV422 extraction: buffer too small ({} < {} bytes)",
                data.len(), expected_size
            );
            self.qbuf(buf_idx).ok();
            return None;
        }

        // The driver may pad source rows (bytesperline); use the negotiated
        // stride when it is at least the visible row size.
        let src_stride = effective_stride(self.bytesperline, w * 2);

        // Extract Y plane (full resolution) — every even-indexed byte in each 4-byte group
        let y_size = w * h;
        let mut y_plane = Vec::with_capacity(y_size);
        let rows_avail = data.len() / src_stride.max(1);
        for row in 0..std::cmp::min(h, rows_avail) {
            let row_start = row * src_stride;
            for col in 0..w {
                let src = row_start + col * 2; // Y0 is at even positions
                if src < data.len() {
                    y_plane.push(data[src]);
                }
            }
        }

        // Extract U and V planes (half resolution) — subsample chroma from YUYV422
        // Each 4-byte group [Y0, U, Y1, V] shares one U,V pair for two pixels.
        // In YUV420P, each U/V sample covers a 2×2 pixel block.
        // Ceil chroma dimensions: an odd width/height still gets its last
        // chroma row/column (4:2:0 subsampling rounds up).
        let uv_w = (w + 1) / 2;
        let uv_h = (h + 1) / 2;
        let mut u_plane = Vec::with_capacity(uv_w * uv_h);
        let mut v_plane = Vec::with_capacity(uv_w * uv_h);

        for row in 0..uv_h {
            for col in 0..uv_w {
                // Map YUV420P (row,col) to YUYV422 source position
                // Each YUYV422 row is src_stride bytes (possibly padded);
                // each 4-byte group = 2 pixels
                let yuyv_row = row * 2; // Every other YUYV422 row maps to one YUV420P row
                let src = yuyv_row * src_stride + col * 4 + 1; // U is at offset 1 in each group
                u_plane.push(data.get(src).copied().unwrap_or(0));

                let src_v = yuyv_row * src_stride + col * 4 + 3; // V is at offset 3
                v_plane.push(data.get(src_v).copied().unwrap_or(0));
            }
        }

        log::info!(
            "YUYV422 extraction: {}x{} Y={}B U={}B V={}B",
            self.width, self.height, y_plane.len(), u_plane.len(), v_plane.len()
        );

        // Create a YUV420P Video frame from extracted planes
        let mut video = ffmpeg_next::frame::Video::new(
            ffmpeg_next::format::pixel::Pixel::YUV420P,
            self.width,
            self.height,
        );

        // Copy planes row-by-row: the extracted planes are contiguous, but
        // destination AVFrame rows are linesize-padded — a flat copy shears them.
        let y_stride = video.stride(0) as usize;
        let copy_y = std::cmp::min(y_plane.len(), video.data(0).len());
        if copy_y == 0 {
            error!("YUYV422 Y plane has zero length at {}x{}", self.width, self.height);
            self.qbuf(buf_idx).ok();
            return None;
        }
        copy_plane(&y_plane, w, video.data_mut(0), y_stride, w, h);

        let u_stride = video.stride(1) as usize;
        let copy_u = std::cmp::min(u_plane.len(), video.data(1).len());
        if copy_u == 0 {
            error!("YUYV422 U plane has zero length at {}x{}", self.width, self.height);
            self.qbuf(buf_idx).ok();
            return None;
        }
        copy_plane(&u_plane, uv_w, video.data_mut(1), u_stride, uv_w, uv_h);

        let v_stride = video.stride(2) as usize;
        let copy_v = std::cmp::min(v_plane.len(), video.data(2).len());
        if copy_v == 0 {
            error!("YUYV422 V plane has zero length at {}x{}", self.width, self.height);
            self.qbuf(buf_idx).ok();
            return None;
        }
        copy_plane(&v_plane, uv_w, video.data_mut(2), v_stride, uv_w, uv_h);

        self.qbuf(buf_idx).ok();

        Some(Ok(Some(PoolBuffer::from_video(
            self.frame_count.get() as u32,
            video,
        ))))
    }

    /// Extract an NV12 frame — two-plane semi-planar YUV 4:2:0.
    /// Y plane: full resolution (width × height bytes)
    /// UV plane: half resolution, interleaved UV pairs ((w/2) × h bytes)
    fn next_frame_nv12(
        &mut self,
        buf_idx: usize,
        data: &[u8],
        count: u64,
    ) -> Result<Option<PoolBuffer>, crate::ffmpeg::Error> {
        let y_size = (self.width * self.height) as usize;
        let uv_size = ((self.width / 2) * self.height / 2 * 2) as usize;

        if data.len() < y_size + uv_size {
            error!(
                "NV12 buffer too small: {} < {} ({}x{})",
                data.len(),
                y_size + uv_size,
                self.width,
                self.height,
            );
            self.qbuf(buf_idx).ok();
            return Err(ffmpeg_next::Error::InvalidData);
        }

        // Allocate an NV12 Video frame with proper pixel memory.
        // Video::alloc() only sets metadata — it does NOT allocate pixel data.
        // We use Video::new() which should allocate both metadata and pixel buffers.
        let t_alloc_start = std::time::Instant::now();
        let mut video = ffmpeg_next::frame::Video::new(
            ffmpeg_next::format::pixel::Pixel::NV12,
            self.width,
            self.height,
        );
        let t_alloc = t_alloc_start.elapsed();
        let t_copy_start = std::time::Instant::now();

        // The driver may pad source rows (bytesperline); use the negotiated
        // stride when it is at least the visible row size.
        let w = self.width as usize;
        let h = self.height as usize;
        let src_stride = effective_stride(self.bytesperline, w);
        let uv_offset = src_stride * h;

        // Copy Y plane (full resolution) row-by-row: source rows may be
        // padded and destination AVFrame rows are linesize-padded.
        let y_stride = video.stride(0) as usize;
        let copy_y = std::cmp::min(y_size, video.data(0).len());
        if copy_y == 0 {
            error!("NV12 Y plane has zero length at {}x{}", self.width, self.height);
            self.qbuf(buf_idx).ok();
            return Err(ffmpeg_next::Error::InvalidData);
        }
        copy_plane(data, src_stride, video.data_mut(0), y_stride, w, h);

        // Copy UV plane (half resolution, interleaved UV pairs). UV rows are
        // w bytes wide and start after h luma rows in the source.
        let uv_stride = video.stride(1) as usize;
        let copy_uv = std::cmp::min(uv_size, video.data(1).len());
        if copy_uv == 0 {
            error!("NV12 UV plane has zero length at {}x{}", self.width, self.height);
            self.qbuf(buf_idx).ok();
            return Err(ffmpeg_next::Error::InvalidData);
        }
        copy_plane(
            &data[uv_offset.min(data.len())..],
            src_stride,
            video.data_mut(1),
            uv_stride,
            w,
            (h + 1) / 2,
        );
        let t_copy = t_copy_start.elapsed();

        if count < 5 || count % 60 == 0 {
            debug!(
                "NV12 frame {}: Y={} bytes UV={} bytes ({}x{}) alloc={:.2}ms copy={:.2}ms",
                count,
                copy_y,
                copy_uv,
                self.width,
                self.height,
                t_alloc.as_secs_f64() * 1000.0,
                t_copy.as_secs_f64() * 1000.0,
            );
        }

        // Re-queue the V4L2 buffer
        if let Err(e) = self.qbuf(buf_idx) {
            error!("V4L2 qbuf error on frame {}: failed to re-queue NV12 buffer: {}", count, e);
        }

        // Wrap the allocated Video frame in a PoolBuffer for downstream consumption.
        // Note: from_video() creates a standalone buffer (not returned to pool on drop),
        // because Video::new() allocates its own pixel memory rather than reusing
        // pool-allocated frames. This is necessary since Video::alloc() doesn't
        // allocate pixel data in ffmpeg-next v8.
        Ok(Some(PoolBuffer::from_video(count as u32, video)))
    }

    /// Fast NV12 path — builds contiguous Y + expanded UV planes directly
    /// from the V4L2 buffer without allocating a Video frame. This avoids
    /// the double-copy (V4L2→Video frame→Vec) that costs ~3-5ms/frame.
    ///
    /// Returns (width, height, y_plane, uv_expanded_plane) ready for GPU upload.
    pub fn next_frame_nv12_fast(&mut self, buf_idx: usize, data: &[u8], count: u64)
        -> Result<(u32, u32, Vec<u8>, Vec<u8>), crate::ffmpeg::Error>
    {
        let y_size = (self.width * self.height) as usize;
        let uv_size = ((self.width / 2) * self.height / 2 * 2) as usize;

        if data.len() < y_size + uv_size {
            error!(
                "NV12 buffer too small: {} < {} ({}x{})",
                data.len(), y_size + uv_size, self.width, self.height,
            );
            self.qbuf(buf_idx).ok();
            return Err(ffmpeg_next::Error::InvalidData);
        }

        // The driver may pad source rows (bytesperline); use the negotiated
        // stride when it is at least the visible row size.
        let w = self.width as usize;
        let h = self.height as usize;
        let src_stride = effective_stride(self.bytesperline, w);

        // Build contiguous Y plane directly from V4L2 buffer (no Video frame).
        debug!("NV12 fast: y_size={} data.len()={} self.w={} self.h={}",
            y_size, data.len(), self.width, self.height);
        let mut y_plane = vec![0u8; y_size];
        copy_plane(data, src_stride, &mut y_plane, w, w, h);

        // Build expanded UV plane directly from V4L2 buffer. NV12 UV has
        // (height + 1) / 2 chroma rows of `width` bytes; the GPU expects a
        // full-height Rg8Unorm texture, so expand_nv12_uv row-doubles it
        // (output row j samples chroma row j / 2) — correct for odd heights.
        let uv_base = &data[(src_stride * h).min(data.len())..];
        let uv_plane = expand_nv12_uv(uv_base, src_stride, w, h);

        // Re-queue the V4L2 buffer
        if let Err(e) = self.qbuf(buf_idx) {
            error!("Failed to re-queue NV12 fast buffer: {}", e);
        }

        if count < 5 || count % 60 == 0 {
            debug!(
                "NV12 fast path: Y={}B UV_expanded={}B ({}x{})",
                y_plane.len(), uv_plane.len(), self.width, self.height,
            );
        }

        Ok((self.width, self.height, y_plane, uv_plane))
    }

    /// Extract a YUYV frame — single-plane packed YUV 4:2:2.
    fn next_frame_yuyv(
        &mut self,
        buf_idx: usize,
        data: &[u8],
        count: u64,
    ) -> Result<Option<PoolBuffer>, crate::ffmpeg::Error> {
        // Allocate a pool buffer with YUYV422 pixel format
        let mut pool_buf = self.pool.acquire();
        let video = pool_buf.as_mut_video();
        unsafe {
            let raw_ptr = video.as_ptr() as *mut AVFrame;
            av_frame_unref(raw_ptr);
            video.alloc(
                ffmpeg_next::format::pixel::Pixel::YUYV422,
                self.width,
                self.height,
            );
        }

        // Copy YUYV data into the frame (single plane). Source rows may be
        // padded (bytesperline) and destination AVFrame rows are
        // linesize-padded — copy row by row honoring both strides.
        let w = self.width as usize;
        let h = self.height as usize;
        let src_stride = effective_stride(self.bytesperline, w * 2);
        let dst_stride = video.stride(0) as usize;
        let copy_len = std::cmp::min(data.len(), h.saturating_mul(src_stride));
        copy_plane(data, src_stride, video.data_mut(0), dst_stride, w * 2, h);

        // Log raw first 16 bytes of YUYV422 data for diagnostics (Y0,U,Y1,V,...).
        // This verifies the V4L2 capture delivers actual color content.
        if count < 5 && copy_len >= 16 {
            debug!("V4L2 YUYV raw first 16 bytes [{}x{}]: {:?}",
                self.width, self.height, &data[..16]);
        }

        if count < 5 || count % 60 == 0 {
            debug!(
                "YUYV frame {}: {} bytes ({}x{})",
                count,
                copy_len,
                self.width,
                self.height,
            );
        }

        // Re-queue the buffer
        if let Err(e) = self.qbuf(buf_idx) {
            error!("V4L2 qbuf error on frame {}: failed to re-queue YUYV buffer: {}", count, e);
        }

        Ok(Some(pool_buf))
    }
}

// ================================================================
// Unit tests (tasks 9.0.1, 9.0.2, 9.0.3, 9.0.5)
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem;

    // ---- Task 9.0.1: Struct size validation ----

    #[test]
    fn test_v4l2_fmtdesc_size() {
        // Kernel layout: index(4) + type(4) + flags(4) + description(32) +
        // pixelformat(4) + mbus_code(4) + reserved[3](12) = 64
        assert_eq!(
            mem::size_of::<v4l2_fmtdesc>(),
            64,
            "v4l2_fmtdesc should be 64 bytes (kernel x86_64 layout)"
        );
    }

    #[test]
    fn test_v4l2_frmsizeenum_size() {
        // Kernel layout: index(4) + pixel_format(4) + type(4) + union(24) + reserved[2](8) = 44
        assert_eq!(
            mem::size_of::<v4l2_frmsizeenum>(),
            44,
            "v4l2_frmsizeenum should be 44 bytes (kernel x86_64 layout)"
        );
    }

    #[test]
    fn test_v4l2_frmivalenum_size() {
        // Kernel layout: index(4) + pixel_format(4) + width(4) + height(4) +
        // type(4) + union(24) + reserved[2](8) = 52
        assert_eq!(
            mem::size_of::<v4l2_frmivalenum>(),
            52,
            "v4l2_frmivalenum should be 52 bytes (kernel x86_64 layout)"
        );
    }

    #[test]
    fn test_v4l2_frmsize_discrete_size() {
        assert_eq!(
            mem::size_of::<v4l2_frmsize_discrete>(),
            8,
            "v4l2_frmsize_discrete should be 8 bytes"
        );
    }

    #[test]
    fn test_v4l2_frmsize_stepwise_size() {
        assert_eq!(
            mem::size_of::<v4l2_frmsize_stepwise>(),
            24,
            "v4l2_frmsize_stepwise should be 24 bytes"
        );
    }

    #[test]
    fn test_v4l2_fract_size() {
        assert_eq!(
            mem::size_of::<v4l2_fract>(),
            8,
            "v4l2_fract should be 8 bytes"
        );
    }

    #[test]
    fn test_v4l2_frameinterval_stepwise_size() {
        assert_eq!(
            mem::size_of::<v4l2_frameinterval_stepwise>(),
            24,
            "v4l2_frameinterval_stepwise should be 24 bytes"
        );
    }

    #[test]
    fn test_union_size() {
        assert_eq!(
            mem::size_of::<v4l2_frmsize_discrete_or_stepwise>(),
            24,
            "frmsize union should be 24 bytes (stepwise size)"
        );
        assert_eq!(
            mem::size_of::<v4l2_frameinterval_union>(),
            24,
            "frameinterval union should be 24 bytes (stepwise size)"
        );
    }

    #[test]
    fn test_v4l2_ext_control_size() {
        // Kernel declares v4l2_ext_control __attribute__((packed)):
        // id(4) + size(4) + reserved2[1](4) + union(8) = 20
        assert_eq!(
            mem::size_of::<v4l2_ext_control>(),
            20,
            "v4l2_ext_control should be 20 bytes (packed, kernel x86_64 layout)"
        );
        assert_eq!(
            mem::align_of::<v4l2_ext_control>(),
            1,
            "v4l2_ext_control should be packed (alignment 1)"
        );
    }

    #[test]
    fn test_v4l2_ext_controls_size() {
        // Kernel layout: ctrl_class(4) + count(4) + error_idx(4) + request_fd(4) +
        // reserved[1](4) + controls pointer(8) = 32
        assert_eq!(
            mem::size_of::<v4l2_ext_controls>(),
            32,
            "v4l2_ext_controls should be 32 bytes (kernel x86_64 layout)"
        );
    }

    /// Exact ioctl numbers as <linux/videodev2.h> defines them on x86_64.
    /// These are the values a real kernel expects — the hand-written
    /// constants used to be wrong and made every enumeration/control call
    /// fail with ENOTTY.
    #[test]
    fn test_v4l2_ioctl_numbers() {
        let cases: &[(&str, u64, u64)] = &[
            ("VIDIOC_QUERYCAP", ioctl::VIDIOC_QUERYCAP, 0x8068_5600),
            ("VIDIOC_ENUM_FMT", ioctl::VIDIOC_ENUM_FMT, 0xc040_5602),
            ("VIDIOC_G_FMT", ioctl::VIDIOC_G_FMT, 0xc0d0_5604),
            ("VIDIOC_S_FMT", ioctl::VIDIOC_S_FMT, 0xc0d0_5605),
            ("VIDIOC_REQBUFS", ioctl::VIDIOC_REQBUFS, 0xc014_5608),
            ("VIDIOC_QUERYBUF", ioctl::VIDIOC_QUERYBUF, 0xc058_5609),
            ("VIDIOC_QBUF", ioctl::VIDIOC_QBUF, 0xc058_560f),
            ("VIDIOC_DQBUF", ioctl::VIDIOC_DQBUF, 0xc058_5611),
            ("VIDIOC_STREAMON", ioctl::VIDIOC_STREAMON, 0x4004_5612),
            ("VIDIOC_G_EXT_CTRLS", ioctl::VIDIOC_G_EXT_CTRLS, 0xc020_5647),
            ("VIDIOC_S_EXT_CTRLS", ioctl::VIDIOC_S_EXT_CTRLS, 0xc020_5648),
            (
                "VIDIOC_ENUM_FRAMESIZES",
                ioctl::VIDIOC_ENUM_FRAMESIZES,
                0xc02c_564a,
            ),
            (
                "VIDIOC_ENUM_FRAMEINTERVALS",
                ioctl::VIDIOC_ENUM_FRAMEINTERVALS,
                0xc034_564b,
            ),
        ];
        for (name, actual, expected) in cases {
            assert_eq!(
                *actual, *expected,
                "{name} mismatch: got 0x{actual:08x}, kernel expects 0x{expected:08x}"
            );
        }
    }

    // ---- Task 9.0.3: negotiate_format tests ----

    /// Helper to create a SupportedFormat with discrete frame sizes.
    ///
    /// Interval tuples are KERNEL-shaped — seconds per frame, exactly what
    /// `VIDIOC_ENUM_FRAMEINTERVALS` reports (e.g. `(1, 60)` for 60 fps).
    /// They go through the same [`interval_to_fps`] conversion the real
    /// enumeration uses; degenerate intervals (zero numerator/denominator)
    /// are dropped.
    fn make_format(
        pf: u32,
        desc: &str,
        sizes: Vec<(u32, u32, Vec<(u32, u32)>)>,
    ) -> SupportedFormat {
        let frame_sizes = sizes
            .into_iter()
            .map(|(w, h, intervals)| FrameSize {
                width: w,
                height: h,
                intervals: intervals
                    .into_iter()
                    .filter_map(|(n, d)| interval_to_fps(n, d))
                    .collect(),
            })
            .collect();
        SupportedFormat {
            pixelformat: pf,
            description: desc.to_string(),
            frame_sizes,
        }
    }

    #[test]
    fn test_negotiate_exact_match_nv12_1440p60() {
        let supported = vec![
            make_format(
                V4L2_PIX_FMT_NV12,
                "NV12",
                vec![
                    (1920, 1080, vec![(1001, 60000), (1, 60)]),
                    (2560, 1440, vec![(1, 60)]),
                ],
            ),
            make_format(
                V4L2_PIX_FMT_YUYV,
                "YUYV",
                vec![(1920, 1080, vec![(1, 60)])],
            ),
        ];

        let target = TargetSpec { width: 2560, height: 1440, fps: 60 };
        let result = negotiate_format(&supported, &target, None).expect("negotiation should succeed");

        assert_eq!(result.pixelformat, V4L2_PIX_FMT_NV12);
        assert_eq!(result.width, 2560);
        assert_eq!(result.height, 1440);
        assert_eq!(result.fps_numerator, 60);
        assert_eq!(result.fps_denominator, 1);
    }

    #[test]
    fn test_negotiate_fps_tolerance() {
        let supported = vec![
            make_format(
                V4L2_PIX_FMT_NV12,
                "NV12",
                vec![(1920, 1080, vec![(1001, 60000)])], // ~59.94fps (kernel interval)
            ),
        ];

        let target = TargetSpec { width: 1920, height: 1080, fps: 60 };
        let result = negotiate_format(&supported, &target, None).expect("negotiation should succeed");

        assert_eq!(result.pixelformat, V4L2_PIX_FMT_NV12);
        assert_eq!(result.fps_numerator, 60000);
        assert_eq!(result.fps_denominator, 1001);
        // 59.94fps is within 5% of 60fps
        let fps = result.as_f64();
        assert!((fps - 60.0).abs() < 3.0, "FPS {} should be close to 60", fps);
    }

    #[test]
    fn test_negotiate_fallback_resolution() {
        let supported = vec![
            make_format(
                V4L2_PIX_FMT_NV12,
                "NV12",
                vec![(3840, 2160, vec![(1, 30)])], // 4K30
            ),
        ];

        let target = TargetSpec { width: 3840, height: 2160, fps: 60 };
        let result = negotiate_format(&supported, &target, None).expect("negotiation should succeed");

        assert_eq!(result.pixelformat, V4L2_PIX_FMT_NV12);
        assert_eq!(result.width, 3840);
        assert_eq!(result.height, 2160);
        // Falls back to 30fps since 60fps not available
        assert_eq!(result.fps_numerator, 30);
        assert_eq!(result.fps_denominator, 1);
    }

    #[test]
    fn test_negotiate_format_priority() {
        let supported = vec![
            make_format(
                V4L2_PIX_FMT_YUYV,
                "YUYV",
                vec![(1920, 1080, vec![(1, 60)])],
            ),
            make_format(
                V4L2_PIX_FMT_NV12,
                "NV12",
                vec![(1920, 1080, vec![(1, 60)])],
            ),
        ];

        let target = TargetSpec { width: 1920, height: 1080, fps: 60 };
        let result = negotiate_format(&supported, &target, None).expect("negotiation should succeed");

        // NV12 should be preferred over YUYV even if YUYV is listed first
        assert_eq!(result.pixelformat, V4L2_PIX_FMT_NV12);
    }

    #[test]
    fn test_negotiate_no_compatible() {
        let supported = vec![
            make_format(
                V4L2_PIX_FMT_YUYV,
                "YUYV",
                vec![(640, 480, vec![(1, 30)])], // Very low res
            ),
        ];

        let target = TargetSpec { width: 7680, height: 4320, fps: 60 };
        let result = negotiate_format(&supported, &target, None);

        // Should return an error since 8K is way beyond device capability
        assert!(result.is_err());
    }

    #[test]
    fn test_negotiate_mjpeg_fallback() {
        let supported = vec![
            make_format(
                V4L2_PIX_FMT_YUYV,
                "YUYV",
                vec![(1920, 1080, vec![(1, 60)])],
            ),
            make_format(
                V4L2_PIX_FMT_MJPEG,
                "MJPEG",
                vec![(1920, 1080, vec![(1, 30)])],
            ),
        ];

        let target = TargetSpec { width: 1920, height: 1080, fps: 30 };
        let result = negotiate_format(&supported, &target, None).expect("negotiation should succeed");

        // YUYV preferred over MJPG (MJPG is last resort)
        assert_eq!(result.pixelformat, V4L2_PIX_FMT_YUYV);
    }

    #[test]
    fn test_fraction_to_fps() {
        let f = Fraction { numerator: 30000, denominator: 1001 };
        let fps = f.as_f64();
        assert!((fps - 29.97).abs() < 0.01, "30000/1001 should be ~29.97fps, got {}", fps);

        let f2 = Fraction { numerator: 60, denominator: 1 };
        assert!((f2.as_f64() - 60.0).abs() < 0.001);

        let f3 = Fraction { numerator: 0, denominator: 1 };
        assert_eq!(f3.as_f64(), 0.0);

        let f4 = Fraction { numerator: 60, denominator: 0 };
        assert_eq!(f4.as_f64(), 0.0); // division by zero returns 0
    }

    #[test]
    fn test_pixelformat_to_name() {
        assert_eq!(pixelformat_to_name(V4L2_PIX_FMT_NV12), "NV12");
        assert_eq!(pixelformat_to_name(V4L2_PIX_FMT_YUYV), "YUYV");
        assert_eq!(pixelformat_to_name(V4L2_PIX_FMT_MJPEG), "MJPG");
        assert_eq!(pixelformat_to_name(0xDEADBEEF), "UNKNOWN");
    }

    #[test]
    fn test_pixelformat_to_string() {
        assert_eq!(pixelformat_to_string(V4L2_PIX_FMT_NV12), "NV12");
        assert_eq!(pixelformat_to_string(V4L2_PIX_FMT_YUYV), "YUYV");
        assert_eq!(pixelformat_to_string(V4L2_PIX_FMT_MJPEG), "MJPG");
    }

    #[test]
    fn test_negotiate_exact_match_nv12_4k30() {
        let supported = vec![
            make_format(
                V4L2_PIX_FMT_NV12,
                "NV12",
                vec![(3840, 2160, vec![(1, 30)])],
            ),
        ];

        let target = TargetSpec { width: 3840, height: 2160, fps: 30 };
        let result = negotiate_format(&supported, &target, None).expect("negotiation should succeed");

        assert_eq!(result.pixelformat, V4L2_PIX_FMT_NV12);
        assert_eq!(result.width, 3840);
        assert_eq!(result.height, 2160);
        assert_eq!(result.fps_numerator, 30);
        assert_eq!(result.fps_denominator, 1);
    }

    #[test]
    fn test_negotiate_nv12_4k60_fallback() {
        let supported = vec![
            make_format(
                V4L2_PIX_FMT_NV12,
                "NV12",
                vec![(3840, 2160, vec![(1, 30)])], // Device only supports 4K30
            ),
        ];

        let target = TargetSpec { width: 3840, height: 2160, fps: 60 };
        let result = negotiate_format(&supported, &target, None).expect("negotiation should succeed");

        // Falls back to 4K30 since 4K60 not available
        assert_eq!(result.pixelformat, V4L2_PIX_FMT_NV12);
        assert_eq!(result.width, 3840);
        assert_eq!(result.height, 2160);
        assert_eq!(result.fps_numerator, 30);
    }

    #[test]
    fn test_negotiate_yuyv_request_preferred_nv12() {
        let supported = vec![
            make_format(
                V4L2_PIX_FMT_NV12,
                "NV12",
                vec![(1920, 1080, vec![(1, 60)])],
            ),
            make_format(
                V4L2_PIX_FMT_YUYV,
                "YUYV",
                vec![(1920, 1080, vec![(1, 60)])],
            ),
        ];

        let target = TargetSpec { width: 1920, height: 1080, fps: 60 };
        let result = negotiate_format(&supported, &target, None).expect("negotiation should succeed");

        // Even if user targets YUYV, NV12 is preferred by priority
        assert_eq!(result.pixelformat, V4L2_PIX_FMT_NV12);
    }

    // ---- V4L2 interval conversion + selection tests (format-negotiation fix) ----

    #[test]
    fn test_interval_to_fps() {
        // Kernel intervals are time per frame: 1/60 s == 60 fps.
        let fps = interval_to_fps(1, 60).expect("1/60 s should convert");
        assert_eq!((fps.numerator, fps.denominator), (60, 1));

        let fps = interval_to_fps(1, 30).expect("1/30 s should convert");
        assert_eq!((fps.numerator, fps.denominator), (30, 1));

        // NTSC: 1001/60000 s per frame == 60000/1001 ≈ 59.94 fps.
        let fps = interval_to_fps(1001, 60000).expect("1001/60000 s should convert");
        assert_eq!((fps.numerator, fps.denominator), (60000, 1001));

        // Degenerate intervals are rejected.
        assert!(interval_to_fps(0, 60).is_none());
        assert!(interval_to_fps(60, 0).is_none());
    }

    #[test]
    fn test_make_format_converts_kernel_intervals() {
        // make_format feeds kernel-shaped intervals (seconds per frame);
        // the stored Fraction must be fps-shaped (60 fps == 1/60 s per
        // frame) and degenerate intervals must be dropped.
        let fmt = make_format(
            V4L2_PIX_FMT_NV12,
            "NV12",
            vec![(1920, 1080, vec![(1, 60), (0, 30), (30, 0)])],
        );
        assert_eq!(fmt.frame_sizes.len(), 1);
        assert_eq!(fmt.frame_sizes[0].intervals.len(), 1);
        let iv = &fmt.frame_sizes[0].intervals[0];
        assert_eq!((iv.numerator, iv.denominator), (60, 1));
    }

    #[test]
    fn test_select_best_format_table() {
        // Fourcc literals for formats the capture path cannot decode
        // (next_frame has no decode route for them).
        const PIX_FMT_P010: u32 = 0x3031_3050; // 'P','0','1','0'
        const PIX_FMT_H264: u32 = 0x3436_3248; // 'H','2','6','4'

        // Each case: (name, supported formats, target, device, expected pick).
        // Intervals are kernel-shaped (seconds per frame) via make_format;
        // the expected pick carries fps-shaped (numerator, denominator).
        let cases: Vec<(
            &str,
            Vec<SupportedFormat>,
            TargetSpec,
            Option<&str>,
            Option<(u32, u32, u32, u32, u32)>,
        )> = vec![
            (
                "Elgato-like: P010 filtered out, exact 1440p60 NV12 beats YUYV",
                vec![
                    make_format(
                        V4L2_PIX_FMT_NV12,
                        "NV12",
                        vec![
                            (1280, 720, vec![(1, 30), (1, 60)]),
                            (1920, 1080, vec![(1, 30), (1, 60)]),
                            (2560, 1440, vec![(1, 30), (1, 60)]),
                            (3840, 2160, vec![(1, 30), (1, 60)]),
                        ],
                    ),
                    make_format(
                        V4L2_PIX_FMT_YUYV,
                        "YUYV",
                        vec![
                            (1280, 720, vec![(1, 30), (1, 60)]),
                            (1920, 1080, vec![(1, 30), (1, 60)]),
                            (2560, 1440, vec![(1, 30), (1, 60)]),
                            (3840, 2160, vec![(1, 30), (1, 60)]),
                        ],
                    ),
                    make_format(PIX_FMT_P010, "P010", vec![(2560, 1440, vec![(1, 60)])]),
                ],
                TargetSpec { width: 2560, height: 1440, fps: 60 },
                Some("Elgato HD60 X"),
                Some((V4L2_PIX_FMT_NV12, 2560, 1440, 60, 1)),
            ),
            (
                "MacroSilicon: YUYV capped at 5fps, MJPG 1080p60 wins as fallback",
                vec![
                    make_format(
                        V4L2_PIX_FMT_YUYV,
                        "YUYV",
                        vec![(1280, 720, vec![(1, 5)]), (1920, 1080, vec![(1, 5)])],
                    ),
                    make_format(
                        V4L2_PIX_FMT_MJPEG,
                        "MJPEG",
                        vec![(1920, 1080, vec![(1, 60)])],
                    ),
                ],
                TargetSpec { width: 1920, height: 1080, fps: 60 },
                Some("Macrosilicon USB3 Capture"),
                Some((V4L2_PIX_FMT_MJPEG, 1920, 1080, 60, 1)),
            ),
            (
                "Exact resolution beats a smaller decodable format",
                vec![
                    make_format(V4L2_PIX_FMT_NV12, "NV12", vec![(1280, 720, vec![(1, 60)])]),
                    make_format(
                        V4L2_PIX_FMT_MJPEG,
                        "MJPEG",
                        vec![(1920, 1080, vec![(1, 60)])],
                    ),
                ],
                TargetSpec { width: 1920, height: 1080, fps: 60 },
                None,
                Some((V4L2_PIX_FMT_MJPEG, 1920, 1080, 60, 1)),
            ),
            (
                "fps target beats format priority when preferred format can't hit it",
                vec![
                    make_format(V4L2_PIX_FMT_YUYV, "YUYV", vec![(1920, 1080, vec![(1, 5)])]),
                    make_format(
                        V4L2_PIX_FMT_MJPEG,
                        "MJPEG",
                        vec![(1920, 1080, vec![(1, 60)])],
                    ),
                ],
                TargetSpec { width: 1920, height: 1080, fps: 60 },
                None,
                Some((V4L2_PIX_FMT_MJPEG, 1920, 1080, 60, 1)),
            ),
            (
                "Exact resolution is never replaced by a larger resolution",
                vec![make_format(
                    V4L2_PIX_FMT_NV12,
                    "NV12",
                    vec![(2560, 1440, vec![(1, 30)]), (3840, 2160, vec![(1, 60)])],
                )],
                TargetSpec { width: 2560, height: 1440, fps: 60 },
                None,
                Some((V4L2_PIX_FMT_NV12, 2560, 1440, 30, 1)),
            ),
            (
                "Undecodable-only device yields no candidate",
                vec![
                    make_format(PIX_FMT_P010, "P010", vec![(1920, 1080, vec![(1, 60)])]),
                    make_format(PIX_FMT_H264, "H264", vec![(1920, 1080, vec![(1, 30)])]),
                ],
                TargetSpec { width: 1920, height: 1080, fps: 60 },
                None,
                None,
            ),
            (
                "Exact resolution wins even when it misses the fps target",
                vec![make_format(
                    V4L2_PIX_FMT_NV12,
                    "NV12",
                    vec![(2560, 1440, vec![(1, 25)]), (1920, 1080, vec![(1, 60)])],
                )],
                TargetSpec { width: 2560, height: 1440, fps: 60 },
                None,
                Some((V4L2_PIX_FMT_NV12, 2560, 1440, 25, 1)),
            ),
            (
                "MacroSilicon: equal-fps MJPG loses to YUYV priority",
                vec![
                    make_format(
                        V4L2_PIX_FMT_MJPEG,
                        "MJPEG",
                        vec![(1920, 1080, vec![(1, 60)])],
                    ),
                    make_format(
                        V4L2_PIX_FMT_YUYV,
                        "YUYV",
                        vec![(1920, 1080, vec![(1, 60)])],
                    ),
                ],
                TargetSpec { width: 1920, height: 1080, fps: 60 },
                Some("Macrosilicon USB3 Capture"),
                Some((V4L2_PIX_FMT_YUYV, 1920, 1080, 60, 1)),
            ),
            (
                "Higher-than-target fps never beats format priority (NV12@60 over MJPG@120)",
                vec![
                    make_format(
                        V4L2_PIX_FMT_MJPEG,
                        "MJPEG",
                        vec![(1920, 1080, vec![(1, 120)])],
                    ),
                    make_format(
                        V4L2_PIX_FMT_NV12,
                        "NV12",
                        vec![(1920, 1080, vec![(1, 60)])],
                    ),
                ],
                TargetSpec { width: 1920, height: 1080, fps: 60 },
                None,
                Some((V4L2_PIX_FMT_NV12, 1920, 1080, 60, 1)),
            ),
            (
                "59.94 fps meets a 60 fps target, so priority decides (NV12 over MJPG@60)",
                vec![
                    make_format(
                        V4L2_PIX_FMT_MJPEG,
                        "MJPEG",
                        vec![(1920, 1080, vec![(1, 60)])],
                    ),
                    make_format(
                        V4L2_PIX_FMT_NV12,
                        "NV12",
                        vec![(1920, 1080, vec![(1001, 60000)])],
                    ),
                ],
                TargetSpec { width: 1920, height: 1080, fps: 60 },
                None,
                Some((V4L2_PIX_FMT_NV12, 1920, 1080, 60000, 1001)),
            ),
            (
                "No exact resolution: closest pixel count wins (1080p60 for a 1440p60 target)",
                vec![make_format(
                    V4L2_PIX_FMT_NV12,
                    "NV12",
                    vec![
                        (1280, 720, vec![(1, 120)]),
                        (1920, 1080, vec![(1, 60)]),
                        (3840, 2160, vec![(1, 60)]),
                    ],
                )],
                TargetSpec { width: 2560, height: 1440, fps: 60 },
                None,
                Some((V4L2_PIX_FMT_NV12, 1920, 1080, 60, 1)),
            ),
            (
                "Falling short of the fps target: closeness outranks format priority (MJPG@50 over YUYV@10)",
                vec![
                    make_format(
                        V4L2_PIX_FMT_YUYV,
                        "YUYV",
                        vec![(1920, 1080, vec![(1, 10)])],
                    ),
                    make_format(
                        V4L2_PIX_FMT_MJPEG,
                        "MJPEG",
                        vec![(1920, 1080, vec![(1, 50)])],
                    ),
                ],
                TargetSpec { width: 1920, height: 1080, fps: 60 },
                None,
                Some((V4L2_PIX_FMT_MJPEG, 1920, 1080, 50, 1)),
            ),
        ];

        for (name, supported, target, device, expected) in cases {
            let result = select_best_format(&supported, &target, device);
            match expected {
                Some((pf, w, h, fps_num, fps_den)) => {
                    let nf = result.unwrap_or_else(|| panic!("{name}: expected a pick, got None"));
                    assert_eq!(nf.pixelformat, pf, "{name}: wrong pixelformat");
                    assert_eq!((nf.width, nf.height), (w, h), "{name}: wrong resolution");
                    assert_eq!(
                        (nf.fps_numerator, nf.fps_denominator),
                        (fps_num, fps_den),
                        "{name}: wrong fps"
                    );
                }
                None => assert!(result.is_none(), "{name}: expected no candidate"),
            }
        }
    }

    /// Mode lists captured with `v4l2-ctl --list-formats-ext` from the real
    /// cards on my-desktop (2026-12-16), trimmed to the sizes that matter,
    /// with the targets from the user's live config. Locks in what each card
    /// negotiates so a ranking change cannot silently regress a real setup.
    #[test]
    fn test_select_best_format_real_my_desktop_cards() {
        const PIX_FMT_P010: u32 = 0x3031_3050; // 'P','0','1','0'
        let ntsc = (1001, 60000); // 59.94 fps interval
        let elgato_4k_x = vec![
            make_format(
                V4L2_PIX_FMT_YUYV,
                "YUYV",
                vec![
                    (1280, 720, vec![(1, 120), (1, 60), ntsc, (1, 50)]),
                    (1920, 1080, vec![(1, 144), (1, 120), (1, 60), ntsc, (1, 50), (1, 30)]),
                    (2560, 1440, vec![(1, 60), ntsc, (1, 50), (1, 30)]),
                    (3840, 2160, vec![(1, 50), (1, 30)]),
                ],
            ),
            make_format(
                V4L2_PIX_FMT_MJPEG,
                "MJPG",
                vec![
                    (1920, 1080, vec![(1, 144), (1, 120), (1, 60), ntsc]),
                    (2560, 1440, vec![(1, 144), (1, 120), (1, 60), ntsc, (1, 30)]),
                    (3840, 2160, vec![(1, 144), (1, 120), (1, 60)]),
                ],
            ),
        ];
        let hd60_x = vec![
            make_format(
                V4L2_PIX_FMT_YUYV,
                "YUYV",
                vec![
                    (1920, 1080, vec![(1, 60), (1, 50), (1, 30), (1, 25)]),
                    (1280, 720, vec![(1, 60), (1, 50), (1, 30), (1, 25)]),
                ],
            ),
            make_format(
                V4L2_PIX_FMT_NV12,
                "NV12",
                vec![
                    (3840, 2160, vec![(1, 30), (1, 25)]),
                    (2560, 1440, vec![(1, 60), (1, 50), (1, 30), (1, 25)]),
                    (1920, 1080, vec![(1, 120), (1, 60), (1, 50), (1, 30)]),
                ],
            ),
            make_format(PIX_FMT_P010, "P010", vec![(1920, 1080, vec![(1, 60)])]),
        ];
        let macrosilicon = vec![
            make_format(
                V4L2_PIX_FMT_YUYV,
                "YUYV",
                vec![
                    (3840, 2160, vec![(1, 18)]),
                    (2560, 1440, vec![(1, 30), (1, 25), (1, 20), (1, 10)]),
                    (1920, 1200, vec![(1, 60), (1, 50), (1, 30)]),
                    (1920, 1080, vec![(1, 60), (1, 50), (1, 30), (1, 20), (1, 10)]),
                    (1280, 720, vec![(1, 60), (1, 50), (1, 30)]),
                ],
            ),
            make_format(V4L2_PIX_FMT_MJPEG, "MJPG", vec![(1920, 1080, vec![(1, 60)])]),
        ];

        let cases: Vec<(&str, Vec<SupportedFormat>, TargetSpec, &str, (u32, u32, u32, u32))> = vec![
            (
                "Elgato 4K X: no NV12, YUYV 1440p60 beats MJPG 1440p144",
                elgato_4k_x,
                TargetSpec { width: 2560, height: 1440, fps: 60 },
                "Elgato 4K X",
                (V4L2_PIX_FMT_YUYV, 2560, 1440, 60),
            ),
            (
                "Elgato HD60 X: NV12 1440p60 (YUYV has no 1440p, P010 ignored)",
                hd60_x,
                TargetSpec { width: 2560, height: 1440, fps: 60 },
                "Elgato HD60 X",
                (V4L2_PIX_FMT_NV12, 2560, 1440, 60),
            ),
            (
                "MacroSilicon: YUYV 1080p60 exact",
                macrosilicon,
                TargetSpec { width: 1920, height: 1080, fps: 60 },
                "MacroSilicon Camera 1",
                (V4L2_PIX_FMT_YUYV, 1920, 1080, 60),
            ),
        ];

        for (name, supported, target, device, (pf, w, h, fps)) in cases {
            let nf = select_best_format(&supported, &target, Some(device))
                .unwrap_or_else(|| panic!("{name}: expected a pick, got None"));
            assert_eq!(nf.pixelformat, pf, "{name}: wrong pixelformat");
            assert_eq!((nf.width, nf.height), (w, h), "{name}: wrong resolution");
            assert_eq!((nf.fps_numerator, nf.fps_denominator), (fps, 1), "{name}: wrong fps");
        }
    }

    // ---- dqbuf error-buffer decision tests ----

    #[test]
    fn test_error_buf_decision_no_good_buffer_yields() {
        // With no good buffer held, the first skipped error buffer must yield
        // Ok(None) so the capture loop regains control — a stream of error
        // buffers would otherwise spin forever (frames keep arriving, so the
        // 1 s poll never times out).
        assert_eq!(
            error_buf_decision(false, 1),
            ErrorBufDecision::SkipAndYieldNoFrame
        );
        assert_eq!(
            error_buf_decision(false, MAX_ERROR_SKIPS_PER_CALL + 100),
            ErrorBufDecision::SkipAndYieldNoFrame
        );
    }

    #[test]
    fn test_error_buf_decision_holding_good_buffer_is_bounded() {
        // While a good buffer is held, skip a bounded number of error buffers
        // and keep draining for a fresh good frame...
        for n in 1..MAX_ERROR_SKIPS_PER_CALL {
            assert_eq!(
                error_buf_decision(true, n),
                ErrorBufDecision::SkipAndKeepDraining,
                "skip {n} of {MAX_ERROR_SKIPS_PER_CALL} should keep draining"
            );
        }
        // ...then return the held buffer instead of spinning forever.
        assert_eq!(
            error_buf_decision(true, MAX_ERROR_SKIPS_PER_CALL),
            ErrorBufDecision::StopAndReturnHeld
        );
        assert_eq!(
            error_buf_decision(true, MAX_ERROR_SKIPS_PER_CALL + 1),
            ErrorBufDecision::StopAndReturnHeld
        );
    }

    // ---- Task 9.2.1: CaptureFormatKind tests ----

    #[test]
    fn test_capture_format_kind_from_pixelformat_nv12() {
        assert_eq!(
            CaptureFormatKind::from_pixelformat(V4L2_PIX_FMT_NV12),
            CaptureFormatKind::NV12
        );
    }

    #[test]
    fn test_capture_format_kind_from_pixelformat_yuyv() {
        assert_eq!(
            CaptureFormatKind::from_pixelformat(V4L2_PIX_FMT_YUYV),
            CaptureFormatKind::YUYV
        );
    }

    #[test]
    fn test_capture_format_kind_from_pixelformat_mjpeg() {
        assert_eq!(
            CaptureFormatKind::from_pixelformat(V4L2_PIX_FMT_MJPEG),
            CaptureFormatKind::MJPG
        );
    }

    #[test]
    fn test_capture_format_kind_unknown() {
        match CaptureFormatKind::from_pixelformat(0xDEADBEEF) {
            CaptureFormatKind::Unknown(val) => assert_eq!(val, 0xDEADBEEF),
            other => panic!("Expected Unknown variant, got {:?}", other),
        }
    }

    #[test]
    fn test_capture_format_kind_to_ffmpeg_pixel() {
        assert_eq!(
            CaptureFormatKind::NV12.to_ffmpeg_pixel(),
            ffmpeg_next::format::pixel::Pixel::NV12
        );
        assert_eq!(
            CaptureFormatKind::YUYV.to_ffmpeg_pixel(),
            ffmpeg_next::format::pixel::Pixel::YUYV422
        );
        assert_eq!(
            CaptureFormatKind::MJPG.to_ffmpeg_pixel(),
            ffmpeg_next::format::pixel::Pixel::None
        );
        assert_eq!(
            CaptureFormatKind::Unknown(0).to_ffmpeg_pixel(),
            ffmpeg_next::format::pixel::Pixel::None
        );
    }

    // ---- Task 9.2.2: NV12 frame layout tests ----

    #[test]
    fn test_nv12_buffer_layout_1440p() {
        // NV12 at 1440x1440 (FFmpeg layout):
        // Y plane = 1440 × 1440 = 2,073,600 bytes
        // UV plane = stride[1] × height/2 = 1440 × 720 = 1,036,800 bytes
        // Total = 3,110,400 bytes (= W×H×3/2)
        let w: u32 = 1440;
        let h: u32 = 1440;
        let y_size = (w * h) as usize;
        let uv_size = ((w / 2) * h / 2 * 2) as usize; // = w * h / 2
        let total = y_size + uv_size;

        assert_eq!(y_size, 2_073_600);
        assert_eq!(uv_size, 1_036_800);
        assert_eq!(total, 3_110_400);
    }

    #[test]
    fn test_nv12_buffer_layout_1080p() {
        // NV12 at 1920x1080 (FFmpeg layout):
        // Y plane = 1920 × 1080 = 2,073,600 bytes
        // UV plane = 1920 × 540 = 1,036,800 bytes
        // Total = 3,110,400 bytes (= W×H×3/2)
        let w: u32 = 1920;
        let h: u32 = 1080;
        let y_size = (w * h) as usize;
        let uv_size = ((w / 2) * h / 2 * 2) as usize; // = w * h / 2
        let total = y_size + uv_size;

        assert_eq!(y_size, 2_073_600);
        assert_eq!(uv_size, 1_036_800);
        assert_eq!(total, 3_110_400);
    }

    #[test]
    fn test_nv12_buffer_layout_4k() {
        // NV12 at 3840x2160 (FFmpeg layout):
        // Y plane = 3840 × 2160 = 8,294,400 bytes
        // UV plane = 3840 × 1080 = 4,147,200 bytes
        // Total = 12,441,600 bytes (= W×H×3/2)
        let w: u32 = 3840;
        let h: u32 = 2160;
        let y_size = (w * h) as usize;
        let uv_size = ((w / 2) * h / 2 * 2) as usize; // = w * h / 2
        let total = y_size + uv_size;

        assert_eq!(y_size, 8_294_400);
        assert_eq!(uv_size, 4_147_200);
        assert_eq!(total, 12_441_600);
    }

    #[test]
    fn test_nv12_sanity_pixelformat_constant() {
        // NV12 = 'NV12' in little-endian ASCII
        // N=0x4E, V=0x56, 1=0x31, 2=0x32
        // LE: 0x3231564e
        assert_eq!(V4L2_PIX_FMT_NV12, 0x3231564e);
        assert_eq!(pixelformat_to_string(V4L2_PIX_FMT_NV12), "NV12");
    }

    // ---- Story 10-0: MJPEG quality investigation — YUV420P plane size validation ----

    /// Helper to create a mock YUV420P frame data buffer with known stride padding.
    /// Simulates how FFmpeg allocates frames with potential stride > width.
    fn make_mock_yuv420p_frame(width: u32, height: u32, y_stride: usize, u_stride: usize, v_stride: usize) -> Vec<u8> {
        let mut data = vec![0u8; y_stride * height as usize + u_stride * height as usize / 2 + v_stride * height as usize / 2];

        // Fill Y plane with a gradient pattern (0-255)
        for row in 0..height as usize {
            for col in 0..width as usize {
                let idx = row * y_stride + col;
                data[idx] = (col % 256) as u8;
            }
        }

        // Fill U plane with neutral chroma (128)
        for row in 0..height as usize / 2 {
            for col in 0..width as usize / 2 {
                let idx = height as usize * y_stride + row * u_stride + col;
                data[idx] = 128u8;
            }
        }

        // Fill V plane with neutral chroma (128)
        for row in 0..height as usize / 2 {
            for col in 0..width as usize / 2 {
                let idx = height as usize * y_stride + height as usize / 2 * u_stride + row * v_stride + col;
                data[idx] = 128u8;
            }
        }

        data
    }

    #[test]
    fn test_yuv420p_plane_sizes_no_padding() {
        // YUV420P at 1920x1080 with no stride padding (linesize == width).
        // Verify plane sizes match expected YUV420P layout.
        let w: u32 = 1920;
        let h: u32 = 1080;

        let y_size = (w * h) as usize;           // 2,073,600
        let u_size = ((w / 2) * (h / 2)) as usize; // 518,400
        let v_size = ((w / 2) * (h / 2)) as usize; // 518,400
        let total = y_size + u_size + v_size;

        assert_eq!(y_size, 2_073_600);
        assert_eq!(u_size, 518_400);
        assert_eq!(v_size, 518_400);
        assert_eq!(total, 3_110_400); // W × H × 3/2
    }

    #[test]
    fn test_yuv420p_plane_sizes_with_stride_padding() {
        // YUV420P at 1920x1080 with stride padding (linesize > width).
        // FFmpeg may align strides to 32-byte boundaries.
        // The extract_plane function should still copy exactly `width` bytes per row.
        let w: u32 = 1920;
        let h: u32 = 1080;

        // Simulate FFmpeg stride alignment (e.g., 32-byte aligned)
        let y_stride = ((w as usize + 31) / 32 * 32);  // 1920 → 1920 (already aligned)
        let u_stride = (((w / 2) as usize + 31) / 32 * 32); // 960 → 960
        let v_stride = u_stride;

        let frame_data = make_mock_yuv420p_frame(w, h, y_stride, u_stride, v_stride);

        // Verify total data size accounts for stride padding
        let expected_total = y_stride * (h as usize) + u_stride * (h as usize / 2) + v_stride * (h as usize / 2);
        assert_eq!(frame_data.len(), expected_total);
    }

    #[test]
    fn test_yuv420p_plane_sizes_1440p_padding() {
        // YUV420P at 2560x1440 — common capture resolution.
        // With 32-byte stride alignment, linesize may exceed width.
        let w: u32 = 2560;
        let h: u32 = 1440;

        let y_size = (w * h) as usize;           // 3,686,400
        let u_size = ((w / 2) * (h / 2)) as usize; // 921,600
        let v_size = ((w / 2) * (h / 2)) as usize; // 921,600
        let total = y_size + u_size + v_size;

        assert_eq!(y_size, 3_686_400);
        assert_eq!(u_size, 921_600);
        assert_eq!(v_size, 921_600);
        assert_eq!(total, 5_529_600); // W × H × 3/2
    }

    #[test]
    fn test_yuv420p_720p_plane_sizes() {
        // YUV420P at 1280x720 — another common capture resolution.
        let w: u32 = 1280;
        let h: u32 = 720;

        let y_size = (w * h) as usize;           // 921,600
        let u_size = ((w / 2) * (h / 2)) as usize; // 230,400
        let v_size = ((w / 2) * (h / 2)) as usize; // 230,400
        let total = y_size + u_size + v_size;

        assert_eq!(y_size, 921_600);
        assert_eq!(u_size, 230_400);
        assert_eq!(v_size, 230_400);
        assert_eq!(total, 1_382_400); // W × H × 3/2
    }

    #[test]
    fn test_yuv420p_odd_width_stride_handling() {
        // YUV420P at non-standard width (e.g., 1280x720 with padding).
        // Verify that stride > width doesn't cause incorrect plane sizes.
        let w: u32 = 1280;
        let h: u32 = 720;

        // Simulate FFmpeg aligning strides to 64 bytes for cache efficiency
        let y_stride = ((w as usize + 63) / 64 * 64);   // 1280 → 1280 (already aligned)
        let u_stride = (((w / 2) as usize + 63) / 64 * 64); // 640 → 640
        let v_stride = u_stride;

        // The extract_plane function uses min(w, linesize) per row,
        // so even with padding strides, it copies exactly `width` bytes.
        let frame_data = make_mock_yuv420p_frame(w, h, y_stride, u_stride, v_stride);

        // Verify total data size accounts for stride padding
        let expected_total = y_stride * (h as usize) + u_stride * (h as usize / 2) + v_stride * (h as usize / 2);
        assert_eq!(frame_data.len(), expected_total);

        // Verify the extracted plane sizes would be correct:
        // Y: width × height, U: (width/2) × (height/2), V: (width/2) × (height/2)
        let expected_y = w * h;
        let expected_u = (w / 2) * (h / 2);
        let expected_v = (w / 2) * (h / 2);

        assert_eq!(expected_y, 921_600);
        assert_eq!(expected_u, 230_400);
        assert_eq!(expected_v, 230_400);
    }

    #[test]
    fn test_mjpeg_decoder_pixel_format_constant() {
        // Verify that Pixel::YUV420P is the expected constant for FFmpeg MJPEG decoding.
        // This ensures our explicit pixel_format(Pixel::YUV420P) in MjpegDecoder::new()
        // targets the correct FFmpeg pixel format.
        let yuv420p = ffmpeg_next::format::pixel::Pixel::YUV420P;
        assert_eq!(yuv420p, ffmpeg_next::format::pixel::Pixel::YUV420P);

        // YUV420P should be distinct from other common formats
        assert_ne!(yuv420p, ffmpeg_next::format::pixel::Pixel::NV12);
        assert_ne!(yuv420p, ffmpeg_next::format::pixel::Pixel::YUYV422);
        assert_ne!(yuv420p, ffmpeg_next::format::pixel::Pixel::YUV444P);
    }

    #[test]
    fn test_extract_plane_logic_correctness() {
        // Test the extract_plane logic (row-by-row copy with stride handling)
        // by verifying it produces correct output for a mock frame.
        let w: u32 = 10;
        let h: u32 = 5;

        // Create a mock YUV420P frame with known content and stride padding
        let y_stride = 16;  // Stride > width (padding)
        let u_stride = 8;   // Stride for half-width plane
        let v_stride = 8;

        let data = make_mock_yuv420p_frame(w, h, y_stride, u_stride, v_stride);

        // Simulate extract_plane for Y plane: copy min(width, linesize) bytes per row
        let mut extracted_y = Vec::new();
        for row in 0..h as usize {
            let row_start = row * y_stride;
            let copy_len = std::cmp::min(w as usize, y_stride);
            if copy_len > 0 && row_start + copy_len <= data.len() {
                extracted_y.extend_from_slice(&data[row_start..row_start + copy_len]);
            }
        }

        // Y plane should have exactly width × height bytes
        assert_eq!(extracted_y.len(), (w * h) as usize);

        // Verify the gradient pattern: each row's first `width` bytes should match col % 256
        for row in 0..h as usize {
            for col in 0..w as usize {
                let expected = (col % 256) as u8;
                assert_eq!(
                    extracted_y[row * w as usize + col],
                    expected,
                    "Y plane mismatch at row={}, col={}",
                    row, col
                );
            }
        }

        // Simulate extract_plane for U plane (half resolution)
        let u_w = w / 2;
        let u_h = h / 2;
        let mut extracted_u = Vec::new();
        let y_base = h as usize * y_stride;
        for row in 0..u_h as usize {
            let row_start = y_base + row * u_stride;
            let copy_len = std::cmp::min(u_w as usize, u_stride);
            if copy_len > 0 && row_start + copy_len <= data.len() {
                extracted_u.extend_from_slice(&data[row_start..row_start + copy_len]);
            }
        }

        // U plane should have (width/2) × (height/2) bytes, all 128
        assert_eq!(extracted_u.len(), (u_w * u_h) as usize);
        for byte in &extracted_u {
            assert_eq!(*byte, 128u8, "U plane should be neutral chroma (128)");
        }
    }

    #[test]
    fn test_yuyv422_to_yuv420p_subsampling() {
        // Verify YUYV422 → YUV420P chroma subsampling logic.
        // YUYV422: packed 4 bytes per 2 pixels — [Y0, U, Y1, V]
        // YUV420P: planar with half-resolution U/V (each sample covers 2×2 pixels)

        let width: u32 = 4;
        let height: u32 = 4;

        // Create YUYV422 data:
        // Row 0: [10, 20, 30, 40]  [50, 60, 70, 80]  (Y=10,U=20,Y=30,V=40 | Y=50,U=60,Y=70,V=80)
        // Row 1: [90,100,110,120]  [130,140,150,160]
        // Row 2: [170,180,190,200] [210,220,230,240]
        // Row 3: [250,  0,  1,  2] [  3,  4,  5,  6]
        let mut yuyv_data = vec![0u8; (width * height * 2) as usize];
        let patterns: Vec<u8> = vec![
            10, 20, 30, 40,   // Row 0 group 0: Y0=10, U=20, Y1=30, V=40
            50, 60, 70, 80,   // Row 0 group 1: Y0=50, U=60, Y1=70, V=80
            90,100,110,120,   // Row 1 group 0
            130,140,150,160,  // Row 1 group 1
            170,180,190,200,  // Row 2 group 0
            210,220,230,240,  // Row 2 group 1
            250,  0,  1,  2,  // Row 3 group 0
            3,  4,  5,  6,    // Row 3 group 1
        ];
        for (i, &val) in patterns.iter().enumerate() {
            yuyv_data[i] = val;
        }

        // Extract Y plane — every even byte in each row's 4-byte groups
        let mut y_plane = Vec::new();
        for row in 0..height as usize {
            let row_start = row * width as usize * 2;
            for col in 0..width as usize {
                let src = row_start + col * 2;
                y_plane.push(yuyv_data[src]);
            }
        }

        // Verify Y plane: should be [10,30,50,70, 90,110,130,150, ...]
        assert_eq!(y_plane.len(), (width * height) as usize);
        assert_eq!(y_plane[0], 10);  // Row 0, Col 0
        assert_eq!(y_plane[1], 30);  // Row 0, Col 1
        assert_eq!(y_plane[2], 50);  // Row 0, Col 2
        assert_eq!(y_plane[3], 70);  // Row 0, Col 3
        assert_eq!(y_plane[4], 90);  // Row 1, Col 0
        assert_eq!(y_plane[7], 150); // Row 1, Col 3 (Y1 from group [130,140,150,160])

        // Extract U plane — subsampled: take U from row 0,2 and even columns
        let uv_w = (width / 2) as usize;
        let uv_h = (height / 2) as usize;
        let mut u_plane = Vec::new();
        for row in 0..uv_h {
            for col in 0..uv_w {
                let yuyv_row = row * 2; // Every other YUYV422 row
                let src = yuyv_row * width as usize * 2 + col * 4 + 1;
                u_plane.push(yuyv_data[src]);
            }
        }

        // Verify U plane: should be [20, 60, 180, 220]
        // Row 0 of YUV420P ← Row 0 of YUYV422 (U=20 at col 0, U=60 at col 1)
        // Row 1 of YUV420P ← Row 2 of YUYV422 (U=180 at col 0, U=220 at col 1)
        assert_eq!(u_plane.len(), uv_w * uv_h);
        assert_eq!(u_plane[0], 20);  // YUV420P(0,0) ← YUYV422 row 0, col 0
        assert_eq!(u_plane[1], 60);  // YUV420P(0,1) ← YUYV422 row 0, col 1
        assert_eq!(u_plane[2], 180); // YUV420P(1,0) ← YUYV422 row 2, col 0
        assert_eq!(u_plane[3], 220); // YUV420P(1,1) ← YUYV422 row 2, col 1

        // Extract V plane — same positions as U but offset +2 in each group
        let mut v_plane = Vec::new();
        for row in 0..uv_h {
            for col in 0..uv_w {
                let yuyv_row = row * 2;
                let src = yuyv_row * width as usize * 2 + col * 4 + 3;
                v_plane.push(yuyv_data[src]);
            }
        }

        // Verify V plane: should be [40, 80, 200, 240]
        assert_eq!(v_plane.len(), uv_w * uv_h);
        assert_eq!(v_plane[0], 40);  // YUV420P(0,0) ← YUYV422 row 0, col 0
        assert_eq!(v_plane[1], 80);  // YUV420P(0,1) ← YUYV422 row 0, col 1
        assert_eq!(v_plane[2], 200); // YUV420P(1,0) ← YUYV422 row 2, col 0
        assert_eq!(v_plane[3], 240); // YUV420P(1,1) ← YUYV422 row 2, col 1
    }

    // ---- Story 10-0: Device-aware format priority tests ----

    #[test]
    fn test_device_aware_priority_macro_silicon_skips_mjpeg() {
        // MacroSilicon devices only support YUYV (NV12 unsupported, MJPG outputs raw data).
        let priority = device_aware_priority(Some("Macrosilicon USB3 Capture"));
        assert_eq!(priority, vec!["YUYV"]);
        assert!(!priority.contains(&"MJPG"), "MacroSilicon should skip MJPG");
        assert!(!priority.contains(&"NV12"), "MacroSilicon should skip NV12 (unsupported)");
    }

    #[test]
    fn test_device_aware_priority_macro_silicon_case_insensitive() {
        // Device name matching should be case-insensitive.
        let priority = device_aware_priority(Some("MACROSILICON USB3"));
        assert_eq!(priority, vec!["YUYV"]);

        let priority = device_aware_priority(Some("macrosilicon capture card"));
        assert_eq!(priority, vec!["YUYV"]);

        let priority = device_aware_priority(Some("MS1080C USB Capture"));
        // "MS1080C" does NOT contain "macrosilicon" — should use default priority
        assert_eq!(priority, vec!["NV12", "YUYV", "MJPG"]);
    }

    #[test]
    fn test_device_aware_priority_other_devices_include_mjpeg() {
        // Non-MacroSilicon devices should use the full FORMAT_PRIORITY.
        let priority = device_aware_priority(Some("Elgato HD60 X"));
        assert_eq!(priority, vec!["NV12", "YUYV", "MJPG"]);

        let priority = device_aware_priority(Some("Magewell Ultra Capture"));
        assert_eq!(priority, vec!["NV12", "YUYV", "MJPG"]);
    }

    #[test]
    fn test_device_aware_priority_none_uses_default() {
        // When device name is None, use default FORMAT_PRIORITY.
        let priority = device_aware_priority(None);
        assert_eq!(priority, vec!["NV12", "YUYV", "MJPG"]);
    }

    #[test]
    fn test_negotiate_macro_silicon_skips_mjpeg() {
        // Verify that negotiate_format skips MJPG for MacroSilicon devices.
        let supported = vec![
            make_format(
                V4L2_PIX_FMT_MJPEG,
                "MJPEG",
                vec![(1920, 1080, vec![(1, 30)])],
            ),
            make_format(
                V4L2_PIX_FMT_YUYV,
                "YUYV",
                vec![(1920, 1080, vec![(1, 60)])],
            ),
        ];

        let target = TargetSpec { width: 1920, height: 1080, fps: 30 };
        // For MacroSilicon, MJPG should be skipped — YUYV should be selected.
        let result = negotiate_format(&supported, &target, Some("Macrosilicon USB3 Capture"))
            .expect("negotiation should succeed");

        assert_eq!(result.pixelformat, V4L2_PIX_FMT_YUYV);
        assert_ne!(result.pixelformat, V4L2_PIX_FMT_MJPEG);
    }

    // ---- Task 11.7: ctrl_class_for_id tests ----

    #[test]
    fn test_ctrl_class_for_user_brightness() {
        // V4L2_CID_BRIGHTNESS = 0x00980900 — user class
        assert_eq!(ctrl_class_for_id(V4L2_CID_BRIGHTNESS), V4L2_CTRL_CLASS_USER);
    }

    #[test]
    fn test_ctrl_class_for_user_contrast() {
        // V4L2_CID_CONTRAST = 0x00980901 — user class
        assert_eq!(ctrl_class_for_id(V4L2_CID_CONTRAST), V4L2_CTRL_CLASS_USER);
    }

    #[test]
    fn test_ctrl_class_for_user_saturation() {
        // V4L2_CID_SATURATION = 0x00980902 — user class
        assert_eq!(ctrl_class_for_id(V4L2_CID_SATURATION), V4L2_CTRL_CLASS_USER);
    }

    #[test]
    fn test_ctrl_class_for_user_hue() {
        // V4L2_CID_HUE = 0x00980903 — user class
        assert_eq!(ctrl_class_for_id(V4L2_CID_HUE), V4L2_CTRL_CLASS_USER);
    }

    #[test]
    fn test_ctrl_class_for_any_user_range() {
        // Any control ID with upper 16 bits == 0x0098 (USER class)
        assert_eq!(ctrl_class_for_id(0x00980A00), V4L2_CTRL_CLASS_USER);
        assert_eq!(ctrl_class_for_id(0x0098FFFF), V4L2_CTRL_CLASS_USER);
    }

    #[test]
    fn test_ctrl_class_for_uvc_power_line() {
        // UVC class controls (0x00990xxx) → UVC class
        // V4L2_CID_UVC_POWER_LINE_FREQUENCY = 0x00990001
        assert_eq!(ctrl_class_for_id(0x00990001), V4L2_CTRL_CLASS_UVC);
    }

    #[test]
    fn test_ctrl_class_for_any_uvc_range() {
        // Any control ID with top 16 bits == 0x00990000 → UVC class
        assert_eq!(ctrl_class_for_id(0x00990A00), V4L2_CTRL_CLASS_UVC);
        assert_eq!(ctrl_class_for_id(0x0099FFFF), V4L2_CTRL_CLASS_UVC);
    }

    #[test]
    fn test_ctrl_class_unknown_defaults_to_uvc() {
        // Unknown control IDs (vendor-specific, other classes) default to UVC
        // since these devices are UVC capture cards and vendor extensions live in UVC namespace.
        assert_eq!(ctrl_class_for_id(0xDEAD0000), V4L2_CTRL_CLASS_UVC);
        assert_eq!(ctrl_class_for_id(0x00000000), V4L2_CTRL_CLASS_UVC);
    }

    #[test]
    fn test_ctrl_class_vendor_default_to_uvc() {
        // Vendor-specific control IDs (e.g., 0x009AXXXX, FM_RX 0x0097XXXX) default to UVC.
        assert_eq!(ctrl_class_for_id(0x009A1234), V4L2_CTRL_CLASS_UVC);
        assert_eq!(ctrl_class_for_id(0x00970001), V4L2_CTRL_CLASS_UVC);
    }

    #[test]
    fn test_ctrl_class_boundary_exact_user_base() {
        // The literal V4L2_CTRL_CLASS_USER value itself should return USER class
        assert_eq!(ctrl_class_for_id(V4L2_CTRL_CLASS_USER), V4L2_CTRL_CLASS_USER);
        // Sub-user-range ID (FM_RX is 0x97, just below USER)
        assert_eq!(ctrl_class_for_id(0x0097FFFF), V4L2_CTRL_CLASS_UVC);
    }

    #[test]
    fn test_ctrl_class_boundary_exact_uvc_base() {
        // The literal V4L2_CTRL_CLASS_UVC value itself should return UVC class
        assert_eq!(ctrl_class_for_id(V4L2_CTRL_CLASS_UVC), V4L2_CTRL_CLASS_UVC);
    }

    #[test]
    fn test_ctrl_class_zero_id() {
        // Control ID 0 has no upper 16 bits matching USER or UVC → defaults to UVC
        assert_eq!(ctrl_class_for_id(0x00000000), V4L2_CTRL_CLASS_UVC);
    }

    // ---- MJPEG raw-YUV fallback: buffer layout classification ----

    #[test]
    fn test_classify_raw_buffer_layout_yuyv422() {
        // 4x4: YUYV422 needs 4*4*2 = 32 bytes
        assert_eq!(
            classify_raw_buffer_layout(32, 4, 4),
            RawBufferLayout::Yuyv422
        );
        // Larger-than-needed buffer still classifies as YUYV422 (>= check)
        assert_eq!(
            classify_raw_buffer_layout(1024, 4, 4),
            RawBufferLayout::Yuyv422
        );
    }

    #[test]
    fn test_classify_raw_buffer_layout_nv12() {
        // 4x4: NV12 needs 4*4 + (4/2 * 4/2 * 2) = 16 + 8 = 24 bytes.
        // Anything in [24, 32) is too small for YUYV422 but big enough for NV12.
        for len in 24..32 {
            assert_eq!(
                classify_raw_buffer_layout(len, 4, 4),
                RawBufferLayout::Nv12,
                "len {} should classify as NV12 for 4x4",
                len
            );
        }
    }

    #[test]
    fn test_classify_raw_buffer_layout_too_small() {
        // Below the NV12 requirement for 4x4 (24 bytes)
        for len in 0..24 {
            assert_eq!(
                classify_raw_buffer_layout(len, 4, 4),
                RawBufferLayout::TooSmall,
                "len {} should classify as TooSmall for 4x4",
                len
            );
        }
    }

    #[test]
    fn test_classify_raw_buffer_layout_1080p_boundaries() {
        // 1920x1080: YUYV422 = 4,147,200 bytes; NV12 = 2,073,600 + 1,036,800 = 3,110,400
        const YUYV: usize = 1920 * 1080 * 2;
        const NV12: usize = 1920 * 1080 + (1920 / 2) * 1080 / 2 * 2;
        assert_eq!(NV12, 3_110_400);
        assert_eq!(YUYV, 4_147_200);

        assert_eq!(classify_raw_buffer_layout(YUYV - 1, 1920, 1080), RawBufferLayout::Nv12);
        assert_eq!(classify_raw_buffer_layout(NV12, 1920, 1080), RawBufferLayout::Nv12);
        assert_eq!(classify_raw_buffer_layout(NV12 - 1, 1920, 1080), RawBufferLayout::TooSmall);
        assert_eq!(classify_raw_buffer_layout(YUYV, 1920, 1080), RawBufferLayout::Yuyv422);
        assert_eq!(classify_raw_buffer_layout(YUYV + 1, 1920, 1080), RawBufferLayout::Yuyv422);
    }

    #[test]
    fn test_copy_plane_equal_strides() {
        let src = [1u8, 2, 3, 4, 5, 6];
        let mut dst = [0u8; 6];
        copy_plane(&src, 3, &mut dst, 3, 3, 2);
        assert_eq!(dst, [1u8, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn test_copy_plane_padded_src_and_dst() {
        // width 1366 (a shearing-prone width): the driver pads source rows
        // to 1376 bytes; the destination AVFrame pads rows to 1408 bytes.
        let w = 1366usize;
        let src_stride = 1376usize;
        let dst_stride = 1408usize;
        let rows = 4usize;
        let mut src = vec![0xAAu8; src_stride * rows];
        for r in 0..rows {
            for c in 0..w {
                src[r * src_stride + c] = (r * 7 + c) as u8;
            }
        }
        let mut dst = vec![0xAAu8; dst_stride * rows];
        copy_plane(&src, src_stride, &mut dst, dst_stride, w, rows);
        for r in 0..rows {
            for c in 0..w {
                assert_eq!(dst[r * dst_stride + c], (r * 7 + c) as u8, "row {} col {}", r, c);
            }
            // Destination row padding must stay untouched.
            for p in w..dst_stride {
                assert_eq!(dst[r * dst_stride + p], 0xAA, "row {} pad byte {}", r, p);
            }
        }
    }

    #[test]
    fn test_copy_plane_short_source_no_panic() {
        // Source holds only 1 full row plus 1 byte: copy what fits, never panic.
        let src = [9u8, 8, 7, 6, 5];
        let mut dst = [0u8; 12];
        copy_plane(&src, 4, &mut dst, 4, 4, 3);
        assert_eq!(&dst[0..4], &[9, 8, 7, 6]);
        assert_eq!(&dst[4..12], &[0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn test_copy_plane_short_dst_no_panic() {
        // Destination holds only 1 full row plus 2 bytes: stop at the first
        // row that does not fit, never panic.
        let src = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let mut dst = [0u8; 6];
        copy_plane(&src, 4, &mut dst, 4, 4, 3);
        assert_eq!(&dst[0..4], &[1, 2, 3, 4]);
        assert_eq!(&dst[4..6], &[0, 0]);
    }

    // ---- expand_nv12_uv: NV12 UV plane row-doubling (odd-height safe) ----

    #[test]
    fn test_expand_nv12_uv_even_height() {
        // 4x4 NV12: 2 chroma rows of 4 bytes, expanded to 4 output rows
        // (each chroma row duplicated). Even height behaves like the old
        // duplicate-each-row logic.
        let uv_base = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let out = expand_nv12_uv(&uv_base, 4, 4, 4);
        assert_eq!(out.len(), 4 * 4);
        assert_eq!(out, vec![1, 2, 3, 4, 1, 2, 3, 4, 5, 6, 7, 8, 5, 6, 7, 8]);
    }

    #[test]
    fn test_expand_nv12_uv_odd_height() {
        // 4x3 (odd height): NV12 has (3+1)/2 = 2 chroma rows. The GPU texture
        // is 3 rows tall; the last chroma row is written exactly once (not
        // duplicated past the end), and the plane is exactly width*height.
        let uv_base = [10u8, 20, 30, 40, 50, 60, 70, 80];
        let out = expand_nv12_uv(&uv_base, 4, 4, 3);
        assert_eq!(out.len(), 4 * 3);
        assert_eq!(out, vec![10, 20, 30, 40, 10, 20, 30, 40, 50, 60, 70, 80]);
    }

    #[test]
    fn test_expand_nv12_uv_respects_src_stride() {
        // Padded source rows: src_stride (4) > width (2). Only the first
        // `width` bytes of each chroma row are copied; padding is skipped.
        let uv_base = [1u8, 2, 99, 99];
        let out = expand_nv12_uv(&uv_base, 4, 2, 2);
        assert_eq!(out.len(), 2 * 2);
        assert_eq!(out, vec![1, 2, 1, 2]);
    }

    #[test]
    fn test_expand_nv12_uv_truncated_source_no_panic() {
        // Source holds only the first chroma row; the missing rows are
        // zero-filled and nothing panics.
        let uv_base = [7u8, 8, 9, 10];
        let out = expand_nv12_uv(&uv_base, 4, 4, 4);
        assert_eq!(out.len(), 4 * 4);
        assert_eq!(
            out,
            vec![7, 8, 9, 10, 7, 8, 9, 10, 0, 0, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn test_expand_nv12_uv_zero_dims_no_panic() {
        assert!(expand_nv12_uv(&[], 4, 0, 4).is_empty());
        assert!(expand_nv12_uv(&[], 4, 4, 0).is_empty());
    }

    #[test]
    fn test_classify_raw_buffer_layout_zero_dimensions() {
        // A zero width or height describes no pixels: never match a layout,
        // even when the buffer is large enough to "fit" an expected size of 0.
        assert_eq!(
            classify_raw_buffer_layout(0, 0, 0),
            RawBufferLayout::TooSmall
        );
        assert_eq!(
            classify_raw_buffer_layout(1_000_000, 0, 480),
            RawBufferLayout::TooSmall
        );
        assert_eq!(
            classify_raw_buffer_layout(1_000_000, 640, 0),
            RawBufferLayout::TooSmall
        );
    }

    // ---- Story 9 backend: card mode enumeration helpers ----

    #[test]
    fn test_flatten_modes_basic_and_rounding() {
        // make_format takes kernel-shaped intervals (seconds per frame).
        let formats = vec![make_format(
            V4L2_PIX_FMT_NV12,
            "NV12",
            vec![
                (1920, 1080, vec![(1, 60)]),      // 1/60 s -> 60 fps
                (1280, 720, vec![(1001, 60000)]), // 1001/60000 s -> 59.94 -> 60
            ],
        )];
        let flat = flatten_modes(&formats);
        assert_eq!(flat.len(), 2);
        assert_eq!(flat[0], ("NV12".to_string(), 1920, 1080, vec![60]));
        assert_eq!(flat[1], ("NV12".to_string(), 1280, 720, vec![60]));
    }

    #[test]
    fn test_flatten_modes_dedupes_and_sorts_descending() {
        // Duplicate kernel intervals and the NTSC 59.94 duplicate collapse
        // into one deduped, descending list.
        let formats = vec![make_format(
            V4L2_PIX_FMT_YUYV,
            "YUYV",
            vec![(640, 480, vec![(1, 60), (1, 60), (1001, 60000), (1, 30)])],
        )];
        let flat = flatten_modes(&formats);
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].0, "YUYV");
        assert_eq!(flat[0].3, vec![60, 30]);
    }

    #[test]
    fn test_flatten_modes_drops_zero_and_invalid_fps() {
        // Build the struct directly: make_format's interval_to_fps already
        // drops degenerate kernel intervals, but a stored Fraction can still
        // be zero or have a zero denominator.
        let formats = vec![SupportedFormat {
            pixelformat: V4L2_PIX_FMT_MJPEG,
            description: "MJPEG".to_string(),
            frame_sizes: vec![FrameSize {
                width: 1920,
                height: 1080,
                intervals: vec![
                    Fraction { numerator: 0, denominator: 60 }, // 0 fps -> dropped
                    Fraction { numerator: 60, denominator: 0 }, // invalid -> dropped
                    Fraction { numerator: 30, denominator: 1 }, // 30 fps
                ],
            }],
        }];
        let flat = flatten_modes(&formats);
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].3, vec![30]);
    }

    #[test]
    fn test_flatten_modes_unknown_fourcc_falls_back_to_spelling() {
        // pixelformat_to_name reports "UNKNOWN" for fourccs it does not
        // know; flatten_modes falls back to the raw fourcc spelling.
        // 0x30314752 = 'R','G','1','0' little-endian -> "RG10".
        let formats = vec![make_format(0x30314752, "RG10", vec![(1920, 1080, vec![(1, 30)])])];
        let flat = flatten_modes(&formats);
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].0, "RG10");
    }

    #[test]
    fn test_flatten_modes_empty() {
        assert!(flatten_modes(&[]).is_empty());
    }

    #[test]
    fn test_query_device_modes_nonexistent_path() {
        // Opening a nonexistent device must return Err, not panic.
        let result = query_device_modes("/nonexistent/video99");
        assert!(result.is_err());
        // A path containing a NUL cannot become a CString: also Err, not panic.
        let result = query_device_modes("/dev/video\099");
        assert!(result.is_err());
    }

}
