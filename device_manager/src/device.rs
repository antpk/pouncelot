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
        // Try to get the video node path (real device, not symlink).
        let target_path = if let Some(node) = self.video_node.as_deref() {
            if PathBuf::from(node).exists() {
                Some(node.to_string())
            } else { None }
        } else {
            // Fallback: resolve the by_id symlink to find the real device node.
            // udev symlink targets are RELATIVE (e.g. `../../video0`), so the
            // raw read_link result only resolves against the symlink's parent
            // directory — checking it against the process CWD always fails.
            // canonicalize() resolves the link chain properly (and fails for a
            // dangling symlink, which correctly maps to Disconnected).
            fs::canonicalize(&self.by_id_path)
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
        };

        match target_path {
            None => DeviceState::Disconnected,
            Some(ref node) => {
                // File existence alone is not enough: stale /dev/videoN can linger
                // after USB disconnect. Open the device to probe it — a dead device
                // will fail with ENXIO or ENODEV.
                match std::fs::File::open(node) {
                    Ok(_) => {
                        log::info!("MONITOR: {} -> OPEN OK (connected)", node);
                        DeviceState::Connected
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::NotFound => {
                        log::debug!("MONITOR: {} -> FILE_NOT_FOUND (disconnected)", node);
                        DeviceState::Disconnected
                    }
                    Err(ref e) => {
                        // ENXIO = device gone, EBUSY = device in use, etc.
                        log::info!(
                            "MONITOR: {} -> OPEN error {:?} ({}={})",
                            node,
                            e.kind(),
                            e.raw_os_error().unwrap_or(-1),
                            match e.raw_os_error() {
                                Some(libc::ENXIO) => "device gone/stale",
                                Some(libc::EBUSY) => "device in use (still connected)",
                                Some(_) => "unknown error",
                                None => "other error",
                            }
                        );
                        // ENXIO = gone/stale. High errno values also suggest disconnected.
                        // The numbers mean other things on Windows.
                        let disconnected = cfg!(unix)
                            && (matches!(e.raw_os_error(), Some(libc::ENXIO))
                                || (e.raw_os_error().map(|e| e > 100).unwrap_or(false)));
                        if disconnected {
                            DeviceState::Disconnected
                        } else {
                            DeviceState::Connected
                        }
                    }
                }
            }
        }
    }

    /// Get the effective device path (video_node if set, else by_id_path).
    pub fn effective_path(&self) -> &str {
        self.video_node
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.by_id_path)
    }
}
