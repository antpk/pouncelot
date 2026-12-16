use crate::device::DeviceMapping;
use std::fs;
use std::path::Path;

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
    enumerate_devices_in(Path::new("/dev/v4l/by-id"))
}

/// Enumerate all V4L2 capture devices from a `/dev/v4l/by-id/`-style directory.
///
/// Same semantics as [`enumerate_devices`], but scans the given directory —
/// used by tests with a temp-dir symlink layout.
pub fn enumerate_devices_in(
    by_id_dir: &Path,
) -> Result<Vec<DeviceMapping>, Box<dyn std::error::Error>> {
    if !by_id_dir.exists() || !by_id_dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut devices = Vec::new();

    let entries = match fs::read_dir(by_id_dir) {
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

        // Filter to only V4L2 video capture interfaces.
        // by-id format: usb-{vendor}_{serial}-video-{interface}
        // - `-video-index0` is the capture node (index1 is usually metadata
        //   and must be skipped); `-video-ifN` is the legacy naming.
        if !file_name_str.ends_with("-video-index0")
            && !file_name_str.contains("-video-if")
        {
            continue;
        }

        // Check that the symlink target looks like a video device.
        // udev targets are RELATIVE to the by-id directory (e.g. `../../video0`),
        // so resolve them against the symlink's parent directory.
        let symlink_path = entry.path();
        let target = match fs::read_link(&symlink_path) {
            Ok(t) => t,
            Err(_) => continue,
        };

        let resolved_target = match symlink_path.parent() {
            Some(parent) => parent.join(&target),
            None => target.clone(),
        };

        let resolved_name = resolved_target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !resolved_name.starts_with("video") {
            continue;
        }

        // Extract the device model and serial from the symlink name
        let name = parse_by_id_name(&file_name_str);

        // Try to resolve to the actual video node path
        let video_node = resolved_target
            .canonicalize()
            .ok()
            .map(|p| p.to_string_lossy().to_string());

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
/// Input format: `usb-{vendor}_{serial}-video-{interface}` where interface is
/// `index0` (capture node), `index1` (metadata), or the legacy `ifN`.
/// Output: `vendor_serial` (truncated to reasonable length)
///
/// Examples:
/// - `usb-HD_Pro_C920_2011XXXXXXXX-video-index0` → `HD_Pro_C920_2011XXXXXX`
/// - `usb-Logitech_webcam_e1e1000012345678-video-if00` → `Logitech_webcam_e1e10000`
pub fn parse_by_id_name(symlink_name: &str) -> String {
    // Remove the "usb-" prefix
    let without_prefix = symlink_name
        .strip_prefix("usb-")
        .unwrap_or(symlink_name);

    // Find the last "-video-" to split model/serial from the interface suffix
    let base = if let Some(pos) = without_prefix.rfind("-video-") {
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

    // Find the last "-video-" to split model/serial from the interface suffix
    let base = if let Some(pos) = without_prefix.rfind("-video-") {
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
