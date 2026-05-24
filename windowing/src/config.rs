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

impl MonitorInfo {
    pub fn backend_name() -> &'static str {
        #[cfg(target_os = "linux")]
        {
            if std::env::var("WAYLAND_DISPLAY").is_ok() { "wayland" }
            else if std::env::var("DISPLAY").is_ok() { "x11" }
            else { "headless" }
        }
        #[cfg(not(target_os = "linux"))] { "native" }
    }
    pub fn is_wayland() -> bool { Self::backend_name() == "wayland" }
    pub fn is_x11() -> bool { Self::backend_name() == "x11" }
}

// ============================================================
// Input Configuration (Story 4.2: Direct-Access Navigation)
// ============================================================

/// Which monitor edges can trigger the ghost sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

impl std::fmt::Display for Edge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Edge::Top => write!(f, "top"),
            Edge::Bottom => write!(f, "bottom"),
            Edge::Left => write!(f, "left"),
            Edge::Right => write!(f, "right"),
        }
    }
}

/// Configuration for numeric key feed switching.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NumericKeyConfig {
    /// Whether numeric key switching is enabled.
    pub enabled: bool,
    /// Mapping from key character to feed index.
    /// Default: "0"→0, "1"→1, …, "9"→9.
    #[serde(default = "default_numeric_mapping")]
    pub mapping: std::collections::HashMap<String, usize>,
}

fn default_numeric_mapping() -> std::collections::HashMap<String, usize> {
    let mut m = std::collections::HashMap::new();
    for i in 0..=9u32 {
        m.insert(i.to_string(), i as usize);
    }
    m
}

impl Default for NumericKeyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mapping: default_numeric_mapping(),
        }
    }
}

/// Configuration for keyboard cycling commands.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CyclingConfig {
    /// Whether cycling is enabled.
    pub enabled: bool,
    /// Key for cycling to the next feed.
    #[serde(default = "default_next_key")]
    pub next_key: String,
    /// Key for cycling to the previous feed.
    #[serde(default = "default_prev_key")]
    pub prev_key: String,
}

fn default_next_key() -> String {
    "Tab".to_string()
}
fn default_prev_key() -> String {
    "Shift+Tab".to_string()
}

impl Default for CyclingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            next_key: default_next_key(),
            prev_key: default_prev_key(),
        }
    }
}

/// Configuration for mouse edge detection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeDetectionConfig {
    /// Whether edge detection is enabled.
    pub enabled: bool,
    /// Distance in pixels from edge to trigger sidebar.
    #[serde(default = "default_edge_sensitivity")]
    pub sensitivity: u32,
    /// Which edges are monitored.
    #[serde(default = "default_edges")]
    pub edges: Vec<Edge>,
    /// Action when cursor enters edge zone.
    #[serde(default = "default_trigger_action")]
    pub trigger_action: String,
}

fn default_edge_sensitivity() -> u32 {
    20
}
fn default_edges() -> Vec<Edge> {
    vec![Edge::Top, Edge::Bottom, Edge::Left, Edge::Right]
}
fn default_trigger_action() -> String {
    "sidebar".to_string()
}

impl Default for EdgeDetectionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            sensitivity: default_edge_sensitivity(),
            edges: default_edges(),
            trigger_action: default_trigger_action(),
        }
    }
}

/// Configuration for the pulse confirmation indicator.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PulseConfig {
    /// Whether pulse confirmation is enabled.
    pub enabled: bool,
    /// Duration of the pulse in milliseconds.
    #[serde(default = "default_pulse_duration")]
    pub duration_ms: u64,
    /// Color of the confirmation pulse.
    #[serde(default = "default_pulse_color")]
    pub color: String,
}

fn default_pulse_duration() -> u64 {
    300
}
fn default_pulse_color() -> String {
    "cyan".to_string()
}

impl Default for PulseConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            duration_ms: default_pulse_duration(),
            color: default_pulse_color(),
        }
    }
}

/// Complete input configuration for direct-access navigation (Story 4.2).
///
/// Read from YAML config and applied to the windowing input layer.
/// All fields have sensible defaults — enable only what you need.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputConfig {
    /// Numeric key feed switching configuration.
    #[serde(default)]
    pub numeric_keys: NumericKeyConfig,
    /// Keyboard cycling command configuration.
    #[serde(default)]
    pub cycling: CyclingConfig,
    /// Mouse edge detection configuration.
    #[serde(default)]
    pub edge_detection: EdgeDetectionConfig,
    /// Pulse confirmation indicator configuration.
    #[serde(default)]
    pub pulse_confirmation: PulseConfig,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            numeric_keys: NumericKeyConfig::default(),
            cycling: CyclingConfig::default(),
            edge_detection: EdgeDetectionConfig::default(),
            pulse_confirmation: PulseConfig::default(),
        }
    }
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

        let yaml = serde_yaml_ng::to_string(&config).expect("serialize WindowConfig");
        let deserialized: WindowConfig =
            serde_yaml_ng::from_str(&yaml).expect("deserialize WindowConfig");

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

    // ============================================================
    // InputConfig tests (Story 4.2)
    // ============================================================

    #[test]
    fn input_config_default_is_valid() {
        let config = InputConfig::default();
        assert!(config.numeric_keys.enabled);
        assert_eq!(config.numeric_keys.mapping.len(), 10);
        assert!(config.cycling.enabled);
        assert_eq!(config.cycling.next_key, "Tab");
        assert_eq!(config.cycling.prev_key, "Shift+Tab");
        assert!(config.edge_detection.enabled);
        assert_eq!(config.edge_detection.sensitivity, 20);
        assert_eq!(config.edge_detection.edges.len(), 4);
        assert!(config.pulse_confirmation.enabled);
        assert_eq!(config.pulse_confirmation.duration_ms, 300);
        assert_eq!(config.pulse_confirmation.color, "cyan");
    }

    #[test]
    fn numeric_key_default_mapping_0_to_9() {
        let mapping = default_numeric_mapping();
        assert_eq!(mapping.get("0"), Some(&0));
        assert_eq!(mapping.get("5"), Some(&5));
        assert_eq!(mapping.get("9"), Some(&9));
        assert_eq!(mapping.get("10"), None);
    }

    #[test]
    fn numeric_key_config_custom_mapping() {
        let mut mapping = std::collections::HashMap::new();
        mapping.insert("0".to_string(), 0);
        mapping.insert("1".to_string(), 2);
        mapping.insert("2".to_string(), 1);

        let config = NumericKeyConfig {
            enabled: true,
            mapping,
        };

        assert_eq!(config.mapping.get("1"), Some(&2));
        assert_eq!(config.mapping.get("2"), Some(&1));
    }

    #[test]
    fn edge_detection_config_default_edges() {
        let config = EdgeDetectionConfig::default();
        assert!(config.edges.contains(&Edge::Top));
        assert!(config.edges.contains(&Edge::Bottom));
        assert!(config.edges.contains(&Edge::Left));
        assert!(config.edges.contains(&Edge::Right));
    }

    #[test]
    fn edge_detection_config_disable_some_edges() {
        let config = EdgeDetectionConfig {
            enabled: true,
            sensitivity: 30,
            edges: vec![Edge::Left, Edge::Right],
            trigger_action: "sidebar".to_string(),
        };

        assert_eq!(config.edges.len(), 2);
        assert!(config.edges.contains(&Edge::Left));
        assert!(config.edges.contains(&Edge::Right));
        assert!(!config.edges.contains(&Edge::Top));
        assert!(!config.edges.contains(&Edge::Bottom));
    }

    #[test]
    fn pulse_config_defaults() {
        let config = PulseConfig::default();
        assert!(config.enabled);
        assert_eq!(config.duration_ms, 300);
        assert_eq!(config.color, "cyan");
    }

    #[test]
    fn input_config_serde_roundtrip() {
        let config = InputConfig::default();
        let yaml = serde_yaml_ng::to_string(&config).expect("serialize InputConfig");
        let deserialized: InputConfig =
            serde_yaml_ng::from_str(&yaml).expect("deserialize InputConfig");

        assert_eq!(
            deserialized.numeric_keys.enabled,
            config.numeric_keys.enabled
        );
        assert_eq!(
            deserialized.numeric_keys.mapping.len(),
            config.numeric_keys.mapping.len()
        );
        assert_eq!(deserialized.cycling.enabled, config.cycling.enabled);
        assert_eq!(deserialized.cycling.next_key, config.cycling.next_key);
        assert_eq!(deserialized.cycling.prev_key, config.cycling.prev_key);
        assert_eq!(
            deserialized.edge_detection.sensitivity,
            config.edge_detection.sensitivity
        );
        assert_eq!(
            deserialized.edge_detection.edges.len(),
            config.edge_detection.edges.len()
        );
        assert_eq!(
            deserialized.pulse_confirmation.duration_ms,
            config.pulse_confirmation.duration_ms
        );
        assert_eq!(
            deserialized.pulse_confirmation.color,
            config.pulse_confirmation.color
        );
    }

    #[test]
    fn input_config_yaml_custom_values() {
        let yaml = r#"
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
  next_key: "Right"
  prev_key: "Left"
edge_detection:
  enabled: true
  sensitivity: 30
  edges: [left, right]
  trigger_action: sidebar
pulse_confirmation:
  enabled: true
  duration_ms: 500
  color: cyan
"#;

        let config: InputConfig = serde_yaml_ng::from_str(yaml).expect("parse InputConfig from yaml");

        assert!(config.numeric_keys.enabled);
        assert_eq!(config.numeric_keys.mapping.len(), 10);
        assert!(config.cycling.enabled);
        assert_eq!(config.cycling.next_key, "Right");
        assert_eq!(config.cycling.prev_key, "Left");
        assert_eq!(config.edge_detection.sensitivity, 30);
        assert_eq!(config.edge_detection.edges.len(), 2);
        assert!(config.edge_detection.edges.contains(&Edge::Left));
        assert!(config.edge_detection.edges.contains(&Edge::Right));
        assert_eq!(config.edge_detection.trigger_action, "sidebar");
        assert!(config.pulse_confirmation.enabled);
        assert_eq!(config.pulse_confirmation.duration_ms, 500);
        assert_eq!(config.pulse_confirmation.color, "cyan");
    }

    #[test]
    fn edge_display_format() {
        assert_eq!(Edge::Top.to_string(), "top");
        assert_eq!(Edge::Bottom.to_string(), "bottom");
        assert_eq!(Edge::Left.to_string(), "left");
        assert_eq!(Edge::Right.to_string(), "right");
    }
}
