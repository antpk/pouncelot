use crate::config::{ConfigDevice, ConfigFile, YuvColorMatrix, YuvColorRange};
use crate::device::DeviceMapping;
use crate::discovery::enumerate_devices;

use std::collections::HashMap;
use std::fs;

/// Registry of device mappings loaded from config.
#[derive(Clone)]
pub struct DeviceRegistry {
    /// Mappings keyed by their human-readable name.
    mappings: HashMap<String, DeviceMapping>,
}

impl DeviceRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self {
            mappings: HashMap::new(),
        }
    }

    /// Load mappings from a YAML configuration file.
    pub fn load_from_config(path: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let mut registry = Self::new();

        let content = fs::read_to_string(path)?;
        let config: ConfigFile = serde_yaml_ng::from_str(&content)?;

        for device in config.devices {
            registry.register_internal(device.name, device.by_id, device.video_node)?;
        }

        Ok(registry)
    }

    /// Persist all mappings to a YAML configuration file.
    pub fn save_to_config(&self, path: &str) -> Result<(), Box<dyn std::error::Error>> {
        let config = ConfigFile {
            devices: self.mappings
                .values()
                .cloned()
                .map(|m| ConfigDevice {
                    name: m.name,
                    // The registry has no ids of its own; the settings panel
                    // assigns one when it first saves a password (story 9.2).
                    id: None,
                    enabled: true,
                    by_id: m.by_id_path,
                    video_node: m.video_node,
                    yuv_color_range: YuvColorRange::default(),
                    yuv_color_matrix: YuvColorMatrix::default(),
                    brightness_offset: None,
                    contrast: None,
                    preferred_format: None,
                    target_resolution: None,
                    target_fps: None,
                    audio_enabled: None,
                    kvm: None,
                    audio_input_device: None,
                    controls: None,
                    gamestream: None,
                    vnc: None,
                    spice: None,
                    rdp: None,
                    // Registry mappings carry no unrecognised keys.
                    unknown: serde_yaml_ng::Mapping::new(),
                })
                .collect(),
        };

        let content = serde_yaml_ng::to_string(&config)?;
        fs::write(path, content)?;

        Ok(())
    }

    /// Register a new device mapping.
    pub fn register(
        &mut self,
        name: String,
        by_id_path: String,
        video_node: Option<String>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.register_internal(name, by_id_path, video_node)
    }

    /// Register a new device mapping without a video node.
    pub fn register_from_by_id(
        &mut self,
        name: String,
        by_id_path: String,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.register_internal(name, by_id_path, None)
    }

    /// Look up a device mapping by its human-readable name.
    pub fn resolve(&self, name: &str) -> Option<&DeviceMapping> {
        self.mappings.get(name)
    }

    /// Deregister a device by name.
    pub fn deregister(&mut self, name: &str) -> Result<(), Box<dyn std::error::Error>> {
        if self.mappings.remove(name).is_some() {
            Ok(())
        } else {
            Err(format!("Device not found: {}", name).into())
        }
    }

    /// Refresh the registry by scanning /dev/v4l/by-id/ and updating paths.
    pub fn update_all(&mut self) {
        if let Ok(devices) = enumerate_devices() {
            for device in &devices {
                if let Some(mapping) = self.mappings.get_mut(&device.name) {
                    // Update the by_id_path if it changed
                    mapping.by_id_path.clone_from(&device.by_id_path);
                    // Update the video_node if available
                    if let Some(ref node) = device.video_node {
                        mapping.video_node = Some(node.clone());
                    }
                }
            }
        }
    }

    /// Get all registered device names.
    pub fn device_names(&self) -> Vec<&str> {
        self.mappings.keys().map(|s| s.as_str()).collect()
    }

    /// Get the number of registered devices.
    pub fn len(&self) -> usize {
        self.mappings.len()
    }

    /// Check if the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.mappings.is_empty()
    }

    /// Report the status of all registered devices.
    pub fn report_status(&self) -> String {
        let mut output = String::new();
        output.push_str("Device Registry Status:\n");
        output.push_str("================================\n");

        if self.mappings.is_empty() {
            output.push_str("No devices registered.\n");
            return output;
        }

        for (name, mapping) in &self.mappings {
            let state = mapping.state();
            let state_str = match state {
                crate::device::DeviceState::Connected => "✓ Connected",
                crate::device::DeviceState::Disconnected => "✗ Disconnected",
                crate::device::DeviceState::Unknown => "? Unknown",
            };

            output.push_str(&format!("  {} {}\n", name, state_str));
            output.push_str(&format!("    by_id: {}\n", mapping.by_id_path));
            if let Some(ref node) = mapping.video_node {
                output.push_str(&format!("    video_node: {}\n", node));
            }

            if state == crate::device::DeviceState::Disconnected {
                // Check if the by_id symlink still exists
                if !std::path::PathBuf::from(&mapping.by_id_path).exists() {
                    output.push_str("    → /dev/v4l/by-id/ symlink not found\n");
                } else {
                    // Try to resolve to find where the device node went
                    if let Ok(target) = fs::read_link(&mapping.by_id_path) {
                        output.push_str(&format!(
                            "    → by_id points to: {} (not found)\n",
                            target.display()
                        ));
                    }
                }
            }

            output.push('\n');
        }

        output
    }

    /// Discover devices from /dev/v4l/by-id/ and auto-register them.
    /// Returns a list of (generated_name, by_id_path) tuples for unregistered devices.
    pub fn auto_register_all(&mut self) -> Result<Vec<DeviceMapping>, Box<dyn std::error::Error>> {
        let discovered = enumerate_devices()?;
        let mut new_mappings = Vec::new();

        for device in discovered {
            if !self.mappings.contains_key(&device.name) {
                self.register_internal(
                    device.name.clone(),
                    device.by_id_path.clone(),
                    device.video_node.clone(),
                )?;
                new_mappings.push(device);
            }
        }

        Ok(new_mappings)
    }

    /// Suggest names for newly discovered devices that aren't yet registered.
    pub fn suggest_new_devices(&self) -> Result<Vec<(String, String, Option<String>)>, Box<dyn std::error::Error>> {
        let discovered = enumerate_devices()?;
        let mut suggestions = Vec::new();

        for device in discovered {
            if !self.mappings.contains_key(&device.name) {
                suggestions.push((
                    device.name,
                    device.by_id_path,
                    device.video_node,
                ));
            }
        }

        Ok(suggestions)
    }

    /// Internal register helper to avoid code duplication.
    fn register_internal(
        &mut self,
        name: String,
        by_id_path: String,
        video_node: Option<String>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if name.is_empty() {
            return Err("Device name cannot be empty".into());
        }

        if by_id_path.is_empty() {
            // Gamestream network feeds have no local V4L2 path — register
            // with an empty path rather than failing.
            log::warn!(
                "Registering device '{}' without a by_id path (gamestream network feed?)",
                name
            );
        }

        let mapping = crate::device::DeviceMapping {
            name,
            by_id_path,
            video_node,
        };

        self.mappings.insert(mapping.name.clone(), mapping);
        Ok(())
    }
}

impl Default for DeviceRegistry {
    fn default() -> Self {
        Self::new()
    }
}
