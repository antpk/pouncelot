//! The capture card types that every system knows: the format, size and
//! spec types and the pure helpers around them, with no Linux calls in
//! them, so the app compiles where there is no V4L2. The Linux-specific
//! capture code stays in [`crate::v4l2_capture`].

pub const V4L2_PIX_FMT_YUYV: u32 = 0x56595559; // 'YUYV'
pub const V4L2_PIX_FMT_NV12: u32 = 0x3231564e; // 'NV12'
pub const V4L2_PIX_FMT_MJPEG: u32 = 0x47504a4d; // 'MJPG'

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

/// Flatten enumerated formats into plain `(format_name, width, height, fps)`
/// tuples — one entry per [`FrameSize`] — for consumers that must not depend
/// on core_pipeline types (the app converts these into editor data).
///
/// `format_name` comes from [`pixelformat_to_name`]; for fourccs it does not
/// know ("UNKNOWN") it falls back to the raw fourcc spelling
/// ([`pixelformat_to_string`]).
///
/// Orientation note: the [`Fraction`] values in [`FrameSize::intervals`] are
/// *already* frames per second — `interval_to_fps` inverts the kernel's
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper to create a SupportedFormat with discrete frame sizes.
    ///
    /// Interval tuples are KERNEL-shaped — seconds per frame, exactly what
    /// `VIDIOC_ENUM_FRAMEINTERVALS` reports (e.g. `(1, 60)` for 60 fps).
    /// They are inverted here (fps = denominator / numerator), the same
    /// conversion the real enumeration uses; degenerate intervals (zero
    /// numerator/denominator) are dropped.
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
                    .filter_map(|(n, d)| {
                        if n == 0 || d == 0 {
                            None
                        } else {
                            Some(Fraction { numerator: d, denominator: n })
                        }
                    })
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
        // Build the struct directly: make_format already drops degenerate
        // kernel intervals, but a stored Fraction can still be zero or have
        // a zero denominator.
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
}