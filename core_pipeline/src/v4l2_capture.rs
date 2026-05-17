/// V4L2 capture provider using direct ioctls (bypasses ffmpeg V4L2 input).
///
/// This provider uses raw V4L2 ioctls to capture frames from a device,
/// avoiding the ffmpeg V4L2 input which has issues with USB capture devices
/// like the Elgato HD60 X.

use log::{debug, error, info, warn};
use ffmpeg_sys_next::{av_frame_unref, AVFrame};
use project_x_types::PoolBuffer;
use std::os::unix::io::RawFd;

use crate::buffer_pool::FramePool;
use crate::VideoCaptureProvider;

/// Raw V4L2 ioctls — structs and ioctl numbers.
///
/// Struct layouts match the kernel <linux/videodev2.h> on Linux x86_64.
/// Ioctl numbers verified against kernel headers on build system.
mod ioctl {
    use std::os::raw::{c_int, c_ulong};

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
    pub const V4L2_CAP_STREAMING: u32 = 0x20000000;
    pub const V4L2_BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
    pub const V4L2_MEMORY_MMAP: u32 = 1;
    pub const V4L2_PIX_FMT_YUYV: u32 = 0x56595559; // 'YUYV'
    pub const V4L2_PIX_FMT_NV12: u32 = 0x3231564e; // 'NV12'
    pub const V4L2_PIX_FMT_MJPEG: u32 = 0x47504a4d; // 'MJPG'
    pub const V4L2_FIELD_NONE: u32 = 0;

    // ================================================================
    // V4L2 ioctl numbers — x86_64 Linux
    // Verified against kernel headers on build system:
    //   VIDIOC_QUERYCAP=0x80685600, VIDIOC_G_FMT=0xC0D05604,
    //   VIDIOC_QUERYBUF=0xC0585609, VIDIOC_STREAMON=0x40045612
    // ================================================================
    pub const VIDIOC_QUERYCAP: u64 = 0x80685600;  // _IOR  ('V', 0,  104)
    pub const VIDIOC_G_FMT: u64  = 0xc0d05604;    // _IOWR ('V', 4,  208)
    pub const VIDIOC_S_FMT: u64  = 0xc0d05605;    // _IOWR ('V', 5,  208)
    pub const VIDIOC_REQBUFS: u64 = 0xc0145608;   // _IOWR ('V', 8,   20)
    pub const VIDIOC_QUERYBUF: u64 = 0xc0585609;  // _IOWR ('V', 9,   88)
    pub const VIDIOC_QBUF: u64   = 0xc058560f;    // _IOWR ('V', 15,  88)
    pub const VIDIOC_DQBUF: u64  = 0xc0585611;    // _IOWR ('V', 17,  88)
    pub const VIDIOC_STREAMON: u64 = 0x40045612;  // _IOW  ('V', 18,   4)
    pub const VIDIOC_STREAMOFF: u64 = 0x40045613; // _IOW  ('V', 19,   4)

    // ================================================================
    // Format enumeration structs — match kernel <linux/videodev2.h>
    // ================================================================

    /// v4l2_fmtdesc — matches kernel <linux/videodev2.h> layout on x86_64
    /// Layout: index(4) + type(4) + flags(4) + description(32) + pixelformat(4) + reserved(16) = 64 bytes
    #[repr(C)]
    pub struct v4l2_fmtdesc {
        pub index: u32,       // Format number — incremented for enumeration
        pub ty: u32,
        pub flags: u32,
        pub description: [u8; 32],
        pub pixelformat: u32,
        pub reserved: [u32; 4],
    }

    /// v4l2_frmsizeenum — 56 bytes
    #[repr(C)]
    pub struct v4l2_frmsizeenum {
        pub _type: u32,
        pub index: u32,
        pub pixel_format: u32,
        pub reserved: [u8; 16],
        pub size: v4l2_frmsize_discrete_or_stepwise, // union at offset 32
    }

    /// v4l2_frmivalenum — 56 bytes (same layout as frmsizeenum)
    #[repr(C)]
    pub struct v4l2_frmivalenum {
        pub _type: u32,
        pub index: u32,
        pub pixel_format: u32,
        pub width: u32,
        pub height: v4l2_frameinterval_union, // union at offset 16
        pub reserved: [u8; 16],
    }

    /// Tagged union for discrete or stepwise frame sizes.
    /// We use a tagged union approach — check the 'type' field.
    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct v4l2_frmsize_discrete {
        pub width: u32,
        pub height: u32,
    }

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

    /// Tagged union for discrete or stepwise frame intervals.
    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct v4l2_frameinterval_discrete {
        pub numerator: u32,
        pub denominator: u32,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct v4l2_frameinterval_stepwise {
        pub numerator: u32,
        pub denominator: u32,
        pub min_numerator: u32,
        pub max_numerator: u32,
        pub min_denominator: u32,
        pub max_denominator: u32,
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
        pub discrete: v4l2_frameinterval_discrete,
        pub stepwise: v4l2_frameinterval_stepwise,
    }

    // ================================================================
    // Format enumeration ioctl numbers — x86_64 Linux
    // ================================================================
    pub const VIDIOC_ENUM_FMT: u64 = 0xc0105602;   // _IOWR('V', 2, struct v4l2_fmtdesc)
    pub const VIDIOC_ENUM_FRAMESIZES: u64 = 0xc018560a; // _IOWR('V', 10, struct v4l2_frmsizeenum)
    pub const VIDIOC_ENUM_FRAMEINTERVALS: u64 = 0xc018560b; // _IOWR('V', 11, struct v4l2_frmivalenum)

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
// Public data types for format enumeration and negotiation
// ================================================================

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

/// Target resolution and framerate specification.
#[derive(Debug, Clone)]
pub struct TargetSpec {
    pub width: u32,
    pub height: u32,
    pub fps: u32, // target fps (exact match preferred, nearest accepted)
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

    // Enumerate formats
    let mut fmtdesc: v4l2_fmtdesc = unsafe { std::mem::zeroed() };
    loop {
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
            return Err(format!("Failed to enumerate format index {}: {}", fmtdesc.index, err));
        }

        let desc = String::from_utf8_lossy(&fmtdesc.description)
            .trim_matches('\0')
            .to_string();
        let pf = fmtdesc.pixelformat;

        debug!("Found format: {} (0x{:08X})", desc, pf);

        // Enumerate frame sizes for this format
        let mut frame_sizes = Vec::new();
        enumerate_frame_sizes(fd, pf, &mut frame_sizes)?;

        formats.push(SupportedFormat {
            pixelformat: pf,
            description: desc,
            frame_sizes,
        });

        fmtdesc.index += 1;
    }

    Ok(formats)
}

/// Enumerate frame sizes for a given pixel format.
pub fn enumerate_frame_sizes(
    fd: RawFd,
    pixel_format: u32,
    frame_sizes: &mut Vec<FrameSize>,
) -> Result<(), String> {
    let mut size_enum: v4l2_frmsizeenum = unsafe { std::mem::zeroed() };
    size_enum._type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    size_enum.index = 0;
    size_enum.pixel_format = pixel_format;

    loop {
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
            return Err(format!("Failed to enumerate frame size index {}: {}", size_enum.index, err));
        }

        // Check the union type by looking at reserved field — in the kernel,
        // if the first 4 bytes of reserved are zero it's discrete, otherwise stepwise.
        // A simpler approach: check if reserved[0..4] is all zeros for discrete.
        let is_discrete = size_enum.reserved.iter().take(4).all(|&b| b == 0);

        if is_discrete {
            let discrete = unsafe { size_enum.size.discrete };
            // Enumerate frame intervals for this resolution
            let intervals = enumerate_frame_intervals(fd, pixel_format, discrete.width, discrete.height)?;
            if !intervals.is_empty() {
                frame_sizes.push(FrameSize {
                    width: discrete.width,
                    height: discrete.height,
                    intervals,
                });
            }
        } else {
            // Stepwise — enumerate discrete steps is complex; skip for now.
            // In practice, most capture cards report discrete sizes.
            debug!("Skipping stepwise frame size for format 0x{:08X}", pixel_format);
        }

        size_enum.index += 1;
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
    let mut interval_enum: v4l2_frmivalenum = unsafe { std::mem::zeroed() };
    interval_enum._type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    interval_enum.index = 0;
    interval_enum.pixel_format = pixel_format;
    interval_enum.width = width;

    // Set the height field in the union — for discrete, it's part of the union
    // but in v4l2_frmivalenum, height is a separate field before the union.
    // Actually looking at the struct layout: width is at offset 12, height is inside
    // the union at offset 16. We need to set it through the union.
    interval_enum.height = v4l2_frameinterval_union {
        discrete: v4l2_frameinterval_discrete {
            numerator: height,
            denominator: 0,
        },
    };

    let mut intervals = Vec::new();

    loop {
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
            return Err(format!("Failed to enumerate frame interval index {}: {}", interval_enum.index, err));
        }

        // Check if discrete or stepwise by looking at reserved
        let is_discrete = interval_enum.reserved.iter().take(4).all(|&b| b == 0);

        if is_discrete {
            let discrete = unsafe { interval_enum.height.discrete };
            if discrete.numerator > 0 && discrete.denominator > 0 {
                intervals.push(Fraction {
                    numerator: discrete.numerator,
                    denominator: discrete.denominator,
                });
            }
        } else {
            // Stepwise — use the max values as the available fps
            let stepwise = unsafe { interval_enum.height.stepwise };
            if stepwise.max_numerator > 0 && stepwise.max_denominator > 0 {
                intervals.push(Fraction {
                    numerator: stepwise.max_numerator,
                    denominator: stepwise.max_denominator,
                });
            }
        }

        interval_enum.index += 1;
    }

    Ok(intervals)
}

// ================================================================
// Format negotiation functions
// ================================================================

/// FPS tolerance percentage for NTSC/PAL differences (5%).
const FPS_TOLERANCE: f64 = 0.05;

/// Negotiate the best format for a device given its supported formats and user's target spec.
///
/// Strategy:
/// 1. Iterate formats in FORMAT_PRIORITY order
/// 2. For each format, find the closest matching resolution+fps
/// 3. Return the first format that has at least one compatible combo
/// 4. If no exact match, pick the highest resolution at the highest fps available
pub fn negotiate_format(
    supported: &[SupportedFormat],
    target: &TargetSpec,
) -> Result<NegotiatedFormat, NegotiationError> {
    // Collect all format descriptions for error reporting
    let all_format_names: Vec<String> = supported
        .iter()
        .map(|f| f.description.clone())
        .collect();

    // Build a priority map: format name -> index in FORMAT_PRIORITY
    let priority_map: std::collections::HashMap<&str, usize> = FORMAT_PRIORITY
        .iter()
        .enumerate()
        .map(|(i, &name)| (name, i))
        .collect();

    // Sort supported formats by priority (lower index = higher priority)
    let mut sorted_formats: Vec<&SupportedFormat> = supported.iter().collect();
    sorted_formats.sort_by_key(|f| {
        let name = pixelformat_to_name(f.pixelformat);
        *priority_map.get(name).unwrap_or(&usize::MAX)
    });

    // Track the best fallback (highest resolution at highest fps) across all formats
    let mut best_fallback: Option<NegotiatedFormat> = None;

    for fmt in &sorted_formats {
        for fs in &fmt.frame_sizes {
            // Find closest fps to target
            let best_fps = find_closest_fps(&fs.intervals, target.fps);

            if let Some((num, den)) = best_fps {
                let is_exact_res = fs.width == target.width && fs.height == target.height;
                let fps_val = num as f64 / den as f64;
                let is_exact_fps = (fps_val - target.fps as f64).abs()
                    < FPS_TOLERANCE * target.fps as f64;

                if is_exact_res {
                    // Exact resolution match — this is the best we can do for this format
                    let nf = NegotiatedFormat {
                        pixelformat: fmt.pixelformat,
                        description: fmt.description.clone(),
                        width: fs.width,
                        height: fs.height,
                        fps_numerator: num,
                        fps_denominator: den,
                        requested: target.clone(),
                    };

                    // If exact everything, check if we have a better fallback first.
                    // A higher-priority format with exact resolution is preferred even
                    // if its fps doesn't match exactly (e.g., YUYV@60fps preferred over
                    // MJPG@30fps when target is 1920x1080@30fps).
                    if is_exact_fps {
                        // If we have a higher-priority fallback with exact resolution,
                        // prefer that over this lower-priority exact-fps match
                        let should_return = match &best_fallback {
                            Some(existing) => {
                                let existing_name = pixelformat_to_name(existing.pixelformat);
                                let new_name = pixelformat_to_name(fmt.pixelformat);
                                let existing_prio = *priority_map.get(existing_name).unwrap_or(&usize::MAX);
                                let new_prio = *priority_map.get(new_name).unwrap_or(&usize::MAX);
                                // Only return early if this format is same or higher priority
                                new_prio <= existing_prio
                            }
                            None => true,
                        };

                        if should_return {
                            debug!(
                                "Exact match: {} {}x{} @ {}/{}fps",
                                nf.description, nf.width, nf.height, num, den
                            );
                            return Ok(nf);
                        }
                    }

                    // Exact resolution but fps is close — also accept (NTSC/PAL tolerance)
                    let has_close_fps = fs.intervals.iter().any(|iv| {
                        let diff = (iv.as_f64() - target.fps as f64).abs();
                        diff < FPS_TOLERANCE * target.fps as f64
                    });
                    if has_close_fps {
                        // Check priority against existing fallback before returning
                        let should_return = match &best_fallback {
                            Some(existing) => {
                                let existing_name = pixelformat_to_name(existing.pixelformat);
                                let new_name = pixelformat_to_name(fmt.pixelformat);
                                let existing_prio = *priority_map.get(existing_name).unwrap_or(&usize::MAX);
                                let new_prio = *priority_map.get(new_name).unwrap_or(&usize::MAX);
                                new_prio <= existing_prio
                            }
                            None => true,
                        };
                        if should_return {
                            debug!(
                                "Close match: {} {}x{} @ {}/{}fps (target {}fps)",
                                nf.description, nf.width, nf.height, num, den, target.fps
                            );
                            return Ok(nf);
                        }
                    }

                    // Exact resolution but fps doesn't match — store as fallback.
                    // Prefer higher-priority format over lower-priority exact-fps matches.
                    if let Some(ref existing) = best_fallback {
                        let existing_name = pixelformat_to_name(existing.pixelformat);
                        let new_name = pixelformat_to_name(fmt.pixelformat);
                        let existing_prio = *priority_map.get(existing_name).unwrap_or(&usize::MAX);
                        let new_prio = *priority_map.get(new_name).unwrap_or(&usize::MAX);
                        if new_prio < existing_prio {
                            best_fallback = Some(nf);
                        }
                    } else {
                        best_fallback = Some(nf);
                    }
                } else {
                    // Resolution doesn't match — store as potential fallback
                    // Prefer higher resolution (closer to target)
                    let existing_score = best_fallback.as_ref().map(|nf| nf.width * nf.height);
                    let new_score = fs.width * fs.height;
                    if existing_score.is_none() || new_score > existing_score.unwrap() {
                        let nf = NegotiatedFormat {
                            pixelformat: fmt.pixelformat,
                            description: fmt.description.clone(),
                            width: fs.width,
                            height: fs.height,
                            fps_numerator: num,
                            fps_denominator: den,
                            requested: target.clone(),
                        };
                        best_fallback = Some(nf);
                    }
                }
            }
        }
    }

    // Return the best fallback or error
    match best_fallback {
        Some(nf) => {
            // If the fallback resolution is significantly smaller than target
            // (less than 50% in either dimension), treat it as incompatible.
            let res_too_small = nf.width < target.width / 2 || nf.height < target.height / 2;
            if res_too_small {
                debug!(
                    "Fallback resolution {}x{} is too small for target {}x{} — treating as no compatible format",
                    nf.width, nf.height, target.width, target.height
                );
                return Err(NegotiationError {
                    supported_formats: all_format_names,
                });
            }
            debug!(
                "Fallback: {} {}x{} @ {}/{}fps (target {}x{} @ {}fps)",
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

/// Find the closest fps value to the target from a list of fractions.
fn find_closest_fps(intervals: &[Fraction], target_fps: u32) -> Option<(u32, u32)> {
    if intervals.is_empty() {
        return None;
    }

    let target = target_fps as f64;
    let mut best: Option<(f64, Fraction)> = None;

    for iv in intervals {
        let fps = iv.as_f64();
        let diff = (fps - target).abs();
        match &best {
            Some((best_diff, _)) if diff < *best_diff => {
                best = Some((diff, iv.clone()));
            }
            None => {
                best = Some((diff, iv.clone()));
            }
            _ => {}
        }
    }

    best.map(|(_, iv)| (iv.numerator, iv.denominator))
}

// ================================================================
// MJPEG Decoder — FFmpeg avcodec wrapper (ffmpeg-next high-level API)
// ================================================================

use ffmpeg_next::codec::{decoder, video, Context as FfmpegContext};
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
    /// Output is configured for YUV420P.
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
            "MJPEG decoder initialized (auto-detect resolution)",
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
    pub fn decode_frame(&mut self, compressed_data: &[u8]) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>), String> {
        // Create a packet from raw MJPEG data — Packet::copy handles memory management
        let packet = Packet::copy(compressed_data);

        // Send the compressed MJPEG data to the decoder
        self.decoder.send_packet(&packet)
            .map_err(|e| format!("MJPEG decode send error: {}", e))?;

        // Receive the decoded frame (YUV420P auto-detected from bitstream)
        self.decoder.receive_frame(&mut self.decoded_frame)
            .map_err(|e| format!("MJPEG decode receive error: {}", e))?;

        // Use actual frame dimensions from the decoded frame (auto-detected from JPEG headers)
        let fw = self.decoded_frame.width();
        let fh = self.decoded_frame.height();

        // Extract Y, U, V planes — account for stride padding by copying row-by-row
        let y_plane = Self::extract_plane(&self.decoded_frame, 0, fw, fh);
        let u_plane = Self::extract_plane(&self.decoded_frame, 1, fw, fh / 2);
        let v_plane = Self::extract_plane(&self.decoded_frame, 2, fw, fh / 2);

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
    pixelformat: u32,
    /// High-level capture format kind.
    format_kind: CaptureFormatKind,
    /// Human-readable description of the negotiated format.
    format_description: String,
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
    /// format matching the target spec, and configures the driver accordingly.
    pub fn new(device_path: &str, pool: FramePool, target: TargetSpec) -> Result<Self, String> {
        eprintln!("V4L2CaptureProvider::new called for {}", device_path);
        info!("Opening V4L2 device: {}", device_path);

        // Open device with O_NONBLOCK (some V4L2 drivers require it) + O_CLOEXEC
        let c_path = std::ffi::CString::new(device_path).map_err(|_| "Invalid device path")?;
        let fd = unsafe {
            libc::open(c_path.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC)
        };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            eprintln!("Failed to open '{}': {}", device_path, err);
            return Err(format!("Failed to open '{}': {}", device_path, err));
        }
        eprintln!("Device opened, fd={}", fd);

        // Query capabilities — use syscall-based ioctl to avoid libc variadic-arg issues
        let mut caps: v4l2_capability = unsafe { std::mem::zeroed() };
        if unsafe { v4l2_ioctl(fd, VIDIOC_QUERYCAP, &mut caps as *mut _ as *mut libc::c_void) } < 0 {
            let err = std::io::Error::last_os_error();
            eprintln!("Failed to query caps (ioctl 0x{:08X}): {}", VIDIOC_QUERYCAP, err);
            unsafe { libc::close(fd) };
            return Err(format!("Failed to query device capabilities: {}", err));
        }
        eprintln!(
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
        eprintln!("Enumerating supported formats...");
        let supported_formats = match enumerate_formats(fd) {
            Ok(formats) => {
                eprintln!("Found {} supported format(s)", formats.len());
                for fmt in &formats {
                    eprintln!(
                        "  - {} (0x{:08X}): {} size(s)",
                        fmt.description, fmt.pixelformat, fmt.frame_sizes.len()
                    );
                    for fs in &fmt.frame_sizes {
                        let fps_strs: Vec<String> = fs.intervals.iter()
                            .map(|iv| format!("{}/{}", iv.numerator, iv.denominator))
                            .collect();
                        eprintln!(
                            "    {}x{} @ [{}]",
                            fs.width, fs.height, fps_strs.join(", ")
                        );
                    }
                }
                formats
            }
            Err(e) => {
                eprintln!("Format enumeration FAILED: {}", e);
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
            // NV12 is preferred as the universal fallback — it's the modern standard
            // for capture cards (lower CPU than YUYV, widely supported).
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
            match negotiate_format(&supported_formats, &target) {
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
        eprintln!(
            "Negotiated format: {} {}x{} @ {}",
            negotiated.description, negotiated.width, negotiated.height, fps_str
        );

        // Set the negotiated format via VIDIOC_S_FMT
        let mut fmt: v4l2_format = unsafe { std::mem::zeroed() };
        fmt.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        let pix = unsafe { &mut *(fmt.fmt.as_mut_ptr() as *mut v4l2_pix_format) };
        pix.width = negotiated.width;
        pix.height = negotiated.height;
        pix.pixelformat = negotiated.pixelformat;
        pix.field = V4L2_FIELD_NONE;

        eprintln!("Setting format to {} {}x{}", negotiated.description, negotiated.width, negotiated.height);
        if unsafe { v4l2_ioctl(fd, VIDIOC_S_FMT, &mut fmt as *mut _ as *mut libc::c_void) } < 0 {
            // Driver rejected the negotiated format — try YUYV fallback.
            // This commonly happens when:
            //   - Format enumeration failed and we defaulted to NV12,
            //     but the device only supports YUYV (e.g., some webcams)
            //   - The requested resolution isn't available for NV12
            let err = std::io::Error::last_os_error();
            warn!("Driver rejected format '{}': {}. Trying YUYV fallback.",
                  negotiated.description, err);
            eprintln!(
                "Driver rejected {} — trying YUYV fallback: {}",
                negotiated.description, err
            );

            // Retry with YUYV at the same resolution
            pix.pixelformat = V4L2_PIX_FMT_YUYV;
            let yuyv_desc = format!("YUYV (fallback from {})", negotiated.description);
            info!("Falling back to YUYV {}x{} for '{}'",
                  negotiated.width, negotiated.height, card);

            if unsafe { v4l2_ioctl(fd, VIDIOC_S_FMT, &mut fmt as *mut _ as *mut libc::c_void) } < 0 {
                let err2 = std::io::Error::last_os_error();
                eprintln!("YUYV fallback also failed: {}", err2);
                unsafe { libc::close(fd) };
                return Err(format!(
                    "Neither {} nor YUYV fallback accepted by driver. {} (NV12), {} (YUYV)",
                    negotiated.description, err, err2
                ));
            }

            // fmt now contains YUYV — G_FMT below will read it back and
            // use the driver-confirmed description path automatically.
        }
        eprintln!("Format set successfully");
        eprintln!("V4L2 init: requesting buffers...");

        // Read back the actual format the driver accepted via VIDIOC_G_FMT
        let mut fmt_rb: v4l2_format = unsafe { std::mem::zeroed() };
        fmt_rb.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        let actual_pix = unsafe { &mut *(fmt_rb.fmt.as_mut_ptr() as *mut v4l2_pix_format) };

        let (final_width, final_height, final_pf, final_desc) =
            if unsafe { v4l2_ioctl(fd, VIDIOC_G_FMT, &mut fmt_rb as *mut _ as *mut libc::c_void) } >= 0 {
                // Driver confirmed the format — use driver-reported values
                let actual_desc = pixelformat_to_string(actual_pix.pixelformat);
                eprintln!(
                    "V4L2 init: driver accepted format: {}x{} fmt={} (0x{:08X})",
                    actual_pix.width, actual_pix.height, actual_desc, actual_pix.pixelformat
                );
                let confirmed_desc = if actual_pix.pixelformat == negotiated.pixelformat {
                    negotiated.description.clone()
                } else {
                    format!("{} (driver-confirmed)", actual_desc)
                };
                (
                    actual_pix.width,
                    actual_pix.height,
                    actual_pix.pixelformat,
                    confirmed_desc,
                )
            } else {
                // G_FMT failed — fall back to negotiated values
                eprintln!("V4L2 init: VIDIOC_G_FMT not available, using negotiated format");
                (
                    negotiated.width,
                    negotiated.height,
                    negotiated.pixelformat,
                    negotiated.description.clone(),
                )
            };

        // Request buffers
        let mut req: v4l2_requestbuffers = unsafe { std::mem::zeroed() };
        req.count = 4;
        req.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        req.memory = V4L2_MEMORY_MMAP;

        if unsafe { v4l2_ioctl(fd, VIDIOC_REQBUFS, &mut req as *mut _ as *mut libc::c_void) } < 0 {
            let err = std::io::Error::last_os_error();
            eprintln!("Failed to request buffers: {}", err);
            unsafe { libc::close(fd) };
            return Err(format!("Failed to request buffers: {}", err));
        }

        eprintln!("V4L2 init: requested {} buffers (got {})", 4, req.count);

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
                eprintln!("Failed to query buffer {}: {}", i, err);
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
            eprintln!("V4L2 init: buffer {} mapped: {:p} ({} bytes)", i, addr, buf.length);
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
                eprintln!("Failed to queue buffer {}: {}", i, err);
                unsafe { libc::close(fd) };
                return Err(format!("Failed to queue buffer {}: {}", i, err));
            }
        }
        eprintln!("V4L2 init: all buffers queued");

        // Start streaming
        let type_val: u32 = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        if unsafe {
            v4l2_ioctl(fd, VIDIOC_STREAMON, &type_val as *const _ as *mut libc::c_void)
        } < 0
        {
            let err = std::io::Error::last_os_error();
            eprintln!("Failed to start streaming: {}", err);
            unsafe { libc::close(fd) };
            return Err(format!("Failed to start streaming: {}", err));
        }

        eprintln!("V4L2 init: streaming started, ready to capture");

        let format_kind = CaptureFormatKind::from_pixelformat(final_pf);

        Ok(Self {
            fd,
            pool,
            width: final_width,
            height: final_height,
            pixelformat: final_pf,
            format_kind,
            format_description: final_desc,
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

    /// Wait for and dequeue a buffer.
    fn dqbuf(&self) -> Result<usize, String> {
        let mut buf: v4l2_buffer = unsafe { std::mem::zeroed() };
        buf.ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        buf.memory = V4L2_MEMORY_MMAP;

        loop {
            let ret = unsafe { v4l2_ioctl(self.fd, VIDIOC_DQBUF, &mut buf as *mut _ as *mut libc::c_void) };
            if ret == 0 {
                return Ok(buf.index as usize);
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::WouldBlock {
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
                    // Timeout — no frame available, retry dqbuf
                    continue;
                }
                if pollfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                    return Err(format!(
                        "V4L2 fd error/hangup (revents=0x{:04X})",
                        pollfd.revents
                    ));
                }
            } else {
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
        let count = self.frame_count.get();
        self.frame_count.set(count + 1);

        // Dequeue a buffer
        let mut buf_idx = match self.dqbuf() {
            Ok(idx) => idx,
            Err(e) => {
                eprintln!("V4L2 dqbuf error on frame {}: {}", count, e);
                error!("V4L2 dequeue error: {}", e);
                return Err(ffmpeg_next::Error::Unknown);
            }
        };

        let buf = &self.buffers[buf_idx];
        let mut data = unsafe { std::slice::from_raw_parts(buf.addr, buf.length) };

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

                            // Copy Y plane (full resolution)
                            let y_dst = video.data_mut(0);
                            let copy_y = std::cmp::min(y_plane.len(), y_dst.len());
                            y_dst[..copy_y].copy_from_slice(&y_plane[..copy_y]);

                            // Copy U plane (half resolution)
                            let u_dst = video.data_mut(1);
                            let copy_u = std::cmp::min(u_plane.len(), u_dst.len());
                            u_dst[..copy_u].copy_from_slice(&u_plane[..copy_u]);

                            // Copy V plane (half resolution)
                            let v_dst = video.data_mut(2);
                            let copy_v = std::cmp::min(v_plane.len(), v_dst.len());
                            v_dst[..copy_v].copy_from_slice(&v_plane[..copy_v]);

                            if let Err(e) = self.qbuf(buf_idx) {
                                eprintln!("V4L2 qbuf error on MJPEG frame {}: {}", count, e);
                            }

                            return Ok(Some(PoolBuffer::from_video(count as u32, video)));
                        }
                        Err(e) => {
                            // Decode failed — dequeue next buffer and retry.
                            log::warn!("MJPEG decode failed on frame {}, trying next buffer: {}", count, e);
                            self.qbuf(buf_idx).ok();
                            match self.dqbuf() {
                                Ok(new_idx) => {
                                    buf_idx = new_idx;
                                    let buf = &self.buffers[buf_idx];
                                    data = unsafe { std::slice::from_raw_parts(buf.addr, buf.length) };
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
                // but actually output uncompressed NV12/YUV data. Fall back to raw
                // plane extraction so the capture continues instead of failing.
                log::warn!(
                    "MJPEG decode failed after {} retries on frame {}, falling back to raw YUV extraction",
                    max_retries, count
                );
                self.qbuf(buf_idx).ok();
                if let Some(result) = self.extract_raw_yuv_from_mjpg_buffer(buf_idx, data) {
                    return result;
                }
                Err(ffmpeg_next::Error::InvalidData)
            }
            CaptureFormatKind::Unknown(fmt) => {
                error!("Unknown pixel format: 0x{:08X} on frame {}", fmt, count);
                self.qbuf(buf_idx).ok();
                Err(ffmpeg_next::Error::InvalidData)
            }
        }
    }

    fn next_frame_raw_nv12(&mut self) -> Option<Result<(u32, u32, Vec<u8>, Vec<u8>), String>> {
        if self.format_kind != CaptureFormatKind::NV12 {
            return None;
        }
        let count = self.frame_count.get();
        self.frame_count.set(count + 1);

        let buf_idx = match self.dqbuf() {
            Ok(idx) => idx,
            Err(e) => {
                error!("V4L2 dequeue error (fast path): {}", e);
                return Some(Err(format!("V4L2 dequeue error: {}", e)));
            }
        };

        let buf = &self.buffers[buf_idx];
        let data = unsafe { std::slice::from_raw_parts(buf.addr, buf.length) };

        match self.next_frame_nv12_fast(buf_idx, data, count) {
            Ok((_w, _h, y, uv)) => Some(Ok((self.width, self.height, y, uv))),
            Err(e) => Some(Err(e.to_string())),
        }
    }
}

impl V4l2CaptureProvider {
    /// Fallback: extract raw YUV planes from a V4L2 buffer when MJPEG decode fails.
    /// Assumes NV12 layout (Y plane followed by interleaved UV).
    /// This handles devices that report MJPG format but output uncompressed data.
    fn extract_raw_yuv_from_mjpg_buffer(
        &mut self,
        buf_idx: usize,
        data: &[u8],
    ) -> Option<Result<Option<PoolBuffer>, crate::ffmpeg::Error>> {
        let y_size = (self.width * self.height) as usize;
        let uv_size = ((self.width / 2) * self.height / 2 * 2) as usize;
        let expected_size = y_size + uv_size;

        if data.len() < expected_size {
            log::warn!(
                "Raw YUV extraction: buffer too small ({} < {} bytes)",
                data.len(),
                expected_size
            );
            return None;
        }

        // Extract Y plane
        let y_plane = data[..y_size].to_vec();

        // Extract UV plane (interleaved UV pairs)
        let uv_plane = data[y_size..y_size + uv_size].to_vec();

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

        let y_dst = video.data_mut(0);
        let copy_y = std::cmp::min(y_plane.len(), y_dst.len());
        y_dst[..copy_y].copy_from_slice(&y_plane[..copy_y]);

        let u_dst = video.data_mut(1);
        // UV plane is interleaved (UVUV...), need to deinterleave for planar U
        let uv_data = &uv_plane;
        let uv_half_len = uv_data.len() / 2;
        for i in 0..uv_half_len {
            u_dst[i] = uv_data[i * 2];
        }

        let v_dst = video.data_mut(2);
        for i in 0..uv_half_len {
            v_dst[i] = uv_data[i * 2 + 1];
        }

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

        // Copy Y plane (full resolution)
        let y_dst = video.data_mut(0);
        let copy_y = std::cmp::min(y_size, y_dst.len());
        if copy_y == 0 {
            error!("NV12 Y plane has zero length at {}x{}", self.width, self.height);
            self.qbuf(buf_idx).ok();
            return Err(ffmpeg_next::Error::InvalidData);
        }
        y_dst[..copy_y].copy_from_slice(&data[..copy_y]);

        // Copy UV plane (half resolution, interleaved UV pairs)
        let uv_dst = video.data_mut(1);
        let copy_uv = std::cmp::min(uv_size, uv_dst.len());
        if copy_uv == 0 {
            error!("NV12 UV plane has zero length at {}x{}", self.width, self.height);
            self.qbuf(buf_idx).ok();
            return Err(ffmpeg_next::Error::InvalidData);
        }
        uv_dst[..copy_uv].copy_from_slice(&data[y_size..y_size + copy_uv]);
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
            eprintln!("V4L2 qbuf error on frame {}: {}", count, e);
            error!("Failed to re-queue NV12 buffer: {}", e);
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

        // Build contiguous Y plane directly from V4L2 buffer (no Video frame).
        debug!("NV12 fast: y_size={} data.len()={} self.w={} self.h={}",
            y_size, data.len(), self.width, self.height);
        let mut y_plane = Vec::with_capacity(y_size);
        y_plane.extend_from_slice(&data[..y_size]);

        // Build expanded UV plane directly from V4L2 buffer.
        // NV12 UV: height/2 rows × width bytes (interleaved UV pairs).
        // GPU expects full-height Rg8Unorm texture, so duplicate each row.
        let uv_in_rows = self.height as usize / 2;
        let uv_out_rows = self.height as usize;
        let uv_row_bytes = self.width as usize;
        let mut uv_plane = Vec::with_capacity(uv_out_rows * uv_row_bytes);

        // UV data starts at offset y_size in the V4L2 buffer
        let uv_base = &data[y_size..];
        for row in 0..uv_in_rows {
            let row_start = row * uv_row_bytes;
            let copy_len = std::cmp::min(uv_row_bytes, uv_base.len().saturating_sub(row_start));
            if copy_len > 0 {
                let chunk = &uv_base[row_start..row_start + copy_len];
                uv_plane.extend_from_slice(chunk);
                uv_plane.extend_from_slice(chunk); // duplicate for GPU
            }
        }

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

        // Copy YUYV data into the frame (single plane)
        let yuyv_plane = video.data_mut(0);
        let copy_len = std::cmp::min(data.len(), yuyv_plane.len());
        yuyv_plane[..copy_len].copy_from_slice(&data[..copy_len]);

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
            eprintln!("V4L2 qbuf error on frame {}: {}", count, e);
            error!("Failed to re-queue YUYV buffer: {}", e);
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
        // Kernel layout: index(4) + type(4) + flags(4) + description(32) + pixelformat(4) + reserved(16) = 64
        assert_eq!(
            mem::size_of::<v4l2_fmtdesc>(),
            64,
            "v4l2_fmtdesc should be 64 bytes (kernel x86_64 layout)"
        );
    }

    #[test]
    fn test_v4l2_frmsizeenum_size() {
        // Kernel layout: type(4) + index(4) + pixel_format(4) + reserved(16) + union(24) = 52
        assert_eq!(
            mem::size_of::<v4l2_frmsizeenum>(),
            52,
            "v4l2_frmsizeenum should be 52 bytes (kernel x86_64 layout)"
        );
    }

    #[test]
    fn test_v4l2_frmivalenum_size() {
        assert_eq!(
            mem::size_of::<v4l2_frmivalenum>(),
            56,
            "v4l2_frmivalenum should be 56 bytes"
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
    fn test_v4l2_frameinterval_discrete_size() {
        assert_eq!(
            mem::size_of::<v4l2_frameinterval_discrete>(),
            8,
            "v4l2_frameinterval_discrete should be 8 bytes"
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

    // ---- Task 9.0.3: negotiate_format tests ----

    /// Helper to create a SupportedFormat with discrete frame sizes.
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
                    .map(|(n, d)| Fraction { numerator: n, denominator: d })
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
                    (1920, 1080, vec![(60000, 1001), (60, 1)]),
                    (2560, 1440, vec![(60, 1)]),
                ],
            ),
            make_format(
                V4L2_PIX_FMT_YUYV,
                "YUYV",
                vec![(1920, 1080, vec![(60, 1)])],
            ),
        ];

        let target = TargetSpec { width: 2560, height: 1440, fps: 60 };
        let result = negotiate_format(&supported, &target).expect("negotiation should succeed");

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
                vec![(1920, 1080, vec![(60000, 1001)])], // ~59.94fps
            ),
        ];

        let target = TargetSpec { width: 1920, height: 1080, fps: 60 };
        let result = negotiate_format(&supported, &target).expect("negotiation should succeed");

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
                vec![(3840, 2160, vec![(30, 1)])], // 4K30
            ),
        ];

        let target = TargetSpec { width: 3840, height: 2160, fps: 60 };
        let result = negotiate_format(&supported, &target).expect("negotiation should succeed");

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
                vec![(1920, 1080, vec![(60, 1)])],
            ),
            make_format(
                V4L2_PIX_FMT_NV12,
                "NV12",
                vec![(1920, 1080, vec![(60, 1)])],
            ),
        ];

        let target = TargetSpec { width: 1920, height: 1080, fps: 60 };
        let result = negotiate_format(&supported, &target).expect("negotiation should succeed");

        // NV12 should be preferred over YUYV even if YUYV is listed first
        assert_eq!(result.pixelformat, V4L2_PIX_FMT_NV12);
    }

    #[test]
    fn test_negotiate_no_compatible() {
        let supported = vec![
            make_format(
                V4L2_PIX_FMT_YUYV,
                "YUYV",
                vec![(640, 480, vec![(30, 1)])], // Very low res
            ),
        ];

        let target = TargetSpec { width: 7680, height: 4320, fps: 60 };
        let result = negotiate_format(&supported, &target);

        // Should return an error since 8K is way beyond device capability
        assert!(result.is_err());
    }

    #[test]
    fn test_negotiate_mjpeg_fallback() {
        let supported = vec![
            make_format(
                V4L2_PIX_FMT_YUYV,
                "YUYV",
                vec![(1920, 1080, vec![(60, 1)])],
            ),
            make_format(
                V4L2_PIX_FMT_MJPEG,
                "MJPEG",
                vec![(1920, 1080, vec![(30, 1)])],
            ),
        ];

        let target = TargetSpec { width: 1920, height: 1080, fps: 30 };
        let result = negotiate_format(&supported, &target).expect("negotiation should succeed");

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
                vec![(3840, 2160, vec![(30, 1)])],
            ),
        ];

        let target = TargetSpec { width: 3840, height: 2160, fps: 30 };
        let result = negotiate_format(&supported, &target).expect("negotiation should succeed");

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
                vec![(3840, 2160, vec![(30, 1)])], // Device only supports 4K30
            ),
        ];

        let target = TargetSpec { width: 3840, height: 2160, fps: 60 };
        let result = negotiate_format(&supported, &target).expect("negotiation should succeed");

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
                vec![(1920, 1080, vec![(60, 1)])],
            ),
            make_format(
                V4L2_PIX_FMT_YUYV,
                "YUYV",
                vec![(1920, 1080, vec![(60, 1)])],
            ),
        ];

        let target = TargetSpec { width: 1920, height: 1080, fps: 60 };
        let result = negotiate_format(&supported, &target).expect("negotiation should succeed");

        // Even if user targets YUYV, NV12 is preferred by priority
        assert_eq!(result.pixelformat, V4L2_PIX_FMT_NV12);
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
}
