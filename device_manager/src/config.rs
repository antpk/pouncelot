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

    // Optional: warn if device paths don't exist
    for device in &config.devices {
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
