/// Window configuration types for the windowing crate.
///
/// Defines `WindowConfig` for window creation parameters and `MonitorInfo`
/// for display/monitor enumeration data.

use serde::{Deserialize, Serialize};

/// Configuration for creating a window.
///
/// Controls all aspects of window creation including size, position,
/// decoration, transparency, and monitor selection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowConfig {
    /// Window title. Empty string means no visible title.
    pub title: String,
    /// Window width in pixels.
    pub width: u32,
    /// Window height in pixels.
    pub height: u32,
    /// X position in absolute screen coordinates.
    pub x: i32,
    /// Y position in absolute screen coordinates.
    pub y: i32,
    /// Monitor index to place the window on. `None` = primary monitor.
    pub monitor_index: Option<u32>,
    /// Whether to strip all window decorations (title bar, borders).
    pub decorationless: bool,
    /// Whether the window background should be transparent.
    pub transparent: bool,
    /// Whether the window can be resized by the user.
    pub resizable: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: String::new(),
            width: 1920,
            height: 1080,
            x: 0,
            y: 0,
            monitor_index: None,
            decorationless: true,
            transparent: false,
            resizable: false,
        }
    }
}

/// Information about an available display monitor.
///
/// Populated by `DisplayManager::monitors()` from GTK4 display info.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorInfo {
    /// Monitor name (e.g., "Built-in Display", "HDMI-1").
    pub name: String,
    /// Width in pixels.
    pub width_px: u32,
    /// Height in pixels.
    pub height_px: u32,
    /// X position in global screen coordinates.
    pub x: i32,
    /// Y position in global screen coordinates.
    pub y: i32,
    /// DPI scale factor (e.g., 1.0 for 96 DPI, 2.0 for HiDPI).
    pub scale_factor: f64,
    /// Whether this is the primary monitor.
    pub is_primary: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_config_default_produces_expected_defaults() {
        let config = WindowConfig::default();

        assert_eq!(config.title, "");
        assert_eq!(config.width, 1920);
        assert_eq!(config.height, 1080);
        assert_eq!(config.x, 0);
        assert_eq!(config.y, 0);
        assert!(config.monitor_index.is_none());
        assert!(config.decorationless);
        assert!(!config.transparent);
        assert!(!config.resizable);
    }

    #[test]
    fn window_config_custom_values() {
        let config = WindowConfig {
            title: "Test Window".to_string(),
            width: 3840,
            height: 2160,
            x: 1920,
            y: 0,
            monitor_index: Some(1),
            decorationless: true,
            transparent: false,
            resizable: true,
        };

        assert_eq!(config.title, "Test Window");
        assert_eq!(config.width, 3840);
        assert_eq!(config.height, 2160);
        assert_eq!(config.x, 1920);
        assert_eq!(config.y, 0);
        assert_eq!(config.monitor_index, Some(1));
        assert!(config.decorationless);
        assert!(!config.transparent);
        assert!(config.resizable);
    }

    #[test]
    fn window_config_serde_roundtrip() {
        let config = WindowConfig {
            title: "Roundtrip".to_string(),
            width: 1280,
            height: 720,
            x: 100,
            y: 200,
            monitor_index: Some(0),
            decorationless: false,
            transparent: true,
            resizable: true,
        };

        let yaml = serde_yaml::to_string(&config).expect("serialize WindowConfig");
        let deserialized: WindowConfig = serde_yaml::from_str(&yaml).expect("deserialize WindowConfig");

        assert_eq!(deserialized.title, config.title);
        assert_eq!(deserialized.width, config.width);
        assert_eq!(deserialized.height, config.height);
        assert_eq!(deserialized.x, config.x);
        assert_eq!(deserialized.y, config.y);
        assert_eq!(deserialized.monitor_index, config.monitor_index);
        assert_eq!(deserialized.decorationless, config.decorationless);
        assert_eq!(deserialized.transparent, config.transparent);
        assert_eq!(deserialized.resizable, config.resizable);
    }

    #[test]
    fn monitor_info_clone_is_deep() {
        let info = MonitorInfo {
            name: "Test".to_string(),
            width_px: 1920,
            height_px: 1080,
            x: 0,
            y: 0,
            scale_factor: 1.0,
            is_primary: true,
        };

        let clone = info.clone();
        assert_eq!(clone.name, info.name);
        assert_eq!(clone.width_px, info.width_px);
        assert_eq!(clone.height_px, info.height_px);
        assert_eq!(clone.scale_factor, info.scale_factor);
        assert_eq!(clone.is_primary, info.is_primary);
    }
}
