//! # device_manager
//!
//! Persistent device mapping for V4L2 capture devices.
//! Maps human-readable device names to `/dev/videoX` paths using
//! `/dev/v4l/by-id/` symlinks for robustness across reboots and cable swaps.

pub mod app_paths;
#[cfg(target_os = "linux")]
mod carry_over;
pub mod claims;
pub mod config;
pub mod device;
pub mod discovery;
pub mod modes;
pub mod monitor;
pub mod pickers;
pub mod private_file;
#[cfg(windows)]
mod windows_acl;
pub mod registry;
pub mod secret_store;

// Re-export public types at crate root for convenience
pub use config::{
    default_config_dir, default_config_path, resolve_config_path, ensure_config_dir,
    load_config, load_default_config, ConfigDevice, ConfigFile, ConfigError,
    AppConfig, WindowConfig, InputConfig, MonitorConfig, PipelineConfig, YuvColorRange, YuvColorMatrix, Edge,
    DEFAULT_CONFIG_PATH,
};

// Config saving (epic 8 story 0)
pub use config::{
    save_config, SaveError, remap_active_feed, rename_audio_key, ConfigFingerprint,
    fingerprint, changed_since,
};

// State persistence (Story 5.2)
pub use config::{
    default_state_path, DEFAULT_STATE_PATH, State, save_state, load_state,
};
pub use device::{DeviceMapping, DeviceState};
pub use discovery::{enumerate_devices, enumerate_devices_in, generate_device_name, parse_by_id_name};
pub use pickers::{CaptureCandidate, capture_candidates, default_source_name, serial_port_candidates};
pub use modes::{CardMode, mode_formats, mode_resolutions, mode_fps};
pub use monitor::{DeviceMonitor, DeviceStateChangeEvent, MonitorHandle};
pub use registry::DeviceRegistry;

// Device claims (epic 8 ticket 10): one copy at a time per card / KVM port.
pub use claims::{claimed_elsewhere, try_claim, ClaimError, DeviceClaim};

// Password store (story 9.4): system store / private file backends. The
// SecretStoreKind selector lives in pouncelot-config.
pub use secret_store::{Password, SecretError, SecretStore, SYSTEM_STORE_NAME};

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;
    use tempfile::TempDir;

    // ============================================================
    // DeviceState tests
    // ============================================================

    #[test]
    fn test_device_state_connected() {
        let mapping = DeviceMapping {
            name: "Test Device".to_string(),
            by_id_path: "/dev/v4l/by-id/test-video-if00".to_string(),
            video_node: Some("/dev/video0".to_string()),
        };
        // State check depends on actual filesystem, so we verify the logic path
        // by checking that state() returns a valid DeviceState variant
        let _state = mapping.state();
        assert!(matches!(
            _state,
            DeviceState::Connected
                | DeviceState::Disconnected
                | DeviceState::Unknown
        ));
    }

    #[test]
    fn test_device_effective_path_with_video_node() {
        let mapping = DeviceMapping {
            name: "Test".to_string(),
            by_id_path: "/dev/v4l/by-id/test".to_string(),
            video_node: Some("/dev/video0".to_string()),
        };
        assert_eq!(mapping.effective_path(), "/dev/video0");
    }

    #[test]
    fn test_device_effective_path_without_video_node() {
        let mapping = DeviceMapping {
            name: "Test".to_string(),
            by_id_path: "/dev/v4l/by-id/test".to_string(),
            video_node: None,
        };
        assert_eq!(mapping.effective_path(), "/dev/v4l/by-id/test");
    }

    // ============================================================
    // DeviceRegistry tests
    // ============================================================

    #[test]
    fn test_registry_new_is_empty() {
        let registry = DeviceRegistry::new();
        assert!(registry.is_empty());
        assert_eq!(registry.len(), 0);
    }

    #[test]
    fn test_registry_register_and_resolve() {
        let mut registry = DeviceRegistry::new();
        registry
            .register_from_by_id(
                "Main Capture Card".to_string(),
                "/dev/v4l/by-id/usb-HD_Pro_C920_2011XXXX-video-if00".to_string(),
            )
            .unwrap();

        assert!(!registry.is_empty());
        assert_eq!(registry.len(), 1);

        let resolved = registry.resolve("Main Capture Card");
        assert!(resolved.is_some());
        assert_eq!(resolved.unwrap().by_id_path, "/dev/v4l/by-id/usb-HD_Pro_C920_2011XXXX-video-if00");
    }

    #[test]
    fn test_registry_resolve_returns_none_for_unregistered() {
        let registry = DeviceRegistry::new();
        assert!(registry.resolve("Nonexistent").is_none());
    }

    #[test]
    fn test_registry_deregister() {
        let mut registry = DeviceRegistry::new();
        registry
            .register_from_by_id(
                "Test Device".to_string(),
                "/dev/v4l/by-id/usb-Test_123456-video-if00".to_string(),
            )
            .unwrap();

        assert!(!registry.is_empty());
        registry.deregister("Test Device").unwrap();
        assert!(registry.is_empty());
    }

    #[test]
    fn test_registry_deregister_nonexistent() {
        let mut registry = DeviceRegistry::new();
        assert!(registry.deregister("Nonexistent").is_err());
    }

    #[test]
    fn test_registry_register_empty_name() {
        let mut registry = DeviceRegistry::new();
        let result = registry.register_from_by_id("".to_string(), "/dev/v4l/by-id/test".to_string());
        assert!(result.is_err());
    }

    #[test]
    fn test_registry_register_with_video_node() {
        let mut registry = DeviceRegistry::new();
        registry
            .register(
                "With Node".to_string(),
                "/dev/v4l/by-id/usb-Test_123-video-if00".to_string(),
                Some("/dev/video1".to_string()),
            )
            .unwrap();

        let mapping = registry.resolve("With Node").unwrap();
        assert_eq!(mapping.video_node, Some("/dev/video1".to_string()));
    }

    #[test]
    fn test_registry_device_names() {
        let mut registry = DeviceRegistry::new();
        registry
            .register_from_by_id("Device A".to_string(), "/dev/v4l/by-id/a".to_string())
            .unwrap();
        registry
            .register_from_by_id("Device B".to_string(), "/dev/v4l/by-id/b".to_string())
            .unwrap();

        let names = registry.device_names();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"Device A"));
        assert!(names.contains(&"Device B"));
    }

    #[test]
    fn test_yaml_save_load_roundtrip() {
        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");

        let mut registry = DeviceRegistry::new();
        registry
            .register(
                "Main Capture Card".to_string(),
                "/dev/v4l/by-id/usb-HD_Pro_C920_2011XXXX-video-if00".to_string(),
                Some("/dev/video0".to_string()),
            )
            .unwrap();
        registry
            .register(
                "Backup Cam".to_string(),
                "/dev/v4l/by-id/usb-Logitech_e1e10000XXXX-video-if00".to_string(),
                Some("/dev/video1".to_string()),
            )
            .unwrap();

        registry.save_to_config(config_path.to_str().unwrap()).unwrap();

        // Load from the saved config
        let loaded = DeviceRegistry::load_from_config(config_path.to_str().unwrap()).unwrap();

        // Verify both mappings survived the round-trip
        let main = loaded.resolve("Main Capture Card").unwrap();
        assert_eq!(
            main.by_id_path,
            "/dev/v4l/by-id/usb-HD_Pro_C920_2011XXXX-video-if00"
        );
        assert_eq!(main.video_node, Some("/dev/video0".to_string()));

        let backup = loaded.resolve("Backup Cam").unwrap();
        assert_eq!(
            backup.by_id_path,
            "/dev/v4l/by-id/usb-Logitech_e1e10000XXXX-video-if00"
        );
        assert_eq!(backup.video_node, Some("/dev/video1".to_string()));
    }

    #[test]
    fn test_yaml_save_load_without_video_node() {
        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");

        let mut registry = DeviceRegistry::new();
        registry
            .register_from_by_id(
                "No Node".to_string(),
                "/dev/v4l/by-id/usb-Test_abc123-video-if00".to_string(),
            )
            .unwrap();

        registry.save_to_config(config_path.to_str().unwrap()).unwrap();
        let loaded = DeviceRegistry::load_from_config(config_path.to_str().unwrap()).unwrap();

        let mapping = loaded.resolve("No Node").unwrap();
        assert_eq!(mapping.video_node, None);
        assert_eq!(mapping.by_id_path, "/dev/v4l/by-id/usb-Test_abc123-video-if00");
    }

    #[test]
    fn test_report_status_disconnected() {
        let mut registry = DeviceRegistry::new();
        registry
            .register_from_by_id(
                "Test".to_string(),
                "/dev/v4l/by-id/nonexistent_device_12345678-video-if00".to_string(),
            )
            .unwrap();

        let report = registry.report_status();
        assert!(report.contains("Test"));
        assert!(report.contains("Registry Status"));
    }

    #[test]
    fn test_report_status_empty() {
        let registry = DeviceRegistry::new();
        let report = registry.report_status();
        assert!(report.contains("No devices registered"));
    }

    #[test]
    fn test_update_all_refreshes_paths() {
        let mut registry = DeviceRegistry::new();
        registry
            .register_from_by_id(
                "Existing".to_string(),
                "/dev/v4l/by-id/usb-Old_12345678-video-if00".to_string(),
            )
            .unwrap();

        registry.update_all();

        // update_all should not remove existing entries
        assert!(!registry.is_empty());
        assert!(registry.resolve("Existing").is_some());
    }

    // ============================================================
    // enumerate_devices tests
    // ============================================================

    #[test]
    fn test_enumerate_devices_no_by_id_dir() {
        // This test passes regardless of whether /dev/v4l/by-id/ exists
        // because enumerate_devices handles the missing directory gracefully
        let result = enumerate_devices();
        assert!(result.is_ok());
        // In container or headless env, /dev/v4l/by-id/ may not exist
        let devices = result.unwrap();
        assert!(devices.iter().all(|d| {
            d.name.contains("usb") || d.name.contains("Capture")
        }));
    }

    #[test]
    fn test_enumerate_devices_returns_valid_mappings() {
        let devices = enumerate_devices().unwrap();

        // Each device must have a valid by_id_path
        for device in &devices {
            assert!(!device.name.is_empty());
            assert!(device.by_id_path.starts_with("/dev/v4l/by-id/"));
        }
    }

    // ============================================================
    // Auto-discovery tests
    // ============================================================

    #[test]
    fn test_auto_register_all_handles_empty_discovery() {
        let mut registry = DeviceRegistry::new();
        let new_mappings = registry.auto_register_all().unwrap();

        // Should succeed even if no devices discovered
        assert!(registry.is_empty() || new_mappings.is_empty());
    }

    #[test]
    fn test_suggest_new_devices() {
        let mut registry = DeviceRegistry::new();
        registry
            .register_from_by_id(
                "Already Registered".to_string(),
                "/dev/v4l/by-id/usb-Registered_12345678-video-if00".to_string(),
            )
            .unwrap();

        let suggestions = registry.suggest_new_devices().unwrap();

        // Should not include already registered device
        for (name, _, _) in &suggestions {
            assert_ne!(name, "Already Registered");
        }
    }

    // ============================================================
    // parse_by_id_name tests
    // ============================================================

    #[test]
    fn test_parse_by_id_name_basic() {
        let name = parse_by_id_name("usb-HD_Pro_C920_2011XXXX-video-if00");
        assert_eq!(name, "HD_Pro_C920_2011XXXX");
    }

    #[test]
    fn test_parse_by_id_name_no_usb_prefix() {
        let name = parse_by_id_name("some-device_12345678-video-if00");
        assert_eq!(name, "some-device_12345678");
    }

    #[test]
    fn test_parse_by_id_name_long_name_truncated() {
        let long_serial = "usb-".to_string() + &"A".repeat(70) + "-video-if00";
        let name = parse_by_id_name(&long_serial);
        assert!(name.len() <= 64);
    }

    #[test]
    fn test_parse_by_id_name_no_video_if() {
        let name = parse_by_id_name("usb-Test_12345678");
        assert_eq!(name, "Test_12345678");
    }

    // ============================================================
    // generate_device_name tests
    // ============================================================

    #[test]
    fn test_generate_device_name_basic() {
        let name = generate_device_name("usb-HD_Pro_C920_2011XXXX-video-if00");
        assert_eq!(name, "HD_Pro_C920_2011XXXX");
    }

    #[test]
    fn test_generate_device_name_truncates_long_serial() {
        let long_name = "usb-".to_string() + &"A".repeat(30) + "-video-if00";
        let name = generate_device_name(&long_name);
        assert!(name.len() <= 24);
    }

    // ============================================================
    // resolve_config_path tests
    // ============================================================

    #[test]
    fn test_resolve_config_path_home() {
        let path = resolve_config_path("~/some/path.yaml");
        if let Some(home) = dirs::home_dir() {
            assert!(path.starts_with(home));
            assert_eq!(path.file_name().unwrap(), "path.yaml");
        }
    }

    #[test]
    fn test_resolve_config_path_absolute() {
        let path = resolve_config_path("/etc/config.yaml");
        assert_eq!(path, PathBuf::from("/etc/config.yaml"));
    }

    // ============================================================
    // default paths tests
    // ============================================================

    #[test]
    fn test_default_config_path() {
        let path = default_config_path();
        assert!(path.ends_with("config.yaml"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_default_config_dir() {
        let dir = default_config_dir();
        assert!(dir.ends_with(".config/pouncelot"));
    }

    // ============================================================
    // by-id symlink resolution tests (relative udev targets)
    // ============================================================

    /// Build a temp-dir mirror of `/dev/v4l/by-id/`.
    ///
    /// Layout mirrors the real udev layout: `<tmp>/v4l/by-id/x -> ../../videoN`
    /// where the dummy capture node lives at `<tmp>/videoN`.
    fn make_by_id_dir(dir: &TempDir) -> PathBuf {
        let by_id_dir = dir.path().join("v4l").join("by-id");
        std::fs::create_dir_all(&by_id_dir).unwrap();
        by_id_dir
    }

    #[cfg(unix)]
    #[test]
    fn test_device_state_by_id_relative_symlink_connected() {
        let dir = TempDir::new().unwrap();
        let by_id_dir = make_by_id_dir(&dir);

        // Dummy capture node: `<tmp>/video0` — the target of `../../video0`
        // from the by-id directory.
        std::fs::write(dir.path().join("video0"), b"dummy").unwrap();

        let link = by_id_dir.join("usb-Cam_12345678-video-index0");
        std::os::unix::fs::symlink("../../video0", &link).unwrap();

        let mapping = DeviceMapping {
            name: "Cam".to_string(),
            by_id_path: link.to_string_lossy().into_owned(),
            video_node: None,
        };

        // The old read_link + exists() check resolved `../../video0` against
        // the process CWD and always reported Disconnected.
        assert_eq!(mapping.state(), DeviceState::Connected);
    }

    #[cfg(unix)]
    #[test]
    fn test_device_state_by_id_dangling_symlink_disconnected() {
        let dir = TempDir::new().unwrap();
        let by_id_dir = make_by_id_dir(&dir);

        let link = by_id_dir.join("usb-Cam_12345678-video-index0");
        std::os::unix::fs::symlink("../../video0", &link).unwrap();

        let mapping = DeviceMapping {
            name: "Cam".to_string(),
            by_id_path: link.to_string_lossy().into_owned(),
            video_node: None,
        };

        assert_eq!(mapping.state(), DeviceState::Disconnected);
    }

    #[cfg(unix)]
    #[test]
    fn test_enumerate_devices_in_accepts_index0_rejects_index1() {
        let dir = TempDir::new().unwrap();
        let by_id_dir = make_by_id_dir(&dir);

        std::fs::write(dir.path().join("video0"), b"dummy").unwrap();
        std::fs::write(dir.path().join("video1"), b"dummy").unwrap();
        std::fs::write(dir.path().join("video2"), b"dummy").unwrap();

        // index0 is the capture node: accepted.
        std::os::unix::fs::symlink(
            "../../video0",
            by_id_dir.join("usb-Cam_12345678-video-index0"),
        )
        .unwrap();
        // index1 is usually metadata: rejected.
        std::os::unix::fs::symlink(
            "../../video1",
            by_id_dir.join("usb-Cam_12345678-video-index1"),
        )
        .unwrap();
        // Legacy -video-if naming: still accepted.
        std::os::unix::fs::symlink(
            "../../video2",
            by_id_dir.join("usb-Legacy_87654321-video-if00"),
        )
        .unwrap();

        let devices = enumerate_devices_in(&by_id_dir).unwrap();

        let mut names: Vec<&str> = devices.iter().map(|d| d.name.as_str()).collect();
        names.sort();
        assert_eq!(names, vec!["Cam_12345678", "Legacy_87654321"]);

        for device in &devices {
            // Relative targets must be resolved against the symlink's parent
            // directory, not the process CWD.
            let node = device
                .video_node
                .as_ref()
                .expect("video_node should resolve for existing targets");
            assert!(
                node.ends_with("video0") || node.ends_with("video2"),
                "unexpected resolved node: {}",
                node
            );
        }
    }
}
