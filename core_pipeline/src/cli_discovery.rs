/// CLI device discovery module.
///
/// Provides `--list-devices` functionality: enumerates all V4L2 capture devices,
/// queries their capabilities (formats, resolutions, framerates), and presents
/// them in a human-readable format without requiring any config file.

use std::path::Path;
use std::process::Command;

// ================================================================
// Public data types for CLI output
// ================================================================

/// A single discovered V4L2 device with its capabilities.
#[derive(Debug, Clone)]
pub struct DiscoveredDevice {
    /// Primary display path — uses /dev/v4l/by-id/ symlinks when available,
    /// falling back to /dev/videoX. Stable across reboots/cable swaps.
    pub path: String,
    /// The actual kernel video node (e.g. /dev/video0) for reference.
    /// Empty when using raw /dev/videoX discovery (no by-id).
    pub real_node: String,
    /// Human-readable name from VIDIOC_QUERYCAP.
    pub name: String,
    /// Bus info (e.g. "usb-1-2" or "platform-...").
    pub bus_info: String,
    /// Whether the device could be opened and queried successfully.
    pub available: bool,
    /// Error message if device couldn't be fully queried.
    pub error: Option<String>,
    /// Supported formats with frame sizes and framerates.
    pub formats: Vec<DeviceFormat>,
}

/// A format supported by a V4L2 device (parsed from v4l2-ctl output).
#[derive(Debug, Clone)]
pub struct DeviceFormat {
    /// FourCC pixel format code (e.g. "YUYV", "NV12").
    pub fourcc: String,
    /// Human-readable name (e.g. "YUYV 4:2:2").
    pub description: String,
    /// List of supported resolutions with framerates.
    pub resolutions: Vec<Resolution>,
}

/// A resolution supported by a format.
#[derive(Debug, Clone)]
pub struct Resolution {
    pub width: u32,
    pub height: u32,
    /// Possible framerates as fractions.
    pub framerates: Vec<FpsFraction>,
}

/// A framerate expressed as a fraction (numerator / denominator).
#[derive(Debug, Clone)]
pub struct FpsFraction {
    pub numerator: u32,
    pub denominator: u32,
}

impl FpsFraction {
    pub fn to_string(&self) -> String {
        if self.denominator == 0 {
            return "N/A".to_string();
        }
        let gcd = Self::gcd(self.numerator, self.denominator);
        let num = self.numerator / gcd;
        let den = self.denominator / gcd;
        if den == 1 {
            format!("{} fps", num)
        } else {
            // For millisecond-scaled fractions (e.g., 2997/100), display as decimal.
            let val = self.numerator as f64 / self.denominator as f64;
            let rounded_int = val.round() as u32;
            if rounded_int > 0 && (val - rounded_int as f64).abs() < 0.5 {
                format!("~{:.2} fps", val)
            } else {
                format!("{}/{} fps", num, den)
            }
        }
    }

    fn gcd(a: u32, b: u32) -> u32 {
        let mut a = a;
        let mut b = b;
        while b != 0 {
            let t = b;
            b = a % b;
            a = t;
        }
        a
    }
}

// ================================================================
// Parsing v4l2-ctl --list-formats-ext output
// ================================================================

/// Parse the output of `v4l2-ctl --list-formats-ext -d <device>` into DeviceFormat structs.
fn parse_formats_ext(output: &str) -> Vec<DeviceFormat> {
    let mut formats: Vec<(String, String, Vec<(u32, u32, Vec<FpsFraction>)>)> = Vec::new();
    let mut current_fourcc: Option<String> = None;
    let mut current_desc: Option<String> = None;

    for line in output.lines() {
        let trimmed = line.trim();

        // Format entry: [0]: 'YUYV' (YUYV 4:2:2)
        if trimmed.starts_with('[') && trimmed.contains(']') && trimmed.contains(':') {
            if let Some(q1) = trimmed.find('\'') {
                if let Some(q2) = trimmed[q1 + 1..].find('\'') {
                    let fourcc = trimmed[q1 + 1..q1 + 1 + q2].to_string();
                    let rest = &trimmed[q1 + q2 + 2..];
                    let desc = rest.trim().trim_start_matches('(').trim_end_matches(')').to_string();
                    current_fourcc = Some(fourcc);
                    current_desc = Some(desc);
                    continue;
                }
            }
        }

        // Size entry: Size: Discrete 3840x2160
        if let Some(rest) = trimmed.strip_prefix("Size: Discrete ") {
            if let Some(x_pos) = rest.find('x') {
                if let (Ok(w), Ok(h)) = (
                    rest[..x_pos].trim().parse::<u32>(),
                    rest[x_pos + 1..].trim().parse::<u32>()
                ) {
                    if let (Some(fourcc), Some(desc)) = (&current_fourcc, &current_desc) {
                        formats.push((fourcc.clone(), desc.clone(), vec![(w, h, Vec::new())]));
                    }
                }
            }
        }

        // Interval entry: Interval: Discrete 0.056s (18.000 fps)
        if let Some(rest) = trimmed.strip_prefix("Interval: Discrete ") {
            if let Some(paren_start) = rest.find('(') {
                let fps_str = &rest[paren_start + 1..rest.len() - 1];
                if let Some(val) = fps_str.split_whitespace().next().and_then(|s| s.parse::<f64>().ok()) {
                    if val > 0.0 {
                        // Use millisecond scaling to preserve NTSC framerates (29.97 → 2997/100)
                        // Without this, v4l2-ctl reports "30.000 fps" for ~29.97 which loses precision
                        let num = (val * 1000.0).round() as u32;
                        let den = 1000u32;
                        // Add to the last entry's resolutions
                        if let Some(last) = formats.last_mut() {
                            let res_tuple = &mut last.2;
                            for rt in res_tuple.iter_mut() {
                                if !rt.2.iter().any(|f| f.numerator == num && f.denominator == den) {
                                    rt.2.push(FpsFraction { numerator: num, denominator: den });
                                }
                            }
                        }
                    }
                }
            }
        }

        // New top-level line (not indented) — flush current format
        if !trimmed.is_empty() && !line.starts_with(' ') && !line.starts_with('\t') {
            // Already handled by the Size: lines above, just keep going
        }
    }

    // Build final structures
    let mut result: Vec<DeviceFormat> = Vec::new();
    for (fourcc, desc, res_list) in formats {
        let resolutions: Vec<Resolution> = res_list
            .into_iter()
            .filter(|(_, _, fps)| !fps.is_empty())
            .map(|(w, h, fps)| Resolution { width: w, height: h, framerates: fps })
            .collect();

        if let Some(fmt) = result.iter_mut().find(|f| f.fourcc == fourcc && f.description == desc) {
            fmt.resolutions.extend(resolutions);
        } else if !resolutions.is_empty() {
            result.push(DeviceFormat { fourcc, description: desc, resolutions });
        }
    }

    // Sort resolutions by width/height descending
    for fmt in &mut result {
        fmt.resolutions.sort_by(|a, b| {
            b.width.cmp(&a.width).then(b.height.cmp(&a.height))
        });
    }

    result
}

// ================================================================
// Device enumeration using /dev/v4l/by-id/ + v4l2-ctl --list-devices
// ================================================================

/// Resolve a /dev/v4l/by-id/ symlink to its real target path.
fn resolve_by_id_symlink(symlink_path: &Path) -> Option<String> {
    if !symlink_path.exists() {
        return None;
    }
    // canonicalize resolves symlinks (../../video4 → /dev/video4)
    symlink_path.canonicalize()
        .ok()
        .map(|p| p.to_string_lossy().to_string())
}

/// Scan /dev/v4l/by-id/ for video device symlinks.
/// Returns (by_id_path, real_video_node, card_name) tuples.
fn discover_by_id_devices() -> Vec<(String, String, String)> {
    let mut devices = Vec::new();
    let by_id_dir = Path::new("/dev/v4l/by-id");

    if !by_id_dir.exists() || !by_id_dir.is_dir() {
        return devices;
    }

    let entries = match std::fs::read_dir(by_id_dir) {
        Ok(entries) => entries,
        Err(_) => return devices,
    };

    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let file_name_str = file_name.to_string_lossy();

        // Only process video capture symlinks (e.g., usb-XXX-video-index0)
        if !file_name_str.contains("-video-") {
            continue;
        }

        let symlink_path = entry.path();
        let real_node = match resolve_by_id_symlink(&symlink_path) {
            Some(path) => path,
            None => continue,
        };

        // Only accept video capture devices
        if !real_node.starts_with("/dev/video") && !real_node.starts_with("/dev/v4l-subdev") {
            continue;
        }

        // Extract card name from symlink filename
        // e.g. "usb-HD_Pro_C920_2011XXXXXXXX-video-index0" → "HD Pro C920"
        let sans_prefix = file_name_str.strip_prefix("usb-").unwrap_or(&file_name_str);
        let raw_name = if let Some(pos) = sans_prefix.rfind("-video-") {
            &sans_prefix[..pos]
        } else {
            sans_prefix
        };

        // Remove trailing serial/UUID (last underscore-separated segment)
        let card_name = if let Some(underscore_pos) = raw_name.rfind('_') {
            &raw_name[..underscore_pos]
        } else {
            raw_name
        };

        // Replace underscores with spaces for readability
        let card_name = card_name.replace('_', " ").trim().to_string();

        devices.push((
            symlink_path.to_string_lossy().to_string(),
            real_node,
            card_name.trim().to_string(),
        ));
    }

    devices
}

/// Discover all V4L2 devices via v4l2-ctl, then query formats for each.
fn discover_via_v4l2_ctl() -> Vec<DiscoveredDevice> {
    let mut devices = Vec::new();

    // First try /dev/v4l/by-id/ for stable, human-readable device names
    let by_id_entries = discover_by_id_devices();

    for (by_id_path, real_node, card_name) in &by_id_entries {
        let fmt_output_result = Command::new("/usr/bin/v4l2-ctl")
            .args(["--list-formats-ext", "-d", real_node])
            .output();
        let fmt_output: Option<String> = match &fmt_output_result {
            Ok(out) if out.status.success() => Some(String::from_utf8_lossy(&out.stdout).to_string()),
            Ok(_) => None,
            Err(e) => {
                let dev = DiscoveredDevice {
                    path: by_id_path.clone(),
                    real_node: real_node.clone(),
                    name: card_name.clone(),
                    bus_info: String::new(),
                    available: false,
                    error: Some(format!("Cannot query formats (v4l2-ctl: {})", e)),
                    formats: vec![],
                };
                devices.push(dev);
                continue;
            }
        };

        // Exit status non-zero — no capture formats on this node
        if fmt_output.is_none() {
            let dev = DiscoveredDevice {
                path: by_id_path.clone(),
                real_node: real_node.clone(),
                name: card_name.clone(),
                bus_info: String::new(),
                available: false,
                error: Some("No capture formats found".to_string()),
                formats: vec![],
            };
            devices.push(dev);
            continue;
        }
        let fmt_output = fmt_output.unwrap();

        let formats = parse_formats_ext(&fmt_output);
        if formats.is_empty() {
            // v4l2-ctl exited successfully but device has no capture formats
            let dev = DiscoveredDevice {
                path: by_id_path.clone(),
                real_node: real_node.clone(),
                name: card_name.clone(),
                bus_info: String::new(),
                available: false,
                error: Some("No capture formats found".to_string()),
                formats: vec![],
            };
            devices.push(dev);
            continue;
        }

        let formats = parse_formats_ext(&fmt_output);

        devices.push(DiscoveredDevice {
            path: by_id_path.clone(),  // Display the stable by-id path
            real_node: real_node.clone(),  // Actual kernel device for reference
            name: card_name.clone(),
            bus_info: String::new(),   // Bus info embedded in card name already
            available: true,
            error: None,
            formats,
        });
    }

    // If no by-id devices found, fall back to v4l2-ctl --list-devices output
    if devices.is_empty() {
        let output = match Command::new("/usr/bin/v4l2-ctl")
            .args(["--list-devices"])
            .output()
        {
            Ok(out) if !out.stderr.is_empty() => String::from_utf8_lossy(&out.stderr).to_string(),
            Ok(out) => String::from_utf8_lossy(&out.stdout).to_string(),
            Err(_) => return devices,
        };

        let mut current_name = String::new();
        let mut current_bus_info = String::new();

        for line in output.lines() {
            if !line.starts_with('\t') && !line.starts_with(' ') && line.contains(':') {
                let raw = line.trim_end_matches(':');
                if let Some(paren) = raw.find('(') {
                    current_name = raw[..paren].trim().to_string();
                    current_bus_info = raw[paren + 1..raw.len() - 1].trim().to_string();
                } else {
                    current_name = raw.to_string();
                    current_bus_info.clear();
                }
            } else if let Some(path) = line.trim().strip_prefix("/dev/") {
                let dev_path = format!("/dev/{}", path);

                if !dev_path.starts_with("/dev/video") && !dev_path.starts_with("/dev/v4l-subdev") {
                    continue;
                }

                let fmt_output_result = Command::new("/usr/bin/v4l2-ctl")
                    .args(["--list-formats-ext", "-d", &dev_path])
                    .output();
                let fmt_output: Option<String> = match &fmt_output_result {
                    Ok(out) if out.status.success() => Some(String::from_utf8_lossy(&out.stdout).to_string()),
                    Ok(_) => None,
                    Err(_) => {
                        let dev = DiscoveredDevice {
                            path: dev_path.clone(),
                            real_node: dev_path.clone(),
                            name: current_name.clone(),
                            bus_info: current_bus_info.clone(),
                            available: false,
                            error: Some("Cannot query formats".to_string()),
                            formats: vec![],
                        };
                        devices.push(dev);
                        continue;
                    }
                };

                if fmt_output.is_none() {
                    // Exit status non-zero — no capture support on this node
                    let dev = DiscoveredDevice {
                        path: dev_path.clone(),
                        real_node: dev_path.clone(),
                        name: current_name.clone(),
                        bus_info: current_bus_info.clone(),
                        available: false,
                        error: Some("No capture formats found".to_string()),
                        formats: vec![],
                    };
                    devices.push(dev);
                    continue;
                }
                let fmt_output = fmt_output.unwrap();

                let formats = parse_formats_ext(&fmt_output);
                if formats.is_empty() {
                    // v4l2-ctl exited successfully but device has no capture formats
                    let dev = DiscoveredDevice {
                        path: dev_path.clone(),
                        real_node: dev_path.clone(),
                        name: current_name.clone(),
                        bus_info: current_bus_info.clone(),
                        available: false,
                        error: Some("No capture formats found".to_string()),
                        formats: vec![],
                    };
                    devices.push(dev);
                    continue;
                }

                devices.push(DiscoveredDevice {
                    path: dev_path.clone(),
                    real_node: dev_path,
                    name: current_name.clone(),
                    bus_info: current_bus_info.clone(),
                    available: true,
                    error: None,
                    formats,
                });
            }
        }
    }

    devices
}

/// Fallback: scan /dev/video* when v4l2-ctl unavailable.
#[allow(dead_code)]
fn discover_v4l2_device_paths() -> Vec<String> {
    let mut paths = Vec::new();
    for i in 0..=15 {
        let path = format!("/dev/video{}", i);
        if Path::new(&path).exists() {
            paths.push(path);
        }
    }
    paths
}

// ================================================================
// Public API
// ================================================================

/// Enumerate all V4L2 capture devices on the system.
pub fn enumerate_v4l2_devices() -> Vec<DiscoveredDevice> {
    discover_via_v4l2_ctl()
}

/// Format a list of discovered devices for terminal output.
pub fn format_devices_for_output(devices: &[DiscoveredDevice]) -> String {
    let available_count = devices.iter().filter(|d| d.available).count();
    let unavailable_count = devices.iter().filter(|d| !d.available).count();

    if available_count == 0 && unavailable_count == 0 {
        if !cfg!(target_os = "linux") {
            return "Capture cards do not work on this system yet.".to_string();
        }
        return "No V4L2 devices detected.\nCheck /dev/video* permissions and ensure capture cards are connected."
            .to_string();
    }

    let mut output = format!("\nFound {} V4L2 device{}:", devices.len(), if devices.len() == 1 { "" } else { "s" });
    if unavailable_count > 0 {
        output.push_str(&format!(" ({} available, {} unavailable)", available_count, unavailable_count));
    }
    output.push('\n');

    for (idx, device) in devices.iter().enumerate() {
        let index_line = match &device.error {
            Some(msg) if msg.contains("Permission denied") => {
                format!("[{}] {} — Permission denied", idx, device.path)
            }
            Some(_) => {
                format!("[{}] {} — Unavailable\n    {}", idx, device.path, device.error.as_ref().unwrap())
            }
            None => {
                if !device.real_node.is_empty() {
                    // Show by-id path with video node in parentheses
                    format!("[{}] {} — {} ({})", idx, device.path, device.name, device.real_node)
                } else if !device.bus_info.is_empty() {
                    format!("[{}] {} — {} ({})", idx, device.path, device.name, device.bus_info)
                } else {
                    format!("[{}] {}", idx, device.path)
                }
            }
        };

        output.push_str(&index_line);

        if device.available && !device.formats.is_empty() {
            for fmt in &device.formats {
                output.push_str(&format!("\n    {}", fmt.fourcc));
                // Group resolutions by their shared framerate set
                let mut by_fps: std::collections::BTreeMap<String, Vec<(u32, u32)>> = std::collections::BTreeMap::new();
                for res in &fmt.resolutions {
                    let fps_list: Vec<String> = res.framerates.iter().map(|f| f.to_string()).collect();
                    by_fps.entry(fps_list.join(", ")).or_default().push((res.width, res.height));
                }

                for (fps_str, sizes) in &by_fps {
                    let size_list: Vec<String> = sizes.iter()
                        .map(|(w, h)| format!("{}x{}", w, h))
                        .collect();
                    // Keep lines under ~80 chars
                    let line = format!("@ {} — {}", size_list.join(", "), fps_str);
                    if line.len() > 90 {
                        let show: Vec<String> = size_list.iter().take(4).cloned().collect();
                        output.push_str(&format!("\n      @ {} ({}) — {}",
                            show.join(", "), size_list.len(), fps_str));
                    } else {
                        output.push_str(&format!("\n      {}", line));
                    }
                }
            }
        } else if !device.available {
            output.push_str("\n    Status: Unavailable");
        }

        output.push('\n');
    }

    output
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_discover_v4l2_paths() {
        let paths = discover_v4l2_device_paths();
        assert!(paths.is_empty() || paths.iter().all(|p| p.starts_with("/dev/video")));
    }

    #[test]
    fn test_fps_fraction_display() {
        let fps = FpsFraction { numerator: 60, denominator: 1 };
        assert_eq!(fps.to_string(), "60 fps");

        let fps = FpsFraction { numerator: 30, denominator: 1 };
        assert_eq!(fps.to_string(), "30 fps");
    }

    #[test]
    fn test_format_devices_empty() {
        let devices: Vec<DiscoveredDevice> = vec![];
        let output = format_devices_for_output(&devices);
        let expected = if cfg!(target_os = "linux") {
            "No V4L2 devices detected"
        } else {
            "do not work on this system yet"
        };
        assert!(output.contains(expected), "{output}");
    }

    #[test]
    fn test_parse_formats_ext_basic() {
        let sample = r#"
Type: Video Capture

[0]: 'YUYV' (YUYV 4:2:2)
	Size: Discrete 1920x1080
		Interval: Discrete 0.017s (60.000 fps)
		Interval: Discrete 0.033s (30.000 fps)
	Size: Discrete 1280x720
		Interval: Discrete 0.017s (60.000 fps)

[1]: 'MJPG' (Motion-JPEG)
	Size: Discrete 1920x1080
		Interval: Discrete 0.033s (30.000 fps)
"#;
        let formats = parse_formats_ext(sample);
        assert!(!formats.is_empty(), "Should find at least one format");

        // Find YUYV format
        let yuyv = formats.iter().find(|f| f.fourcc == "YUYV").expect("Should find YUYV");
        assert_eq!(yuyv.description, "YUYV 4:2:2");
        assert!(yuyv.resolutions.iter().any(|r| r.width == 1920 && r.height == 1080));
    }
}
