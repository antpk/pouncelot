use crate::device::DeviceMapping;
use std::fs;
use std::path::PathBuf;

/// Represents a discovered device from /dev/v4l/by-id/.
#[derive(Debug, Clone)]
pub struct DiscoveredDevice {
    pub name: String,
    pub by_id_path: String,
    pub video_node: Option<String>,
}

/// Enumerate all V4L2 capture devices from /dev/v4l/by-id/.
///
/// Returns a list of discovered devices with their persistent paths.
/// Returns an empty list if /dev/v4l/by-id/ doesn't exist or can't be read.
pub fn enumerate_devices() -> Result<Vec<DeviceMapping>, Box<dyn std::error::Error>> {
    let by_id_dir = PathBuf::from("/dev/v4l/by-id");

    if !by_id_dir.exists() || !by_id_dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut devices = Vec::new();

    let entries = match fs::read_dir(&by_id_dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(Vec::new()),
    };

    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };

        let file_name = entry.file_name();
        let file_name_str = file_name.to_string_lossy();

        // Filter to only V4L2 video capture devices
        // by-id format: usb-{vendor}_{serial}-{device_type-ifN}
        // We only want entries ending with "-video-ifN"
        if !file_name_str.contains("-video-if") {
            continue;
        }

        // Check that the symlink target looks like a video device
        let symlink_path = entry.path();
        let target = match fs::read_link(&symlink_path) {
            Ok(t) => t,
            Err(_) => continue,
        };

        let target_str = target.to_string_lossy();
        if !target_str.starts_with("/dev/video") {
            continue;
        }

        // Extract the device model and serial from the symlink name
        let name = parse_by_id_name(&file_name_str);

        // Try to resolve to the actual video node path
        let video_node = target.canonicalize().ok().map(|p| p.to_string_lossy().to_string());

        let device = DeviceMapping {
            name,
            by_id_path: symlink_path.to_string_lossy().to_string(),
            video_node,
        };

        devices.push(device);
    }

    Ok(devices)
}

/// Parse a device name from a /dev/v4l/by-id/ symlink name.
///
/// Input format: `usb-{vendor}_{serial}-{device_type-ifN}`
/// Output: `vendor_serial` (truncated to reasonable length)
///
/// Examples:
/// - `usb-HD_Pro_C920_2011XXXXXXXX-video-if00` → `HD_Pro_C920_2011XXXXXX`
/// - `usb-Logitech_webcam_e1e1000012345678-video-if00` → `Logitech_webcam_e1e10000`
pub fn parse_by_id_name(symlink_name: &str) -> String {
    // Remove the "usb-" prefix
    let without_prefix = symlink_name
        .strip_prefix("usb-")
        .unwrap_or(symlink_name);

    // Find the last "-video-if" to split model/serial from device type
    let base = if let Some(pos) = without_prefix.rfind("-video-if") {
        &without_prefix[..pos]
    } else {
        without_prefix
    };

    // Truncate to a reasonable length (max 64 chars)
    let truncated = if base.len() > 64 {
        &base[..64]
    } else {
        base
    };

    truncated.to_string()
}

/// Generate a human-readable name for an unregistered device.
pub fn generate_device_name(by_id_name: &str) -> String {
    let without_prefix = by_id_name
        .strip_prefix("usb-")
        .unwrap_or(by_id_name);

    // Find the last "-video-if" to split model/serial from device type
    let base = if let Some(pos) = without_prefix.rfind("-video-if") {
        &without_prefix[..pos]
    } else {
        without_prefix
    };

    // Truncate serial to first 8 chars if longer
    let truncated = if base.len() > 24 {
        &base[..24]
    } else {
        base
    };

    truncated.to_string()
}
