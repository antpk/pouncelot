//! Data providers for the settings panel's device pickers.
//!
//! This module has no UI: it merges on-disk device discovery with the
//! configured device list so the UI can render one flat list of candidates.

use crate::device::DeviceMapping;
use crate::discovery::{enumerate_devices, parse_by_id_name};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

/// A single entry in the capture-device picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureCandidate {
    /// The `/dev/v4l/by-id/...` symlink path (stable identity).
    pub by_id: String,
    /// Human-readable label for the picker.
    pub display_name: String,
    /// Resolved video node path (e.g. `/dev/video0`), if known.
    pub video_node: Option<String>,
    /// True when the device was found on disk.
    pub connected: bool,
    /// Index in the configured list, if this device is configured.
    pub configured_as: Option<usize>,
}

/// Display name for a by-id path: parse the symlink's file name.
fn display_name_from_by_id(by_id: &str) -> String {
    let file_name = Path::new(by_id)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| by_id.to_string());
    parse_by_id_name(&file_name)
}

/// Build the capture-device candidate list from discovered devices and the
/// configured by-id list.
///
/// Devices found on disk come first (unconfigured ones before configured
/// ones); configured devices that are missing from disk are appended with
/// `connected = false`. If discovery fails, only the configured entries are
/// returned (all disconnected).
pub fn capture_candidates(configured_by_ids: &[String]) -> Vec<CaptureCandidate> {
    let found = match enumerate_devices() {
        Ok(devices) => devices,
        Err(err) => {
            log::warn!("capture device discovery failed: {}", err);
            Vec::new()
        }
    };
    merge_candidates(found, configured_by_ids)
}

/// Pure merge of discovered devices with the configured by-id list.
///
/// - Found devices get `connected = true`; their `configured_as` is the index
///   of the matching entry in `configured_by_ids`, if any.
/// - Configured entries not found on disk appear with `connected = false` and
///   a display name derived from the path.
/// - No duplicates: a configured entry found on disk appears exactly once.
/// - Sort order: unconfigured connected devices first, then configured
///   devices by their index in `configured_by_ids`.
pub fn merge_candidates(
    found: Vec<DeviceMapping>,
    configured_by_ids: &[String],
) -> Vec<CaptureCandidate> {
    let mut candidates: Vec<CaptureCandidate> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();

    for device in &found {
        let by_id = device.by_id_path.as_str();
        if !seen.insert(by_id) {
            continue;
        }
        let configured_as = configured_by_ids.iter().position(|id| id == by_id);
        candidates.push(CaptureCandidate {
            by_id: by_id.to_string(),
            display_name: display_name_from_by_id(by_id),
            video_node: device.video_node.clone(),
            connected: true,
            configured_as,
        });
    }

    for (index, configured_id) in configured_by_ids.iter().enumerate() {
        if seen.contains(configured_id.as_str()) {
            continue;
        }
        candidates.push(CaptureCandidate {
            by_id: configured_id.clone(),
            display_name: display_name_from_by_id(configured_id),
            video_node: None,
            connected: false,
            configured_as: Some(index),
        });
    }

    // Unconfigured devices first, then configured devices by configured index.
    // Stable sort keeps discovery order among the unconfigured group.
    candidates.sort_by_key(|candidate| match candidate.configured_as {
        Some(index) => (1usize, index),
        None => (0usize, 0usize),
    });

    candidates
}

/// List `/dev/serial/by-id/*` entries as full paths, sorted.
///
/// Returns an empty Vec when the directory is missing or unreadable.
pub fn serial_port_candidates() -> Vec<String> {
    list_dir_sorted(Path::new("/dev/serial/by-id"))
}

/// List the direct children of `dir` as full path strings, sorted.
///
/// Returns an empty Vec when the directory is missing or unreadable.
fn list_dir_sorted(dir: &Path) -> Vec<String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            log::debug!("cannot list directory {}: {}", dir.display(), err);
            return Vec::new();
        }
    };

    let mut paths: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        paths.push(entry.path().to_string_lossy().into_owned());
    }
    paths.sort();
    paths
}

/// Return a name unique against `existing`, derived from `display_name`.
///
/// Returns `display_name` when it is unused; otherwise appends
/// `" (2)"`, `" (3)"`, ... until the result is unique.
pub fn default_source_name(display_name: &str, existing: &[String]) -> String {
    if !existing.iter().any(|name| name == display_name) {
        return display_name.to_string();
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{} ({})", display_name, suffix);
        if !existing.iter().any(|name| name == &candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn mapping(name: &str, by_id: &str, video_node: Option<&str>) -> DeviceMapping {
        DeviceMapping {
            name: name.to_string(),
            by_id_path: by_id.to_string(),
            video_node: video_node.map(|s| s.to_string()),
        }
    }

    // ============================================================
    // merge_candidates tests
    // ============================================================

    #[test]
    fn test_merge_new_device_first() {
        let found = vec![mapping(
            "New",
            "/dev/v4l/by-id/usb-New_12345678-video-index0",
            Some("/dev/video0"),
        )];
        let configured: Vec<String> = Vec::new();

        let candidates = merge_candidates(found, &configured);

        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].by_id, "/dev/v4l/by-id/usb-New_12345678-video-index0");
        assert!(candidates[0].connected);
        assert_eq!(candidates[0].configured_as, None);
        assert_eq!(candidates[0].display_name, "New_12345678");
    }

    #[test]
    fn test_merge_configured_but_missing_is_disconnected() {
        let found = Vec::new();
        let configured = vec!["/dev/v4l/by-id/usb-Gone_11111111-video-index0".to_string()];

        let candidates = merge_candidates(found, &configured);

        assert_eq!(candidates.len(), 1);
        assert!(!candidates[0].connected);
        assert_eq!(candidates[0].configured_as, Some(0));
        assert_eq!(candidates[0].video_node, None);
        assert_eq!(candidates[0].display_name, "Gone_11111111");
    }

    #[test]
    fn test_merge_configured_as_index_is_correct() {
        let found = vec![
            mapping("B", "/dev/v4l/by-id/usb-B_22222222-video-index0", None),
            mapping("A", "/dev/v4l/by-id/usb-A_11111111-video-index0", None),
        ];
        let configured = vec![
            "/dev/v4l/by-id/usb-Other_99999999-video-index0".to_string(),
            "/dev/v4l/by-id/usb-A_11111111-video-index0".to_string(),
            "/dev/v4l/by-id/usb-B_22222222-video-index0".to_string(),
        ];

        let candidates = merge_candidates(found, &configured);

        let a = candidates
            .iter()
            .find(|c| c.by_id.ends_with("usb-A_11111111-video-index0"))
            .expect("A present");
        assert_eq!(a.configured_as, Some(1));
        let b = candidates
            .iter()
            .find(|c| c.by_id.ends_with("usb-B_22222222-video-index0"))
            .expect("B present");
        assert_eq!(b.configured_as, Some(2));
        // Missing configured device at index 0 also present.
        assert_eq!(candidates.len(), 3);
        let missing = candidates
            .iter()
            .find(|c| c.by_id.ends_with("usb-Other_99999999-video-index0"))
            .expect("missing device present");
        assert_eq!(missing.configured_as, Some(0));
        assert!(!missing.connected);
    }

    #[test]
    fn test_merge_no_duplicates() {
        let found = vec![
            mapping("Dup", "/dev/v4l/by-id/usb-Dup_33333333-video-index0", None),
            // Simulate a duplicate discovery entry with the same by-id.
            mapping("Dup2", "/dev/v4l/by-id/usb-Dup_33333333-video-index0", None),
        ];
        let configured = vec!["/dev/v4l/by-id/usb-Dup_33333333-video-index0".to_string()];

        let candidates = merge_candidates(found, &configured);

        let dup_count = candidates
            .iter()
            .filter(|c| c.by_id.ends_with("usb-Dup_33333333-video-index0"))
            .count();
        assert_eq!(dup_count, 1);
        assert_eq!(candidates.len(), 1);
    }

    #[test]
    fn test_merge_sort_order_unconfigured_before_configured() {
        let found = vec![
            mapping("Cfg", "/dev/v4l/by-id/usb-Cfg_44444444-video-index0", None),
            mapping("New1", "/dev/v4l/by-id/usb-New1_55555555-video-index0", None),
            mapping("New2", "/dev/v4l/by-id/usb-New2_66666666-video-index0", None),
        ];
        let configured = vec!["/dev/v4l/by-id/usb-Cfg_44444444-video-index0".to_string()];

        let candidates = merge_candidates(found, &configured);

        assert_eq!(candidates[0].configured_as, None);
        assert_eq!(candidates[1].configured_as, None);
        assert_eq!(candidates[2].configured_as, Some(0));
        assert!(candidates[0].connected);
    }

    // ============================================================
    // list_dir_sorted tests
    // ============================================================

    fn unique_temp_subdir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "pouncelot-pickers-{}-{}-{}",
            std::process::id(),
            nanos,
            tag
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn test_list_dir_sorted_returns_sorted_full_paths() {
        let dir = unique_temp_subdir("list");
        std::fs::write(dir.join("usb-B"), b"x").expect("write");
        std::fs::write(dir.join("usb-A"), b"x").expect("write");
        std::fs::write(dir.join("usb-C"), b"x").expect("write");

        let result = list_dir_sorted(&dir);

        let expected: Vec<String> = vec![
            dir.join("usb-A").to_string_lossy().into_owned(),
            dir.join("usb-B").to_string_lossy().into_owned(),
            dir.join("usb-C").to_string_lossy().into_owned(),
        ];
        assert_eq!(result, expected);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn test_list_dir_sorted_missing_dir_is_empty() {
        let missing = std::env::temp_dir().join("pouncelot-pickers-does-not-exist-xyz");
        let result = list_dir_sorted(&missing);
        assert!(result.is_empty());
    }

    // ============================================================
    // default_source_name tests
    // ============================================================

    #[test]
    fn test_default_source_name_no_clash() {
        let existing = vec!["Other".to_string()];
        assert_eq!(default_source_name("Capture", &existing), "Capture");
    }

    #[test]
    fn test_default_source_name_one_clash() {
        let existing = vec!["Capture".to_string()];
        assert_eq!(default_source_name("Capture", &existing), "Capture (2)");
    }

    #[test]
    fn test_default_source_name_two_clashes() {
        let existing = vec!["Capture".to_string(), "Capture (2)".to_string()];
        assert_eq!(default_source_name("Capture", &existing), "Capture (3)");
    }
}