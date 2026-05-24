use serde::{Deserialize, Serialize};
use std::path::PathBuf;

// ============================================================
// Capture Format Negotiation Types (Story 9.1)
// ============================================================

/// Preferred video capture format for a device.
///
/// Ordered by preference: NV12 (lowest CPU, hardware-accelerated) >
/// YUYV (uncompressed, moderate CPU) > MJPG (compressed, decode overhead).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureFormat {
    /// NV12 — semi-planar YUV 4:2:0. Lowest CPU overhead, best for
    /// hardware-accelerated capture cards like the Elgato HD60 X.
    #[default]
    NV12,
    /// YUYV — packed YUV 4:2:2. Moderate CPU overhead, widely supported.
    YUYV,
    /// MJPG — Motion JPEG compressed. Requires CPU decode but lowest
    /// USB bandwidth. Fallback when NV12/YUYV aren't available.
    MJPG,
}

impl std::str::FromStr for CaptureFormat {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "nv12" => Ok(CaptureFormat::NV12),
            "yuyv" | "yuy2" => Ok(CaptureFormat::YUYV),
            "mjpeg" | "mjpg" => Ok(CaptureFormat::MJPG),
            _ => Err(format!(
                "Unknown capture format: {}. Use nv12, yuyv, or mjpeg.",
                s
            )),
        }
    }
}

impl serde::Serialize for CaptureFormat {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let name = match self {
            CaptureFormat::NV12 => "nv12",
            CaptureFormat::YUYV => "yuyv",
            CaptureFormat::MJPG => "mjpeg",
        };
        serializer.serialize_str(name)
    }
}

impl<'de> serde::Deserialize<'de> for CaptureFormat {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// Target resolution specification in "WxH" format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetResolution {
    pub width: u32,
    pub height: u32,
}

impl std::str::FromStr for TargetResolution {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = s.split('x').collect();
        if parts.len() != 2 {
            return Err(format!(
                "Invalid resolution format '{}'. Expected 'WxH' (e.g., '1920x1080')",
                s
            ));
        }
        let width = parts[0].parse::<u32>().map_err(|_| {
            format!("Invalid width in resolution '{}': '{}'", s, parts[0])
        })?;
        let height = parts[1].parse::<u32>().map_err(|_| {
            format!("Invalid height in resolution '{}': '{}'", s, parts[1])
        })?;
        if width == 0 || height == 0 {
            return Err(format!("Resolution cannot have zero dimensions: {}", s));
        }
        Ok(TargetResolution { width, height })
    }
}

impl serde::Serialize for TargetResolution {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&format!("{}x{}", self.width, self.height))
    }
}

impl<'de> serde::Deserialize<'de> for TargetResolution {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum ResolutionInput {
            /// String format: "2560x1440"
            StringFormat(String),
            /// Map format: { width: 2560, height: 1440 }
            MapFormat { width: u32, height: u32 },
        }

        match ResolutionInput::deserialize(deserializer)? {
            ResolutionInput::StringFormat(s) => s.parse().map_err(serde::de::Error::custom),
            ResolutionInput::MapFormat { width, height } => {
                if width == 0 || height == 0 {
                    return Err(serde::de::Error::custom(
                        "width and height must be greater than 0",
                    ));
                }
                Ok(TargetResolution { width, height })
            }
        }
    }
}

/// Target specification for capture negotiation.
#[derive(Debug, Clone, Copy)]
pub struct TargetSpec {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl From<TargetResolution> for TargetSpec {
    fn from(res: TargetResolution) -> Self {
        TargetSpec {
            width: res.width,
            height: res.height,
            fps: 60, // default fps
        }
    }
}

// ============================================================
// YUV Color Range (unchanged)
// ============================================================

/// YUV color range for GPU shader conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum YuvColorRange {
    /// Full-range (0-255): no conversion needed.
    #[default]
    Full,
    /// Limited-range (Y: 16-235, UV: 16-240):
    /// shader applies limited→full remapping.
    Limited,
}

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
pub fn ensure_config_dir(path: &std::path::Path) -> Result<(), std::io::Error> {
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

/// V4L2 hardware control overrides for a capture device.
/// Values are in the device's native range (typically 0-255 for Elgato).
/// Set to `None` to skip that control.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct V4l2Controls {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brightness: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contrast: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saturation: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hue: Option<i32>,
}



/// Single device entry in the YAML config.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigDevice {
    pub name: String,
    pub by_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_node: Option<String>,
    /// YUV color range for this capture device.
    /// `full` (default): device sends full-range YUV (0-255).
    /// `limited`: device sends limited-range BT.709 (Y: 16-235, UV: 16-240).
    #[serde(default)]
    pub yuv_color_range: YuvColorRange,
    /// Brightness offset applied to the YUV→RGB conversion, in range [-1.0, 1.0].
    /// Negative values darken, positive values brighten. Defaults to 0.0 (no change).
    /// Useful for fine-tuning output brightness to match reference software like OBS.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brightness_offset: Option<f32>,
    /// Contrast multiplier applied to the YUV→RGB conversion, in range [0.0, 4.0].
    /// 1.0 = no change, > 1.0 = more contrast, < 1.0 = less contrast. Defaults to 1.0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contrast: Option<f32>,
    /// Preferred capture format. Defaults to NV12.
    /// Falls back to YUYV or MJPG if the device doesn't support it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_format: Option<CaptureFormat>,
    /// Target resolution in "WxH" format (e.g., "2560x1440").
    /// Defaults to 1920×1080 if not specified.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_resolution: Option<TargetResolution>,
    /// Target frames per second. Defaults to 60 if not specified.
    /// Valid range: [1, 120].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_fps: Option<u32>,
    /// Enable audio capture for this device.
    /// Audio is captured from the card's ALSA audio interface and
    /// played back through the system default output device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_enabled: Option<bool>,
    /// ALSA device name for audio capture from this card (e.g., "hw:3,0").
    /// Auto-detected if omitted — matches the video device's ALSA sibling.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_input_device: Option<String>,
    /// V4L2 hardware control overrides. Applied to the capture device
    /// before streaming starts. Values are in the device's native range
    /// (typically 0-255 for Elgato devices). Set to `null` to skip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controls: Option<V4l2Controls>,
}

impl ConfigDevice {
    /// Build a default config device from just the by_id path.
    /// All capture-specific fields use sensible defaults.
    pub fn with_defaults(name: &str, by_id: &str) -> Self {
        Self {
            name: name.to_string(),
            by_id: by_id.to_string(),
            video_node: None,
            yuv_color_range: YuvColorRange::default(),
            brightness_offset: None,
            contrast: None,
            preferred_format: Some(CaptureFormat::NV12),
            target_resolution: Some(TargetResolution {
                width: 1920,
                height: 1080,
            }),
            target_fps: Some(60),
            audio_enabled: None,
            audio_input_device: None,
            controls: None,
        }
    }

    /// Convert this config device into a TargetSpec for format negotiation.
    pub fn to_target_spec(&self) -> TargetSpec {
        let res = self
            .target_resolution
            .unwrap_or(TargetResolution { width: 1920, height: 1080 });
        let fps = self.target_fps.unwrap_or(60);
        TargetSpec {
            width: res.width,
            height: res.height,
            fps,
        }
    }

    /// Get the preferred format for negotiation.
    pub fn preferred_format(&self) -> CaptureFormat {
        self.preferred_format.unwrap_or(CaptureFormat::NV12)
    }

    /// Whether audio capture is enabled for this device.
    /// Defaults to true if not specified (audio enabled by default).
    pub fn is_audio_enabled(&self) -> bool {
        self.audio_enabled.unwrap_or(true)
    }

    /// Get the ALSA device name for audio capture from this card.
    pub fn audio_input_device(&self) -> Option<&str> {
        self.audio_input_device.as_deref()
    }
}

// ============================================================
// Unified Application Config (Story 5.1)
// ============================================================
///
/// # Type Duplication Note
///
/// `WindowConfig`, `InputConfig` (and sub-types), `PipelineConfig`, and
/// `MonitorConfig` are defined here in `device_manager::config` AND in their
/// home crates (`windowing::config`, `core_pipeline::config`).
///
/// This duplication is intentional to avoid circular dependencies:
/// `device_manager` is a dependency of `windowing`, so `windowing` cannot
/// depend back on `device_manager`. By defining YAML-serializable copies
/// here, we can deserialize the unified config without circular imports.
///
/// The home-crate types are the source of truth. The `From<>` impls convert
/// from the YAML types to the runtime types. If a home-crate type changes,
/// its YAML counterpart here must be updated to match.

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
#[serde(default, deny_unknown_fields)]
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

/// Application state — persisted across restarts.
///
/// Stored in a separate file (`state.yaml`) from the main config
/// to avoid mixing user-editable config with auto-written state.
///
/// # Thread Safety
///
/// This type is `Copy` and `Clone` for easy passing between threads.
/// The `State` struct contains no interior mutability — all mutation
/// happens through `save_state()` / `load_state()` I/O functions.
#[derive(Debug, Copy, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    /// The last active feed index (0-based).
    /// `None` means no previous state (first run).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_feed: Option<usize>,
}

/// Audio configuration — re-exported from core_pipeline crate.
///
/// We define a local copy here for YAML deserialization purposes
/// to avoid circular dependencies. The core_pipeline crate's AudioConfig
/// is used at runtime when the `audio` feature is enabled.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    /// Enable or disable all audio capture and playback.
    #[serde(default = "default_audio_enabled")]
    pub enabled: bool,

    /// Target sample rate in Hz. Most capture cards output 48kHz.
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,

    /// Number of audio channels (1 = mono, 2 = stereo).
    #[serde(default = "default_channels")]
    pub channels: u16,

    /// Target capture latency in milliseconds.
    #[serde(default = "default_capture_latency_ms")]
    pub capture_latency_ms: u32,

    /// ALSA device name for playback output. `None` = system default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_device: Option<String>,

    /// Per-device audio settings, keyed by device name.
    #[serde(default)]
    pub per_device: std::collections::HashMap<String, DeviceAudioSettings>,
}

fn default_audio_enabled() -> bool {
    true
}
fn default_sample_rate() -> u32 {
    48_000
}
fn default_channels() -> u16 {
    2
}
fn default_capture_latency_ms() -> u32 {
    // Synced with core_pipeline::audio::default_capture_latency_ms() to prevent
    // the YAML config from silently overriding the safer default.
    20
}

impl AudioConfig {
    /// Validate the audio configuration values are within acceptable bounds.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        if !(2..=100).contains(&self.capture_latency_ms) {
            errors.push(format!(
                "capture_latency_ms must be in [2, 100], got {}",
                self.capture_latency_ms
            ));
        }

        if self.sample_rate < 8_000 || self.sample_rate > 192_000 {
            errors.push(format!(
                "sample_rate must be in [8000, 192000], got {}",
                self.sample_rate
            ));
        }

        if self.channels < 1 || self.channels > 8 {
            errors.push(format!(
                "channels must be in [1, 8], got {}",
                self.channels
            ));
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

/// Per-device audio settings in the unified config.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceAudioSettings {
    /// Enable audio capture for this device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_enabled: Option<bool>,

    /// ALSA device name for audio capture (e.g., "hw:3,0").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_input_device: Option<String>,

    /// Override sample rate for this device (Hz).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
}

/// Unified application configuration that aggregates all config sections.
///
/// This is the root config type loaded from `~/.config/project-x/config.yaml`.
/// It contains device mappings, window settings, input configuration,
/// pipeline parameters, and monitor settings.
///
/// # Schema Validation
///
/// Uses `#[serde(deny_unknown_fields)]` to reject typos in YAML keys.
/// Unknown fields cause a parse error at startup, preventing silent failures.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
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

    /// Audio capture and playback configuration (Story 10.2).
    #[serde(default)]
    pub audio: AudioConfig,

    /// Device monitor polling settings.
    #[serde(default)]
    pub monitor: MonitorConfig,

    /// Application state (persisted across restarts).
    ///
    /// **Note:** This field is NOT written to `config.yaml` by the application.
    /// State is stored separately in `state.yaml` via [`save_state`] to avoid
    /// mixing user edits with auto-written state. This field exists only as a
    /// type placeholder for compatibility — it will always be `None` after
    /// deserialization from a standard config file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,
}

/// Window configuration — re-exported from windowing crate.
///
/// We define a local copy here for YAML deserialization purposes
/// to avoid circular dependencies. The windowing crate's WindowConfig
/// is used at runtime.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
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
#[serde(default, deny_unknown_fields)]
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
#[serde(default, deny_unknown_fields)]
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
// State Persistence (Story 5.2)
// ============================================================

/// Default path for the state file.
pub const DEFAULT_STATE_PATH: &str = "~/.config/project-x/state.yaml";

/// Get the default state file path.
pub fn default_state_path() -> PathBuf {
    default_config_dir().join("state.yaml")
}

/// Load the last active feed from the state file.
///
/// # Arguments
///
/// * `path` — Path to the state file (supports `~` for home directory).
///
/// # Returns
///
/// * `Some(usize)` — The last active feed index.
/// * `None` — No state file exists or it is empty/invalid.
///
/// # Error Handling
///
/// All errors are non-fatal. Missing files, malformed YAML, and out-of-range
/// feed indices all return `None`, causing the caller to default to feed 0.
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
///
/// Uses a simple direct write. For production use where atomicity is
/// critical, consider wrapping this in a file-locking mechanism.
///
/// # Arguments
///
/// * `path` — Path to the state file (supports `~` for home directory).
/// * `active_feed` — The feed index to save.
///
/// # Returns
///
/// * `Ok(())` — State saved successfully.
/// * `Err(ConfigError)` — Error during save (file not writable, I/O error, etc.).
pub fn save_state(path: &str, active_feed: usize) -> Result<(), ConfigError> {
    let resolved = resolve_config_path(path);

    // Ensure parent directory exists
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
        let yaml = serde_yaml_ng::to_string(&config).unwrap();
        let deserialized: MonitorConfig = serde_yaml_ng::from_str(&yaml).unwrap();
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
        let yaml = serde_yaml_ng::to_string(&config).unwrap();
        let deserialized: WindowConfig = serde_yaml_ng::from_str(&yaml).unwrap();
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
        let config: InputConfig = serde_yaml_ng::from_str(yaml).unwrap();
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
        let config: TestConfig = serde_yaml_ng::from_str(yaml).unwrap();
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
        let config: AppConfig = serde_yaml_ng::from_str(yaml).unwrap();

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
        let config: AppConfig = serde_yaml_ng::from_str(yaml).unwrap();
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

    // ============================================================
    // deny_unknown_fields tests (HIGH-1 fix verification)
    // ============================================================

    #[test]
    fn app_config_rejects_unknown_fields() {
        let yaml = r#"
devices: []
windwow:
  width: 1920
"#;
        // "windwow" is a typo of "window" — should be rejected
        let result: Result<AppConfig, _> = serde_yaml_ng::from_str(yaml);
        assert!(result.is_err(), "Expected parse error for unknown field 'windwow'");
    }

    #[test]
    fn app_config_accepts_valid_fields() {
        let yaml = r#"
devices: []
window:
  width: 1920
"#;
        let result: Result<AppConfig, _> = serde_yaml_ng::from_str(yaml);
        assert!(result.is_ok(), "Expected valid config to parse successfully");
        let config = result.unwrap();
        assert_eq!(config.window.width, 1920);
    }

    #[test]
    fn app_config_rejects_unknown_nested_field() {
        let yaml = r#"
devices: []
window:
  width: 1920
  titl: "Test"
"#;
        // "titl" is a typo of "title" — should be rejected
        let result: Result<AppConfig, _> = serde_yaml_ng::from_str(yaml);
        assert!(result.is_err(), "Expected parse error for unknown field 'titl'");
    }

    // ============================================================
    // ============================================================

    #[test]
    fn state_default_is_empty() {
        let state = State::default();
        assert_eq!(state.active_feed, None);
    }

    #[test]
    fn state_serde_roundtrip() {
        let state = State { active_feed: Some(3) };
        let yaml = serde_yaml_ng::to_string(&state).unwrap();
        assert!(yaml.contains("active_feed: 3"));
        let deserialized: State = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(deserialized.active_feed, Some(3));
    }

    #[test]
    fn state_serde_serializes_none_as_absent() {
        let state = State { active_feed: None };
        let yaml = serde_yaml_ng::to_string(&state).unwrap();
        // skip_serializing_if should omit the field entirely
        assert!(!yaml.contains("active_feed"));
    }

    #[test]
    fn save_and_load_state_roundtrip() {
        let temp = TempDir::new().unwrap();
        let state_path = temp.path().join("state.yaml");
        let path = state_path.to_str().unwrap();

        // Save state
        let result = save_state(path, 5);
        assert!(result.is_ok());

        // Verify file exists
        assert!(state_path.exists());

        // Load state
        let loaded = load_state(path);
        assert_eq!(loaded, Some(5));
    }

    #[test]
    fn load_state_missing_file_returns_none() {
        let result = load_state("/nonexistent/path/state.yaml");
        assert_eq!(result, None);
    }

    #[test]
    fn load_state_malformed_file_returns_none() {
        let temp = TempDir::new().unwrap();
        let state_path = temp.path().join("state.yaml");
        let mut file = std::fs::File::create(&state_path).unwrap();
        use std::io::Write;
        writeln!(file, "not: valid: yaml: {{broken}}").unwrap();
        drop(file);

        let result = load_state(state_path.to_str().unwrap());
        assert_eq!(result, None);
    }

    #[test]
    fn load_state_empty_file_returns_none() {
        let temp = TempDir::new().unwrap();
        let state_path = temp.path().join("state.yaml");
        std::fs::write(&state_path, "").unwrap();

        let result = load_state(state_path.to_str().unwrap());
        assert_eq!(result, None);
    }

    #[test]
    fn save_state_creates_parent_directory() {
        let temp = TempDir::new().unwrap();
        let state_path = temp.path().join("subdir").join("state.yaml");
        let path = state_path.to_str().unwrap();

        let result = save_state(path, 2);
        assert!(result.is_ok());
        assert!(state_path.exists());
    }

    #[test]
    fn save_state_overwrites_existing() {
        let temp = TempDir::new().unwrap();
        let state_path = temp.path().join("state.yaml");
        let path = state_path.to_str().unwrap();

        // Save first state
        save_state(path, 1).unwrap();
        assert_eq!(load_state(path), Some(1));

        // Save second state — should overwrite
        save_state(path, 2).unwrap();
        assert_eq!(load_state(path), Some(2));
    }

    #[test]
    fn state_with_feed_zero() {
        let temp = TempDir::new().unwrap();
        let state_path = temp.path().join("state.yaml");
        let path = state_path.to_str().unwrap();

        save_state(path, 0).unwrap();
        let loaded = load_state(path);
        assert_eq!(loaded, Some(0));
    }

    #[test]
    fn state_with_large_feed_index() {
        let temp = TempDir::new().unwrap();
        let state_path = temp.path().join("state.yaml");
        let path = state_path.to_str().unwrap();

        save_state(path, 999).unwrap();
        let loaded = load_state(path);
        assert_eq!(loaded, Some(999));
    }
}

// ============================================================
// Story 9.1: Per-Device Config Schema Update Tests
// ============================================================

#[cfg(test)]
mod story_9_1_tests {
    use super::*;

    // ---- CaptureFormat tests ----

    #[test]
    fn test_capture_format_serde_roundtrip() {
        let fmt = CaptureFormat::NV12;
        let yaml = serde_yaml_ng::to_string(&fmt).unwrap();
        assert_eq!(yaml.trim(), "nv12");
        let deserialized: CaptureFormat = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(deserialized, CaptureFormat::NV12);
    }

    #[test]
    fn test_capture_format_aliases() {
        // yuy2 -> YUYV
        let yaml_yuyv = "yuyv";
        let result: CaptureFormat = serde_yaml_ng::from_str(yaml_yuyv).unwrap();
        assert_eq!(result, CaptureFormat::YUYV);

        // yuy2 alias
        let yaml_yuy2 = "yuy2";
        let result: CaptureFormat = serde_yaml_ng::from_str(yaml_yuy2).unwrap();
        assert_eq!(result, CaptureFormat::YUYV);

        // mjpeg -> MJPG
        let yaml_mjpeg = "mjpeg";
        let result: CaptureFormat = serde_yaml_ng::from_str(yaml_mjpeg).unwrap();
        assert_eq!(result, CaptureFormat::MJPG);

        // mjpg alias
        let yaml_mjpg = "mjpg";
        let result: CaptureFormat = serde_yaml_ng::from_str(yaml_mjpg).unwrap();
        assert_eq!(result, CaptureFormat::MJPG);
    }

    #[test]
    fn test_capture_format_unknown_error() {
        let result: Result<CaptureFormat, _> = serde_yaml_ng::from_str("h264");
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.to_string().contains("Unknown capture format"));
    }

    #[test]
    fn test_capture_format_default_is_nv12() {
        let default_fmt = CaptureFormat::default();
        assert_eq!(default_fmt, CaptureFormat::NV12);
    }

    // ---- TargetResolution tests ----

    #[test]
    fn test_target_resolution_parse_valid() {
        let res: TargetResolution = "1920x1080".parse().unwrap();
        assert_eq!(res.width, 1920);
        assert_eq!(res.height, 1080);

        let res: TargetResolution = "2560x1440".parse().unwrap();
        assert_eq!(res.width, 2560);
        assert_eq!(res.height, 1440);

        let res: TargetResolution = "3840x2160".parse().unwrap();
        assert_eq!(res.width, 3840);
        assert_eq!(res.height, 2160);
    }

    #[test]
    fn test_target_resolution_parse_invalid() {
        // Missing height (empty string after x)
        let result: Result<TargetResolution, _> = "1920x".parse();
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Invalid height"));

        // Non-numeric
        let result: Result<TargetResolution, _> = "abc".parse();
        assert!(result.is_err());

        // Zero dimensions
        let result: Result<TargetResolution, _> = "0x0".parse();
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("zero dimensions"));

        let result: Result<TargetResolution, _> = "1920x0".parse();
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("zero dimensions"));
    }

    #[test]
    fn test_target_resolution_serializes_back() {
        let res = TargetResolution { width: 1920, height: 1080 };
        let yaml = serde_yaml_ng::to_string(&res).unwrap();
        assert_eq!(yaml.trim(), "1920x1080");
    }

    // ---- ConfigDevice tests ----

    #[test]
    fn test_config_device_defaults() {
        let device = ConfigDevice::with_defaults("Test Card", "/dev/v4l/by-id/test");
        assert_eq!(device.name, "Test Card");
        assert_eq!(
            device.by_id,
            "/dev/v4l/by-id/test"
        );
        assert!(device.video_node.is_none());
        assert_eq!(device.preferred_format, Some(CaptureFormat::NV12));
        assert_eq!(
            device.target_resolution,
            Some(TargetResolution {
                width: 1920,
                height: 1080
            })
        );
        assert_eq!(device.target_fps, Some(60));
    }

    #[test]
    fn test_config_device_to_target_spec_with_overrides() {
        let device = ConfigDevice {
            name: "Test".to_string(),
            by_id: "/dev/v4l/by-id/test".to_string(),
            video_node: None,
            yuv_color_range: YuvColorRange::default(),
            brightness_offset: None,
            contrast: None,
            preferred_format: Some(CaptureFormat::MJPG),
            target_resolution: Some(TargetResolution {
                width: 2560,
                height: 1440,
            }),
            target_fps: Some(30),
        };
        let spec = device.to_target_spec();
        assert_eq!(spec.width, 2560);
        assert_eq!(spec.height, 1440);
        assert_eq!(spec.fps, 30);
    }

    #[test]
    fn test_config_device_to_target_spec_with_defaults() {
        let device = ConfigDevice {
            name: "Test".to_string(),
            by_id: "/dev/v4l/by-id/test".to_string(),
            video_node: None,
            yuv_color_range: YuvColorRange::default(),
            brightness_offset: None,
            contrast: None,
            preferred_format: None,
            target_resolution: None,
            target_fps: None,
        };
        let spec = device.to_target_spec();
        assert_eq!(spec.width, 1920);
        assert_eq!(spec.height, 1080);
        assert_eq!(spec.fps, 60);
    }

    #[test]
    fn test_config_device_preferred_format_defaults() {
        let device = ConfigDevice {
            name: "Test".to_string(),
            by_id: "/dev/v4l/by-id/test".to_string(),
            video_node: None,
            yuv_color_range: YuvColorRange::default(),
            brightness_offset: None,
            contrast: None,
            preferred_format: None,
            target_resolution: None,
            target_fps: None,
        };
        assert_eq!(device.preferred_format(), CaptureFormat::NV12);
    }

    #[test]
    fn test_config_device_yaml_partial_fields() {
        let yaml = r#"
name: "Test Device"
by_id: "/dev/v4l/by-id/test"
target_resolution: "2560x1440"
target_fps: 30
"#;
        let device: ConfigDevice = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(device.name, "Test Device");
        assert_eq!(
            device.target_resolution,
            Some(TargetResolution {
                width: 2560,
                height: 1440
            })
        );
        assert_eq!(device.target_fps, Some(30));
        // Defaults should apply
        assert_eq!(device.preferred_format, None);
        assert_eq!(device.yuv_color_range, YuvColorRange::default());
    }

    #[test]
    fn test_config_device_skip_serializing_if() {
        let device = ConfigDevice {
            name: "Test".to_string(),
            by_id: "/dev/v4l/by-id/test".to_string(),
            video_node: None,
            yuv_color_range: YuvColorRange::default(),
            brightness_offset: None,
            contrast: None,
            preferred_format: None, // at default
            target_resolution: None, // at default
            target_fps: None,        // at default
        };
        let yaml = serde_yaml_ng::to_string(&device).unwrap();
        // Optional fields at default should be omitted
        assert!(!yaml.contains("preferred_format"));
        assert!(!yaml.contains("target_resolution"));
        assert!(!yaml.contains("target_fps"));
    }

    #[test]
    fn test_config_device_yaml_with_all_new_fields() {
        let yaml = r#"
name: "Elgato HD60 X"
by_id: "/dev/v4l/by-id/usb-Elgato_HD60X-video-index0"
yuv_color_range: limited
preferred_format: nv12
target_resolution: "2560x1440"
target_fps: 60
"#;
        let device: ConfigDevice = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(device.name, "Elgato HD60 X");
        assert_eq!(device.preferred_format, Some(CaptureFormat::NV12));
        assert_eq!(
            device.target_resolution,
            Some(TargetResolution {
                width: 2560,
                height: 1440
            })
        );
        assert_eq!(device.target_fps, Some(60));
        assert_eq!(device.yuv_color_range, YuvColorRange::Limited);
    }

    #[test]
    fn test_backward_compatible_config_parsing() {
        // Existing YAML without new fields should parse successfully
        let yaml = r#"
name: "Legacy Device"
by_id: "/dev/v4l/by-id/usb-Legacy_video-index0"
video_node: "/dev/video1"
yuv_color_range: full
"#;
        let device: ConfigDevice = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(device.name, "Legacy Device");
        assert_eq!(device.video_node, Some("/dev/video1".to_string()));
        // New fields should be None (using defaults)
        assert!(device.preferred_format.is_none());
        assert!(device.target_resolution.is_none());
        assert!(device.target_fps.is_none());
    }

    #[test]
    fn test_target_spec_from_target_resolution() {
        let res = TargetResolution {
            width: 3840,
            height: 2160,
        };
        let spec: TargetSpec = res.into();
        assert_eq!(spec.width, 3840);
        assert_eq!(spec.height, 2160);
        assert_eq!(spec.fps, 60); // default fps from conversion
    }

    #[test]
    fn test_capture_format_all_values() {
        // NV12
        let nv12_yaml = "nv12";
        let nv12: CaptureFormat = serde_yaml_ng::from_str(nv12_yaml).unwrap();
        assert_eq!(nv12, CaptureFormat::NV12);

        // YUYV
        let yuyv_yaml = "yuyv";
        let yuyv: CaptureFormat = serde_yaml_ng::from_str(yuyv_yaml).unwrap();
        assert_eq!(yuyv, CaptureFormat::YUYV);

        // MJPG
        let mjpeg_yaml = "mjpeg";
        let mjpeg: CaptureFormat = serde_yaml_ng::from_str(mjpeg_yaml).unwrap();
        assert_eq!(mjpeg, CaptureFormat::MJPG);
    }
}
