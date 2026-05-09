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

/// Ensure the config directory exists.
///
/// Creates `~/.config/project-x/` (or the resolved path's directory)
/// if it doesn't already exist.
pub fn ensure_config_dir(path: &PathBuf) -> Result<(), std::io::Error> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    Ok(())
}

/// YAML configuration file schema (legacy — device-only).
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

// ============================================================
// Unified Application Config (Story 5.1)
// ============================================================

/// Errors that can occur during configuration loading and validation.
#[derive(Debug, Clone)]
pub enum ConfigError {
    /// The config file was not found at the specified path.
    FileNotFound(PathBuf),
    /// The config file could not be read (I/O error).
    IoError(String),
    /// The config file contains invalid YAML syntax.
    ParseError(String),
    /// The config values failed validation.
    ValidationError(Vec<String>),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::FileNotFound(path) => {
                write!(f, "Config file not found: {}", path.display())
            }
            ConfigError::IoError(msg) => {
                write!(f, "Config I/O error: {}", msg)
            }
            ConfigError::ParseError(msg) => {
                write!(f, "Config parse error: {}", msg)
            }
            ConfigError::ValidationError(errors) => {
                write!(f, "Config validation errors:")?;
                for err in errors {
                    write!(f, "\n  - {}", err)?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        // IoError stores a String message, not the original error
        None
    }
}

impl From<std::io::Error> for ConfigError {
    fn from(err: std::io::Error) -> Self {
        ConfigError::IoError(err.to_string())
    }
}

/// Configuration for the device monitor's polling behavior.
///
/// Re-exported from the monitor module for use in the unified config.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorConfig {
    /// Poll interval in milliseconds (default: 2000).
    #[serde(default = "default_poll_interval_ms")]
    pub poll_interval_ms: u64,
    /// Reconnection wait time in milliseconds (default: 500).
    #[serde(default = "default_reconnect_wait_ms")]
    pub reconnect_wait_ms: u64,
    /// Whether to auto-rebind devices on reconnection (default: true).
    #[serde(default = "default_auto_rebind")]
    pub auto_rebind: bool,
}

fn default_poll_interval_ms() -> u64 {
    2000
}
fn default_reconnect_wait_ms() -> u64 {
    500
}
fn default_auto_rebind() -> bool {
    true
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            poll_interval_ms: default_poll_interval_ms(),
            reconnect_wait_ms: default_reconnect_wait_ms(),
            auto_rebind: default_auto_rebind(),
        }
    }
}

impl From<&MonitorConfig> for crate::monitor::MonitorConfig {
    fn from(cfg: &MonitorConfig) -> Self {
        crate::monitor::MonitorConfig {
            poll_interval: std::time::Duration::from_millis(cfg.poll_interval_ms),
            reconnect_wait: std::time::Duration::from_millis(cfg.reconnect_wait_ms),
            auto_rebind: cfg.auto_rebind,
        }
    }
}

/// Unified application configuration that aggregates all config sections.
///
/// This is the root config type loaded from `~/.config/project-x/config.yaml`.
/// It contains device mappings, window settings, input configuration,
/// pipeline parameters, and monitor settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Device mappings from V4L2 capture devices.
    #[serde(default)]
    pub devices: Vec<ConfigDevice>,

    /// Window creation and display parameters.
    #[serde(default)]
    pub window: WindowConfig,

    /// Input/navigation configuration.
    #[serde(default)]
    pub input: InputConfig,

    /// Video pipeline parameters.
    #[serde(default)]
    pub pipeline: PipelineConfig,

    /// Device monitor polling settings.
    #[serde(default)]
    pub monitor: MonitorConfig,
}

/// Window configuration — re-exported from windowing crate.
///
/// We define a local copy here for YAML deserialization purposes
/// to avoid circular dependencies. The windowing crate's WindowConfig
/// is used at runtime.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowConfig {
    /// Window title. Empty string means no visible title.
    #[serde(default)]
    pub title: String,
    /// Window width in pixels.
    #[serde(default = "default_window_width")]
    pub width: u32,
    /// Window height in pixels.
    #[serde(default = "default_window_height")]
    pub height: u32,
    /// X position in absolute screen coordinates.
    #[serde(default)]
    pub x: i32,
    /// Y position in absolute screen coordinates.
    #[serde(default)]
    pub y: i32,
    /// Monitor index to place the window on. `None` = primary monitor.
    #[serde(default)]
    pub monitor_index: Option<u32>,
    /// Whether to strip all window decorations.
    #[serde(default = "default_decorationless")]
    pub decorationless: bool,
    /// Whether the window background should be transparent.
    #[serde(default)]
    pub transparent: bool,
    /// Whether the window can be resized.
    #[serde(default)]
    pub resizable: bool,
}

fn default_window_width() -> u32 {
    1920
}
fn default_window_height() -> u32 {
    1080
}
fn default_decorationless() -> bool {
    true
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: String::new(),
            width: default_window_width(),
            height: default_window_height(),
            x: 0,
            y: 0,
            monitor_index: None,
            decorationless: default_decorationless(),
            transparent: false,
            resizable: false,
        }
    }
}

impl From<&WindowConfig> for windowing_config::WindowConfig {
    fn from(cfg: &WindowConfig) -> Self {
        windowing_config::WindowConfig {
            title: cfg.title.clone(),
            width: cfg.width,
            height: cfg.height,
            x: cfg.x,
            y: cfg.y,
            monitor_index: cfg.monitor_index,
            decorationless: cfg.decorationless,
            transparent: cfg.transparent,
            resizable: cfg.resizable,
        }
    }
}

/// Input configuration — re-exported from windowing crate.
///
/// We define a local copy here for YAML deserialization purposes
/// to avoid circular dependencies. The windowing crate's InputConfig
/// is used at runtime.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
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

/// Which monitor edges can trigger the ghost sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

impl Default for Edge {
    fn default() -> Self {
        Edge::Top
    }
}

/// Configuration for numeric key feed switching.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NumericKeyConfig {
    /// Whether numeric key switching is enabled.
    #[serde(default = "default_bool_true")]
    pub enabled: bool,
    /// Mapping from key character to feed index.
    #[serde(default)]
    pub mapping: std::collections::HashMap<String, usize>,
}

fn default_bool_true() -> bool {
    true
}

impl Default for NumericKeyConfig {
    fn default() -> Self {
        let mut m = std::collections::HashMap::new();
        for i in 0..=9u32 {
            m.insert(i.to_string(), i as usize);
        }
        Self {
            enabled: true,
            mapping: m,
        }
    }
}

/// Configuration for keyboard cycling commands.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CyclingConfig {
    /// Whether cycling is enabled.
    #[serde(default = "default_bool_true")]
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
#[serde(default)]
pub struct EdgeDetectionConfig {
    /// Whether edge detection is enabled.
    #[serde(default = "default_bool_true")]
    pub enabled: bool,
    /// Distance in pixels from edge to trigger sidebar.
    #[serde(default = "default_edge_sensitivity")]
    pub sensitivity: u32,
    /// Which edges are monitored.
    #[serde(default)]
    pub edges: Vec<Edge>,
    /// Action when cursor enters edge zone.
    #[serde(default = "default_trigger_action")]
    pub trigger_action: String,
}

fn default_edge_sensitivity() -> u32 {
    20
}
fn default_trigger_action() -> String {
    "sidebar".to_string()
}

impl Default for EdgeDetectionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            sensitivity: default_edge_sensitivity(),
            edges: vec![Edge::Top, Edge::Bottom, Edge::Left, Edge::Right],
            trigger_action: default_trigger_action(),
        }
    }
}

/// Configuration for the pulse confirmation indicator.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PulseConfig {
    /// Whether pulse confirmation is enabled.
    #[serde(default = "default_bool_true")]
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

/// Pipeline configuration — re-exported from core_pipeline crate.
///
/// We define a local copy here for YAML deserialization purposes
/// to avoid circular dependencies. The core_pipeline crate's PipelineConfig
/// is used at runtime.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PipelineConfig {
    /// Target frames per second.
    #[serde(default = "default_fps")]
    pub fps: u32,
    /// Number of buffers in the zero-copy pool.
    #[serde(default = "default_buffer_count")]
    pub buffer_count: u32,
    /// Target latency in milliseconds.
    #[serde(default = "default_latency_target_ms")]
    pub latency_target_ms: u32,
}

fn default_fps() -> u32 {
    60
}
fn default_buffer_count() -> u32 {
    4
}
fn default_latency_target_ms() -> u32 {
    15
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            fps: default_fps(),
            buffer_count: default_buffer_count(),
            latency_target_ms: default_latency_target_ms(),
        }
    }
}

impl PipelineConfig {
    /// Validate the pipeline configuration values are within acceptable bounds.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        if !(1..=120).contains(&self.fps) {
            errors.push(format!(
                "fps must be in [1, 120], got {}",
                self.fps
            ));
        }

        if !(1..=64).contains(&self.buffer_count) {
            errors.push(format!(
                "buffer_count must be in [1, 64], got {}",
                self.buffer_count
            ));
        }

        if !(1..=100).contains(&self.latency_target_ms) {
            errors.push(format!(
                "latency_target_ms must be in [1, 100], got {}",
                self.latency_target_ms
            ));
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

impl From<&PipelineConfig> for pipeline_config::PipelineConfig {
    fn from(cfg: &PipelineConfig) -> Self {
        pipeline_config::PipelineConfig {
            fps: cfg.fps,
            buffer_count: cfg.buffer_count,
            latency_target_ms: cfg.latency_target_ms,
        }
    }
}

/// Load the unified application config from a YAML file.
///
/// # Arguments
///
/// * `path` — Path to the config file (supports `~` for home directory).
///
/// # Returns
///
/// * `Ok(AppConfig)` — Config loaded and validated successfully.
/// * `Err(ConfigError)` — Error loading or validating the config.
pub fn load_config(path: &str) -> Result<AppConfig, ConfigError> {
    let resolved = resolve_config_path(path);

    if !resolved.exists() {
        return Err(ConfigError::FileNotFound(resolved));
    }

    let content = std::fs::read_to_string(&resolved)
        .map_err(|e| ConfigError::IoError(e.to_string()))?;

    let config: AppConfig = serde_yaml::from_str(&content)
        .map_err(|e| ConfigError::ParseError(e.to_string()))?;

    // Validate pipeline config bounds
    if let Err(errors) = config.pipeline.validate() {
        return Err(ConfigError::ValidationError(errors));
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

/// Load the unified app config from the default path (`~/.config/project-x/config.yaml`).
///
/// Creates the config directory if it doesn't exist.
pub fn load_default_config() -> Result<AppConfig, ConfigError> {
    let path = default_config_path();
    ensure_config_dir(&path)?;
    load_config(path.to_str().unwrap_or("~/.config/project-x/config.yaml"))
}

// ============================================================
// Helper module path aliases for From<> implementations
// ============================================================

/// Re-export the windowing crate's WindowConfig for From<> impl.
pub mod windowing_config {
    use serde::{Deserialize, Serialize};

    /// Configuration for creating a window.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct WindowConfig {
        pub title: String,
        pub width: u32,
        pub height: u32,
        pub x: i32,
        pub y: i32,
        pub monitor_index: Option<u32>,
        pub decorationless: bool,
        pub transparent: bool,
        pub resizable: bool,
    }
}

/// Re-export the core_pipeline crate's PipelineConfig for From<> impl.
pub mod pipeline_config {
    use serde::{Deserialize, Serialize};

    /// Configuration for the video capture pipeline.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct PipelineConfig {
        pub fps: u32,
        pub buffer_count: u32,
        pub latency_target_ms: u32,
    }
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    // ============================================================
    // ConfigError tests
    // ============================================================

    #[test]
    fn config_error_file_not_found_display() {
        let err = ConfigError::FileNotFound(PathBuf::from("/tmp/test.yaml"));
        let msg = format!("{}", err);
        assert!(msg.contains("not found"));
        assert!(msg.contains("/tmp/test.yaml"));
    }

    #[test]
    fn config_error_validation_display() {
        let errors = vec![
            "fps must be in [1, 120], got 0".to_string(),
            "buffer_count must be in [1, 64], got 100".to_string(),
        ];
        let err = ConfigError::ValidationError(errors);
        let msg = format!("{}", err);
        assert!(msg.contains("validation errors"));
        assert!(msg.contains("fps"));
        assert!(msg.contains("buffer_count"));
    }

    #[test]
    fn config_error_is_std_error() {
        let err: Box<dyn std::error::Error> =
            Box::new(ConfigError::FileNotFound(PathBuf::from("test")));
        // Should not panic
        let _ = format!("{}", err);
    }

    // ============================================================
    // MonitorConfig tests
    // ============================================================

    #[test]
    fn monitor_config_defaults() {
        let config = MonitorConfig::default();
        assert_eq!(config.poll_interval_ms, 2000);
        assert_eq!(config.reconnect_wait_ms, 500);
        assert!(config.auto_rebind);
    }

    #[test]
    fn monitor_config_serde_roundtrip() {
        let config = MonitorConfig {
            poll_interval_ms: 1000,
            reconnect_wait_ms: 250,
            auto_rebind: false,
        };
        let yaml = serde_yaml::to_string(&config).unwrap();
        let deserialized: MonitorConfig = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(deserialized.poll_interval_ms, 1000);
        assert_eq!(deserialized.reconnect_wait_ms, 250);
        assert!(!deserialized.auto_rebind);
    }

    #[test]
    fn monitor_config_from_to_monitor_config() {
        let yaml_config = MonitorConfig {
            poll_interval_ms: 3000,
            reconnect_wait_ms: 1000,
            auto_rebind: false,
        };
        let runtime_config: crate::monitor::MonitorConfig = (&yaml_config).into();
        assert_eq!(runtime_config.poll_interval, std::time::Duration::from_secs(3));
        assert_eq!(
            runtime_config.reconnect_wait,
            std::time::Duration::from_millis(1000)
        );
        assert!(!runtime_config.auto_rebind);
    }

    // ============================================================
    // WindowConfig tests
    // ============================================================

    #[test]
    fn window_config_defaults() {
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
    fn window_config_serde_roundtrip() {
        let config = WindowConfig {
            title: "Test".to_string(),
            width: 3840,
            height: 2160,
            x: 100,
            y: 200,
            monitor_index: Some(1),
            decorationless: false,
            transparent: true,
            resizable: true,
        };
        let yaml = serde_yaml::to_string(&config).unwrap();
        let deserialized: WindowConfig = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(deserialized.title, "Test");
        assert_eq!(deserialized.width, 3840);
        assert_eq!(deserialized.height, 2160);
        assert_eq!(deserialized.x, 100);
        assert_eq!(deserialized.y, 200);
        assert_eq!(deserialized.monitor_index, Some(1));
        assert!(!deserialized.decorationless);
        assert!(deserialized.transparent);
        assert!(deserialized.resizable);
    }

    // ============================================================
    // InputConfig tests
    // ============================================================

    #[test]
    fn input_config_defaults() {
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
    fn input_config_yaml_parse() {
        let yaml = r#"
numeric_keys:
  enabled: true
  mapping:
    "0": 0
    "1": 1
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
        let config: InputConfig = serde_yaml::from_str(yaml).unwrap();
        assert!(config.numeric_keys.enabled);
        assert_eq!(config.cycling.next_key, "Right");
        assert_eq!(config.cycling.prev_key, "Left");
        assert_eq!(config.edge_detection.sensitivity, 30);
        assert_eq!(config.edge_detection.edges.len(), 2);
        assert_eq!(config.pulse_confirmation.duration_ms, 500);
    }

    // ============================================================
    // Edge tests
    // ============================================================

    #[test]
    fn edge_display_format() {
        assert_eq!(format!("{:?}", Edge::Top), "Top");
    }

    #[test]
    fn edge_serde_deserialize_lowercase() {
        let yaml = r#"edges: [top, bottom, left, right]"#;
        #[derive(Debug, Deserialize)]
        struct TestConfig {
            edges: Vec<Edge>,
        }
        let config: TestConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.edges.len(), 4);
        assert!(config.edges.contains(&Edge::Top));
        assert!(config.edges.contains(&Edge::Bottom));
    }

    // ============================================================
    // AppConfig tests
    // ============================================================

    #[test]
    fn app_config_defaults() {
        let config = AppConfig::default();
        assert!(config.devices.is_empty());
        assert_eq!(config.window.width, 1920);
        assert_eq!(config.pipeline.fps, 60);
        assert_eq!(config.monitor.poll_interval_ms, 2000);
    }

    #[test]
    fn app_config_full_yaml_roundtrip() {
        let yaml = r#"
devices:
  - name: "Main Capture Card"
    by_id: "/dev/v4l/by-id/usb-Elgato_12345678-video-if00"
    video_node: "/dev/video0"
  - name: "Secondary Camera"
    by_id: "/dev/v4l/by-id/usb-Logitech_87654321-video-if00"
window:
  title: "Project X"
  width: 3840
  height: 2160
  x: 0
  y: 0
  decorationless: true
  transparent: false
  resizable: false
input:
  numeric_keys:
    enabled: true
  cycling:
    enabled: true
    next_key: "Tab"
    prev_key: "Shift+Tab"
  edge_detection:
    enabled: true
    sensitivity: 20
    edges: [top, bottom, left, right]
    trigger_action: sidebar
  pulse_confirmation:
    enabled: true
    duration_ms: 300
    color: cyan
pipeline:
  fps: 60
  buffer_count: 4
  latency_target_ms: 15
monitor:
  poll_interval_ms: 2000
  reconnect_wait_ms: 500
  auto_rebind: true
"#;
        let config: AppConfig = serde_yaml::from_str(yaml).unwrap();

        assert_eq!(config.devices.len(), 2);
        assert_eq!(config.devices[0].name, "Main Capture Card");
        assert_eq!(config.window.width, 3840);
        assert_eq!(config.window.height, 2160);
        assert_eq!(config.pipeline.fps, 60);
        assert_eq!(config.monitor.poll_interval_ms, 2000);
    }

    #[test]
    fn app_config_yaml_partial_uses_defaults() {
        let yaml = r#"
pipeline:
  fps: 30
"#;
        let config: AppConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.pipeline.fps, 30);
        assert_eq!(config.pipeline.buffer_count, 4); // default
        assert_eq!(config.pipeline.latency_target_ms, 15); // default
        assert!(config.devices.is_empty()); // default
        assert_eq!(config.window.width, 1920); // default
    }

    #[test]
    fn app_config_validate_accepts_valid() {
        let config = AppConfig::default();
        assert!(config.pipeline.validate().is_ok());
    }

    #[test]
    fn app_config_validate_rejects_invalid_fps() {
        let config = AppConfig {
            pipeline: PipelineConfig {
                fps: 0,
                ..PipelineConfig::default()
            },
            ..AppConfig::default()
        };
        assert!(config.pipeline.validate().is_err());
    }

    // ============================================================
    // load_config tests
    // ============================================================

    #[test]
    fn load_config_file_not_found() {
        let result = load_config("/nonexistent/path/config.yaml");
        assert!(result.is_err());
        match result.unwrap_err() {
            ConfigError::FileNotFound(_) => {}
            other => panic!("Expected FileNotFound, got {:?}", other),
        }
    }

    #[test]
    fn load_config_parse_error() {
        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "invalid: yaml: {{broken}}").unwrap();
        drop(file);

        let result = load_config(config_path.to_str().unwrap());
        assert!(result.is_err());
        match result.unwrap_err() {
            ConfigError::ParseError(_) => {}
            other => panic!("Expected ParseError, got {:?}", other),
        }
    }

    #[test]
    fn load_config_validation_error() {
        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "pipeline:").unwrap();
        writeln!(file, "  fps: 0").unwrap();
        writeln!(file, "  buffer_count: 100").unwrap();
        writeln!(file, "  latency_target_ms: 200").unwrap();
        drop(file);

        let result = load_config(config_path.to_str().unwrap());
        assert!(result.is_err());
        match result.unwrap_err() {
            ConfigError::ValidationError(errors) => {
                assert!(errors.len() >= 1);
            }
            other => panic!("Expected ValidationError, got {:?}", other),
        }
    }

    #[test]
    fn load_config_success() {
        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "devices: []").unwrap();
        writeln!(file, "pipeline:").unwrap();
        writeln!(file, "  fps: 30").unwrap();
        drop(file);

        let result = load_config(config_path.to_str().unwrap());
        assert!(result.is_ok());
        let config = result.unwrap();
        assert_eq!(config.pipeline.fps, 30);
        assert!(config.devices.is_empty());
    }

    #[test]
    fn ensure_config_dir_creates_directory() {
        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("subdir").join("config.yaml");

        let result = ensure_config_dir(&config_path);
        assert!(result.is_ok());
        assert!(config_path.parent().unwrap().exists());
    }

    #[test]
    fn ensure_config_dir_existing_is_ok() {
        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");

        let result = ensure_config_dir(&config_path);
        assert!(result.is_ok());
    }
}
