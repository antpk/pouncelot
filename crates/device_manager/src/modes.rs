//! Plain-data capture-card modes for the source editor.
//!
//! [`CardMode`] describes what a capture card supports: one entry per
//! (format, resolution) pair with the frame rates the card reports for it.
//! The helper functions derive the editor's picker lists (formats,
//! resolutions, fps) from a mode list without any device I/O — the app
//! converts V4L2 query results into [`CardMode`]s upstream.

/// One supported (format, size) combination of a capture card and its frame rates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardMode {
    /// Fourcc name like "NV12", "YUYV", "MJPG".
    pub format: String,
    pub width: u32,
    pub height: u32,
    /// Whole frames per second, rounded.
    pub fps: Vec<u32>,
}

/// Formats the editor lists first, in this order, when present.
const PREFERRED_FORMATS: [&str; 3] = ["NV12", "YUYV", "MJPG"];

/// Distinct formats present in `modes`.
///
/// [`PREFERRED_FORMATS`] come first (in that order, only those actually
/// present); any other formats follow alphabetically.
pub fn mode_formats(modes: &[CardMode]) -> Vec<String> {
    let mut formats: Vec<String> = Vec::new();
    for mode in modes {
        if !formats.contains(&mode.format) {
            formats.push(mode.format.clone());
        }
    }
    formats.sort_by(|a, b| {
        let rank_a = PREFERRED_FORMATS.iter().position(|p| *p == a.as_str());
        let rank_b = PREFERRED_FORMATS.iter().position(|p| *p == b.as_str());
        match (rank_a, rank_b) {
            (Some(x), Some(y)) => x.cmp(&y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.cmp(b),
        }
    });
    formats
}

/// Distinct (width, height) pairs offered for `format` (`None` = any format).
///
/// Sorted by pixel count descending, then width descending.
pub fn mode_resolutions(modes: &[CardMode], format: Option<&str>) -> Vec<(u32, u32)> {
    let mut resolutions: Vec<(u32, u32)> = Vec::new();
    for mode in modes {
        if let Some(fmt) = format {
            if mode.format != fmt {
                continue;
            }
        }
        let size = (mode.width, mode.height);
        if !resolutions.contains(&size) {
            resolutions.push(size);
        }
    }
    resolutions.sort_by(|a, b| {
        let pa = a.0 as u64 * a.1 as u64;
        let pb = b.0 as u64 * b.1 as u64;
        pb.cmp(&pa).then_with(|| b.0.cmp(&a.0))
    });
    resolutions
}

/// Distinct frame rates offered for `format` (`None` = any format) and
/// `size` (`None` = any size).
///
/// Zero values are dropped; the result is sorted descending.
pub fn mode_fps(modes: &[CardMode], format: Option<&str>, size: Option<(u32, u32)>) -> Vec<u32> {
    let mut fps: Vec<u32> = Vec::new();
    for mode in modes {
        if let Some(fmt) = format {
            if mode.format != fmt {
                continue;
            }
        }
        if let Some((w, h)) = size {
            if mode.width != w || mode.height != h {
                continue;
            }
        }
        for &f in &mode.fps {
            if f != 0 && !fps.contains(&f) {
                fps.push(f);
            }
        }
    }
    fps.sort_unstable();
    fps.reverse();
    fps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(format: &str, w: u32, h: u32, fps: &[u32]) -> CardMode {
        CardMode {
            format: format.to_string(),
            width: w,
            height: h,
            fps: fps.to_vec(),
        }
    }

    // ---- mode_formats ----

    #[test]
    fn mode_formats_orders_preferred_first_then_alpha() {
        let modes = vec![
            mode("RGBP", 640, 480, &[30]),
            mode("MJPG", 1920, 1080, &[30]),
            mode("YUYV", 1920, 1080, &[30]),
            mode("NV12", 1920, 1080, &[30]),
            mode("BGGR", 1280, 720, &[60]),
        ];
        assert_eq!(
            mode_formats(&modes),
            vec!["NV12", "YUYV", "MJPG", "BGGR", "RGBP"]
        );
    }

    #[test]
    fn mode_formats_dedupes() {
        let modes = vec![
            mode("YUYV", 640, 480, &[30]),
            mode("YUYV", 1920, 1080, &[60]),
            mode("NV12", 1920, 1080, &[30]),
        ];
        assert_eq!(mode_formats(&modes), vec!["NV12", "YUYV"]);
    }

    #[test]
    fn mode_formats_empty() {
        assert!(mode_formats(&[]).is_empty());
    }

    // ---- mode_resolutions ----

    #[test]
    fn mode_resolutions_sorts_by_pixels_then_width() {
        let modes = vec![
            mode("NV12", 640, 480, &[30]),
            mode("NV12", 1920, 1080, &[60]),
            mode("NV12", 1280, 720, &[30]),
            mode("NV12", 3840, 2160, &[30]),
        ];
        assert_eq!(
            mode_resolutions(&modes, None),
            vec![(3840, 2160), (1920, 1080), (1280, 720), (640, 480)]
        );
    }

    #[test]
    fn mode_resolutions_same_pixels_prefers_larger_width() {
        let modes = vec![
            mode("NV12", 1080, 1920, &[30]),
            mode("NV12", 1920, 1080, &[30]),
        ];
        assert_eq!(mode_resolutions(&modes, None), vec![(1920, 1080), (1080, 1920)]);
    }

    #[test]
    fn mode_resolutions_filters_by_format_and_dedupes() {
        let modes = vec![
            mode("NV12", 1920, 1080, &[60]),
            mode("NV12", 1920, 1080, &[30]),
            mode("YUYV", 1280, 720, &[30]),
            mode("YUYV", 640, 480, &[30]),
        ];
        assert_eq!(mode_resolutions(&modes, Some("YUYV")), vec![(1280, 720), (640, 480)]);
        assert_eq!(mode_resolutions(&modes, Some("NV12")), vec![(1920, 1080)]);
        assert_eq!(mode_resolutions(&modes, Some("MJPG")), vec![]);
    }

    #[test]
    fn mode_resolutions_empty() {
        assert!(mode_resolutions(&[], None).is_empty());
        assert!(mode_resolutions(&[], Some("NV12")).is_empty());
    }

    // ---- mode_fps ----

    #[test]
    fn mode_fps_sorts_descending_and_drops_zeros() {
        let modes = vec![mode("NV12", 1920, 1080, &[30, 60, 0, 30, 120])];
        assert_eq!(mode_fps(&modes, None, None), vec![120, 60, 30]);
    }

    #[test]
    fn mode_fps_filters_by_format_and_size() {
        let modes = vec![
            mode("NV12", 1920, 1080, &[60, 30]),
            mode("NV12", 1280, 720, &[120]),
            mode("YUYV", 1920, 1080, &[30]),
        ];
        assert_eq!(mode_fps(&modes, Some("NV12"), None), vec![120, 60, 30]);
        assert_eq!(mode_fps(&modes, None, Some((1920, 1080))), vec![60, 30]);
        assert_eq!(
            mode_fps(&modes, Some("NV12"), Some((1920, 1080))),
            vec![60, 30]
        );
        assert_eq!(mode_fps(&modes, Some("MJPG"), None), vec![]);
        assert_eq!(mode_fps(&modes, None, Some((640, 480))), vec![]);
    }

    #[test]
    fn mode_fps_empty() {
        assert!(mode_fps(&[], None, None).is_empty());
        assert!(mode_fps(&[mode("NV12", 640, 480, &[0])], None, None).is_empty());
    }
}