use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

/// State of a mapped device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceState {
    /// The device's video node exists and is accessible.
    Connected,
    /// The device's video node does not exist.
    Disconnected,
    /// Unable to determine state.
    Unknown,
}

/// Mapping from a human-readable device name to its persistent path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceMapping {
    /// Human-readable name (e.g., "Main Capture Card").
    pub name: String,
    /// Path to the `/dev/v4l/by-id/...` symlink.
    pub by_id_path: String,
    /// Resolved video node path (e.g., `/dev/video0`), if known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_node: Option<String>,
}

impl DeviceMapping {
    /// Check if the underlying device is connected.
    pub fn state(&self) -> DeviceState {
        // First check the by_id symlink itself
        if !PathBuf::from(&self.by_id_path).exists() {
            // If by_id doesn't exist, check if video_node exists as fallback
            if let Some(ref node) = self.video_node {
                if PathBuf::from(node).exists() {
                    return DeviceState::Connected;
                }
            }
            return DeviceState::Disconnected;
        }

        // Check video node
        if let Some(ref node) = self.video_node {
            if PathBuf::from(node).exists() {
                return DeviceState::Connected;
            }
        }

        // Try to resolve the symlink to find the actual device node
        if let Ok(target) = fs::read_link(&self.by_id_path) {
            if target.exists() {
                return DeviceState::Connected;
            }
        }

        DeviceState::Disconnected
    }

    /// Get the effective device path (video_node if set, else by_id_path).
    pub fn effective_path(&self) -> &str {
        self.video_node
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.by_id_path)
    }
}
