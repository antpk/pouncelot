//! Start-up steps: where the settings are, and loading them.

use device_manager::{app_paths, ConfigError};
use std::path::{Path, PathBuf};

/// Resolve the config file path from environment or default.
pub(crate) fn resolve_config_path() -> PathBuf {
    app_paths::ENV_CONFIG
        .get()
        .map(PathBuf::from)
        .unwrap_or_else(device_manager::default_config_path)
}

/// Copy the settings of an old Project X install, or stop: starting without
/// them would show an empty setup and create a new client identity.
pub(crate) fn carry_over_settings_or_exit() {
    if let Err(e) = app_paths::carry_over_settings() {
        cannot_start(&format!("Error: {e}"));
    }
}

/// Say why Pouncelot cannot start, then exit.
pub(crate) fn cannot_start(text: &str) -> ! {
    eprintln!("{text}");
    #[cfg(any(windows, target_os = "macos"))]
    crate::app_start::show_error(text);
    std::process::exit(1);
}

/// Ensure the config directory exists.
pub(crate) fn ensure_config_dir(path: &Path) -> Result<(), ConfigError> {
    device_manager::ensure_config_dir(&path.to_path_buf())
        .map_err(|e| ConfigError::IoError(e.to_string()))
}

/// Embed sample config as a const string so it works even when the binary
/// is run as an AppImage or from any working directory.
const SAMPLE_CONFIG: &str = r#"# Pouncelot — Sample Configuration
#
# Location: ~/.config/pouncelot/config.yaml
#
# This file controls all operational parameters for Pouncelot.
# Changes take effect on next startup — no recompilation needed.
#
# All fields have sensible defaults. Only override what you need.
# Missing fields fall back to defaults automatically.

# ============================================================
# Device Mappings
# ============================================================
# Map human-readable device names to V4L2 capture devices.
# Uses /dev/v4l/by-id/ symlinks for robustness across reboots.
# The video_node is optional — if omitted, by_id is used directly.

devices:
  # List your capture devices here. Find device paths with:
  #   /usr/bin/ls -la /dev/v4l/by-id/
  # Or use --list-devices after Story 11.3 is implemented.
  #
  # Required fields: name, by_id (video_node is optional — falls back to by_id).
  # Uncomment and fill in one or more entries:
  # - name: "My Capture Device"
  #   by_id: "/dev/v4l/by-id/usb-XXXX-video-index0"
  #   target_resolution: { width: 1920, height: 1080 }
  #   target_fps: 60
  # - enabled: false  hides the source from F2 and number keys but keeps its settings

  # KVM-enabled target example (Story F.0 — KVM Config Schema).
  # When kvm.enabled is true, CH9329 serial port opens at startup and
  # holding Right Ctrl for one second toggles input forwarding (the gesture
  # and hold time live under `input.kvm_gesture` / `input.kvm_hold_seconds`).
  # `toggle_window` is only used by the 3-press gesture
  # (`input.kvm_gesture: triple_right_ctrl`). Defaults:
  #   baud_rate=9600, toggle_window=1.0s, default_mode="relative".
  # Omit the `kvm` block entirely or set enabled=false for see-only mode.
  - name: "KVM Target"
    by_id: "/dev/v4l/by-id/usb-CH9329_KVM_Device_0-video-KVM"
    kvm:
      enabled: true
      serial_port: "/dev/ttyUSB0"
      baud_rate: 9600
      toggle_window: 1.0
      default_mode: "relative"
  

# Window Configuration
window:
  title: ""
  width: 1920
  height: 1080
  x: 0
  y: 0
  monitor_index: null
  decorationless: true
  transparent: false
  resizable: false

# Input / Navigation Configuration
input:
  numeric_keys:
    enabled: true
    mapping:
      "0": 0
      "1": 1
      "2": 2
      "3": 3
      "4": 4
      "5": 5
      "6": 6
      "7": 7
      "8": 8
      "9": 9
  cycling:
    enabled: true
    next_key: "Tab"
    prev_key: "Shift+Tab"
  edge_detection:
    enabled: true
    sensitivity: 20
    edges: [top, bottom, left, right]
    trigger_action: "sidebar"
  pulse_confirmation:
    enabled: true
    duration_ms: 300
    color: "cyan"

# Video Pipeline Configuration
pipeline:
  fps: 60
  buffer_count: 4
  latency_target_ms: 15

# Device Monitor Configuration
monitor:
  poll_interval_ms: 2000
"#;

/// Generate a sample config file on first run when none exists.
///
/// Uses atomic write (temp file + rename) to prevent crash-corrupted
/// configs from becoming unrecoverable on restart.
pub(crate) fn generate_sample_config(config_path: &Path) -> Result<(), String> {
    // Guard against bare filenames like "config.yaml" with no parent dir.
    let parent = config_path.parent().ok_or_else(|| {
        format!(
            "Config path has no parent directory: {} (set POUNCELOT_CONFIG to an absolute path)",
            config_path.display()
        )
    })?;

    std::fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create config directory {}: {}", parent.display(), e))?;

    // Atomic write: write to a temp file in the same directory, then rename.
    // This prevents crash-corrupted configs and avoids TOCTOU issues with
    // partial writes being parsed on restart.
    let tmp_name = format!(".{}.tmp", config_path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("config")));
    let tmp_path = parent.join(tmp_name);

    std::fs::write(&tmp_path, SAMPLE_CONFIG)
        .map_err(|e| format!("Failed to write temporary config: {}", e))?;
    std::fs::rename(&tmp_path, config_path)
        .map_err(|e| format!("Failed to install config file {}: {}", config_path.display(), e))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    #[test]
    fn test_resolve_config_path_default() {
        let path = resolve_config_path();
        assert!(path.ends_with("config.yaml"));
    }

    #[test]
    fn test_resolve_config_path_from_env() {
        env::set_var("POUNCELOT_CONFIG", "/tmp/test-config.yaml");
        let path = resolve_config_path();
        assert_eq!(path, PathBuf::from("/tmp/test-config.yaml"));
        env::remove_var("POUNCELOT_CONFIG");
    }

    #[test]
    fn test_sample_config_parses_and_validates() {
        use std::io::Write;
        use tempfile::TempDir;

        // The first-run config written by generate_sample_config() must parse
        // with the real config parser and pass validation.
        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        write!(file, "{}", SAMPLE_CONFIG).unwrap();
        drop(file);

        let config = device_manager::load_config(config_path.to_str().unwrap())
            .expect("SAMPLE_CONFIG must parse");

        // Pipeline bounds validate.
        config.pipeline.validate().expect("pipeline config must validate");

        // Audio defaults validate.
        config.audio.validate().expect("audio config must validate");

        // KVM example must use the CH9329 factory-default baud rate and validate.
        assert!(!config.devices.is_empty());
        for device in &config.devices {
            if let Some(kvm) = &device.kvm {
                assert_eq!(kvm.baud_rate, 9600);
                kvm.validate().expect("kvm config must validate");
            }
        }

        // Monitor block must only contain fields MonitorConfig accepts.
        assert_eq!(config.monitor.poll_interval_ms, 2000);
    }

}
