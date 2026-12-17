//! Device Manager Configuration Module
//!
//! Re-exports all config type definitions from the canonical `project_x_config` crate,
//! and provides YAML loading/parsing utilities unique to device_manager.
//!
//! ## Type Ownership
//!
//! All config struct/enum types (AppConfig, WindowConfig, PipelineConfig, etc.) are defined
//! in [`project_x_config`] and re-exported here for backward compatibility. Code using
//! `device_manager::config::*` continues to work without changes.
//!
//! ## Utilities
//!
//! This module owns:
//! - [`load_config`] / [`load_default_config`] — YAML config loading
//! - [`save_state`] / [`load_state`] — state persistence
//! - [`ConfigError`] — error types for config operations
//! - Path resolution and directory management utilities

// Re-export ALL config type definitions from the canonical crate.
pub use project_x_config::*;

use std::path::PathBuf;

/// The default path for the device configuration file.
pub const DEFAULT_CONFIG_PATH: &str = "~/.config/project-x/config.yaml";

/// Resolve a path that may start with ~ to the full path.
pub fn resolve_config_path(path: &str) -> PathBuf {
    if path.starts_with("~/") {
        if let Some(home) = dirs::home_dir() {
            let remainder = &path[2..];
            return home.join(remainder);
        }
    }
    PathBuf::from(path)
}

/// Get the default config directory path.
pub fn default_config_dir() -> PathBuf {
    if let Some(home) = dirs::home_dir() {
        home.join(".config").join("project-x")
    } else {
        PathBuf::from("/etc/project-x")
    }
}

/// Get the default config file path.
pub fn default_config_path() -> PathBuf {
    default_config_dir().join("config.yaml")
}

/// Ensure the config directory exists.
pub fn ensure_config_dir(path: &std::path::Path) -> Result<(), std::io::Error> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    Ok(())
}

// ============================================================
// Error types (unique to device_manager — not in project_x_config)
// ============================================================

/// Errors that can occur during configuration loading and validation.
#[derive(Debug, Clone)]
pub enum ConfigError {
    FileNotFound(PathBuf),
    IoError(String),
    ParseError(String),
    ValidationError(Vec<String>),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::FileNotFound(path) => write!(f, "Config file not found: {}", path.display()),
            ConfigError::IoError(e) => write!(f, "I/O error reading config: {}", e),
            ConfigError::ParseError(e) => write!(f, "YAML parse error: {}", e),
            ConfigError::ValidationError(errors) => {
                write!(f, "Validation errors:")?;
                for err in errors {
                    write!(f, "\n  - {}", err)?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<std::io::Error> for ConfigError {
    fn from(e: std::io::Error) -> Self {
        ConfigError::IoError(e.to_string())
    }
}

// ============================================================
// YAML loading (uses project_x_config types)
// ============================================================

/// Load the unified application config from a YAML file.
pub fn load_config(path: &str) -> Result<AppConfig, ConfigError> {
    let resolved = resolve_config_path(path);

    if !resolved.exists() {
        return Err(ConfigError::FileNotFound(resolved));
    }

    let content = std::fs::read_to_string(&resolved)
        .map_err(|e| ConfigError::IoError(e.to_string()))?;

    let config: AppConfig = serde_yaml_ng::from_str(&content)
        .map_err(|e| ConfigError::ParseError(e.to_string()))?;

    // Validate pipeline config bounds
    if let Err(errors) = config.pipeline.validate() {
        return Err(ConfigError::ValidationError(errors));
    }

    // Validate audio config bounds (non-fatal — audio is optional)
    if let Err(errors) = config.audio.validate() {
        log::warn!("Audio config validation warnings: {}", errors.join(", "));
    }

    // Validate KVM config per-device (non-fatal — KVM is optional)
    for device in &config.devices {
        if let Some(ref kvm) = device.kvm {
            if let Err(errors) = kvm.validate() {
                log::warn!(
                    "KVM config validation warnings for '{}' (serial_port={:?}): {}",
                    device.name,
                    device.kvm.as_ref().and_then(|k| k.serial_port.as_deref()),
                    errors.join(", ")
                );
            }
        }
    }

    // Validate feed source per device (fatal — a device with no usable source
    // is unusable): exactly one of a non-empty `by_id` (V4L2 capture card) or
    // a `gamestream` block (network feed) must be present.
    for device in &config.devices {
        let has_by_id = !device.by_id.trim().is_empty();
        let has_gamestream = device.gamestream.is_some();

        if has_by_id && has_gamestream {
            return Err(ConfigError::ValidationError(vec![format!(
                "device '{}': specify either by_id (V4L2 capture card) or a gamestream block (network feed), not both",
                device.name
            )]));
        }
        if !has_by_id && !has_gamestream {
            return Err(ConfigError::ValidationError(vec![format!(
                "device '{}': missing feed source — set by_id (V4L2 capture card) or a gamestream block",
                device.name
            )]));
        }
        if let Some(ref gamestream) = device.gamestream {
            if let Err(errors) = gamestream.validate() {
                return Err(ConfigError::ValidationError(vec![format!(
                    "device '{}': invalid gamestream config: {}",
                    device.name,
                    errors.join(", ")
                )]));
            }
        }
    }

    // Optional: warn if device paths don't exist (skip gamestream devices —
    // they are network feeds and have no local V4L2 path)
    for device in &config.devices {
        if device.gamestream.is_some() {
            continue;
        }
        if !std::path::PathBuf::from(&device.by_id).exists() {
            log::warn!(
                "Device path does not exist: {} (device: {})",
                device.by_id,
                device.name
            );
        }
    }

    Ok(config)
}

/// Load the unified app config from the default path.
pub fn load_default_config() -> Result<AppConfig, ConfigError> {
    let path = default_config_path();
    ensure_config_dir(&path)?;
    load_config(path.to_str().unwrap_or("~/.config/project-x/config.yaml"))
}

// ============================================================
// State persistence
// ============================================================

/// Default path for the state file.
pub const DEFAULT_STATE_PATH: &str = "~/.config/project-x/state.yaml";

/// Get the default state file path.
pub fn default_state_path() -> PathBuf {
    default_config_dir().join("state.yaml")
}

/// Load the last active feed from the state file.
pub fn load_state(path: &str) -> Option<usize> {
    let resolved = resolve_config_path(path);

    if !resolved.exists() {
        return None;
    }

    let content = std::fs::read_to_string(&resolved).ok()?;
    let state: State = serde_yaml_ng::from_str(&content).ok()?;
    state.active_feed
}

/// Save the current active feed to the state file.
pub fn save_state(path: &str, active_feed: usize) -> Result<(), ConfigError> {
    let resolved = resolve_config_path(path);

    if let Some(dir) = resolved.parent() {
        std::fs::create_dir_all(dir).map_err(|e| ConfigError::IoError(e.to_string()))?;
    }

    let state = State {
        active_feed: Some(active_feed),
    };

    let yaml = serde_yaml_ng::to_string(&state)
        .map_err(|e| ConfigError::ParseError(e.to_string()))?;

    std::fs::write(&resolved, &yaml)
        .map_err(|e| ConfigError::IoError(e.to_string()))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::DeviceRegistry;
    use std::io::Write;

    fn write_config(dir: &tempfile::TempDir, yaml: &str) -> String {
        let path = dir.path().join("config.yaml");
        let mut file = std::fs::File::create(&path).expect("create temp config");
        file.write_all(yaml.as_bytes()).expect("write temp config");
        path.to_str().expect("temp config path").to_string()
    }

    fn expect_validation_error(err: ConfigError, device_name: &str) {
        match err {
            ConfigError::ValidationError(errors) => assert!(
                errors.iter().any(|e| e.contains(device_name)),
                "validation error must name device '{}': {:?}",
                device_name,
                errors
            ),
            other => panic!("expected ValidationError, got {:?}", other),
        }
    }

    #[test]
    fn load_config_rejects_device_with_no_feed_source() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"Sourceless Card\"\n");
        let err = load_config(&path).expect_err("device with no feed source must fail");
        expect_validation_error(err, "Sourceless Card");
    }

    #[test]
    fn load_config_rejects_device_with_both_feed_sources() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"Double Source\"\n    by_id: \"/dev/v4l/by-id/usb-test-video-index0\"\n    gamestream:\n      host: \"192.168.1.50\"\n");
        let err = load_config(&path).expect_err("device with both sources must fail");
        expect_validation_error(err, "Double Source");
    }

    #[test]
    fn load_config_rejects_invalid_gamestream_values_naming_device() {
        // fps out of range.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"Bad FPS\"\n    gamestream:\n      host: \"192.168.1.50\"\n      fps: 0\n");
        let err = load_config(&path).expect_err("fps 0 must fail");
        expect_validation_error(err, "Bad FPS");

        // bitrate must be > 0.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"Bad Bitrate\"\n    gamestream:\n      host: \"192.168.1.50\"\n      bitrate_kbps: 0\n");
        let err = load_config(&path).expect_err("bitrate 0 must fail");
        expect_validation_error(err, "Bad Bitrate");

        // host must not be empty.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"No Host\"\n    gamestream:\n      host: \"\"\n");
        let err = load_config(&path).expect_err("empty host must fail");
        expect_validation_error(err, "No Host");
    }

    #[test]
    fn load_config_accepts_gamestream_device_with_kvm_no_serial_port() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"Office PC\"\n    kvm:\n      enabled: true\n    gamestream:\n      host: \"192.168.1.50\"\n");
        let config = load_config(&path)
            .expect("gamestream device with kvm (no serial_port) must load");
        let device = &config.devices[0];
        assert_eq!(device.by_id, "");
        let gs = device.gamestream.as_ref().expect("gamestream present");
        assert_eq!(gs.host, "192.168.1.50");
        assert_eq!(gs.port, 47989);
        let kvm = device.kvm.as_ref().expect("kvm present");
        assert!(kvm.enabled);
        assert_eq!(kvm.serial_port, None);
    }

    #[test]
    fn gamestream_device_registers_without_by_id_path_and_no_panic() {
        // A gamestream device reaches the registry with an empty by_id.
        // Registration must succeed (no panic) so the app can run with a
        // network feed configured; capture/audio consumers skip it.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = write_config(&dir, "devices:\n  - name: \"Office PC\"\n    gamestream:\n      host: \"192.168.1.50\"\n");
        let config = load_config(&path)
            .expect("gamestream config must load");
        let device = &config.devices[0];
        assert!(device.gamestream.is_some());
        assert!(device.by_id.is_empty());

        let mut registry = DeviceRegistry::new();
        registry
            .register(
                device.name.clone(),
                device.by_id.clone(),
                device.video_node.clone(),
            )
            .expect("registering a gamestream device with empty by_id must not fail");
        let mapping = registry
            .resolve(&device.name)
            .expect("gamestream device must be resolvable after registration");
        assert_eq!(mapping.by_id_path, "");
        assert_eq!(mapping.video_node, None);
    }

    #[test]
    fn load_config_repo_sample_config_parses_and_validates() {
        // The shipped sample config must keep loading unchanged (R2 backward compat).
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../sample_config.yaml");
        let config = load_config(path).expect("repo sample_config.yaml must load");
        assert!(!config.devices.is_empty());
        for device in &config.devices {
            assert!(
                device.gamestream.is_none(),
                "sample devices are V4L2 capture cards: {}",
                device.name
            );
        }
    }
}

