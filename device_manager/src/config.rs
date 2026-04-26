use serde::{Deserialize, Serialize};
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

/// YAML configuration file schema.
#[derive(Debug, Serialize, Deserialize)]
pub struct ConfigFile {
    pub devices: Vec<ConfigDevice>,
}

/// Single device entry in the YAML config.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigDevice {
    pub name: String,
    pub by_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_node: Option<String>,
}
