//! # Project X Configuration Types
//!
//! Canonical definitions for all configuration types used across the Project X workspace.
//! Each crate re-exports the types it needs rather than defining local copies.

use serde::{Deserialize, Serialize};

// ============================================================
// CaptureFormat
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

// ============================================================
// TargetResolution
// ============================================================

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
            StringFormat(String),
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
            fps: 60,
        }
    }
}

// ============================================================
// YuvColorRange
// ============================================================

/// YUV color range for GPU shader conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum YuvColorRange {
    /// Full-range (0-255): no conversion needed.
    #[default]
    Full,
    /// Limited-range (Y: 16-235, UV: 16-240).
    Limited,
}

/// BT.601 / BT.709 YUV→RGB matrix selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum YuvColorMatrix {
    /// ITU-R BT.601 — for SD video (480i/576i). The "classic" standard.
    #[default]
    Bt601,
    /// ITU-R BT.709 — for HD video (720p/1080i/p). Modern standard.
    Bt709,
}

/// Per-pixel range detection metadata from runtime analysis of frame data.
/// Set during first-frame analysis; shader uses these values to choose conversion path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YuvConversionParams {
    /// Whether the source YUV data is full-range (0-255) or limited-range (16-235/16-240).
    pub range: YuvColorRange,
    /// YUV→RGB color matrix coefficients.
    pub matrix: YuvColorMatrix,
}

// ============================================================
// ConfigFile
// ============================================================

/// YAML configuration file schema (legacy — device-only).
#[derive(Debug, Serialize, Deserialize)]
pub struct ConfigFile {
    pub devices: Vec<ConfigDevice>,
}

// ============================================================
// V4l2Controls
// ============================================================

/// V4L2 hardware control overrides for a capture device.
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

// ============================================================
// ConfigDevice
// ============================================================

/// Single device entry in the YAML config.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigDevice {
    pub name: String,
    /// V4L2 stable device path from /dev/v4l/by-id/ (empty for gamestream devices).
    #[serde(default)]
    pub by_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_node: Option<String>,
    #[serde(default)]
    pub yuv_color_range: YuvColorRange,
    /// YUV→RGB conversion matrix. BT.601 (SD) vs BT.709 (HD).
    /// Default: auto-detected from resolution — BT.709 for ≥1280p, BT.601 otherwise.
    #[serde(default)]
    pub yuv_color_matrix: YuvColorMatrix,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brightness_offset: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contrast: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_format: Option<CaptureFormat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_resolution: Option<TargetResolution>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_fps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_input_device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controls: Option<V4l2Controls>,
    /// KVM configuration for this target device (optional — missing block means see-only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kvm: Option<KvmConfig>,
    /// GameStream network feed config (optional). Exactly one of `by_id` or
    /// `gamestream` must be present — enforced in `device_manager::load_config`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gamestream: Option<GameStreamConfig>,
}

impl ConfigDevice {
    pub fn with_defaults(name: &str, by_id: &str) -> Self {
        Self {
            name: name.to_string(),
            by_id: by_id.to_string(),
            video_node: None,
            yuv_color_range: YuvColorRange::default(),
            yuv_color_matrix: YuvColorMatrix::default(),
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
            kvm: None,
            gamestream: None,
        }
    }

    pub fn to_target_spec(&self) -> TargetSpec {
        let res = self.target_resolution.unwrap_or(TargetResolution {
            width: 1920,
            height: 1080,
        });
        let fps = self.target_fps.unwrap_or(60);
        TargetSpec {
            width: res.width,
            height: res.height,
            fps,
        }
    }

    pub fn preferred_format(&self) -> CaptureFormat {
        self.preferred_format.unwrap_or(CaptureFormat::NV12)
    }

    pub fn is_audio_enabled(&self) -> bool {
        self.audio_enabled.unwrap_or(true)
    }

    pub fn audio_input_device(&self) -> Option<&str> {
        self.audio_input_device.as_deref()
    }
}

// ============================================================
// PipelineConfig
// ============================================================

/// Configuration for the video capture pipeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PipelineConfig {
    #[serde(default = "default_fps")]
    pub fps: u32,
    #[serde(default = "default_buffer_count")]
    pub buffer_count: u32,
    #[serde(default = "default_latency_target_ms")]
    pub latency_target_ms: u32,
}

fn default_fps() -> u32 { 60 }
fn default_buffer_count() -> u32 { 4 }
fn default_latency_target_ms() -> u32 { 15 }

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
            errors.push(format!("fps must be in [1, 120], got {}", self.fps));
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

// ============================================================
// AudioConfig
// ============================================================

/// Audio configuration for capture and playback.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    #[serde(default = "default_audio_enabled")]
    pub enabled: bool,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_channels")]
    pub channels: u16,
    #[serde(default = "default_capture_latency_ms")]
    pub capture_latency_ms: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_device: Option<String>,
    #[serde(default)]
    pub per_device: std::collections::HashMap<String, DeviceAudioSettings>,
}

fn default_audio_enabled() -> bool { true }
fn default_sample_rate() -> u32 { 48_000 }
fn default_channels() -> u16 { 2 }
fn default_capture_latency_ms() -> u32 { 20 }

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            enabled: default_audio_enabled(),
            sample_rate: default_sample_rate(),
            channels: default_channels(),
            capture_latency_ms: default_capture_latency_ms(),
            output_device: None,
            per_device: std::collections::HashMap::new(),
        }
    }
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

// ============================================================
// DeviceAudioSettings
// ============================================================

/// Per-device audio settings in the unified config.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceAudioSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_input_device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
}

// ============================================================
// MonitorConfig
// ============================================================

/// Device monitor polling configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MonitorConfig {
    #[serde(default = "default_poll_interval_ms")]
    pub poll_interval_ms: u64,
}

fn default_poll_interval_ms() -> u64 { 1000 }

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            poll_interval_ms: default_poll_interval_ms(),
        }
    }
}

// ============================================================
// State
// ============================================================

/// Persisted application state.
#[derive(Debug, Copy, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_feed: Option<usize>,
}

// ============================================================
// WindowConfig
// ============================================================

/// Configuration for creating a window.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindowConfig {
    #[serde(default)]
    pub title: String,
    #[serde(default = "default_window_width")]
    pub width: u32,
    #[serde(default = "default_window_height")]
    pub height: u32,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub monitor_index: Option<u32>,
    #[serde(default = "default_decorationless")]
    pub decorationless: bool,
    #[serde(default)]
    pub transparent: bool,
    #[serde(default)]
    pub resizable: bool,
    /// Directory for screenshot output. Defaults to `/tmp` if not set.
    /// Screenshots are saved as `project-x-screenshot-{timestamp}.png` in this directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshot_directory: Option<String>,
}

fn default_window_width() -> u32 { 1920 }
fn default_window_height() -> u32 { 1080 }
fn default_decorationless() -> bool { true }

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
            screenshot_directory: None,
        }
    }
}

// ============================================================
// MonitorInfo
// ============================================================

/// Information about an available display monitor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub name: String,
    pub width_px: u32,
    pub height_px: u32,
    pub x: i32,
    pub y: i32,
    pub scale_factor: f64,
    pub is_primary: bool,
}

impl MonitorInfo {
    pub fn backend_name() -> &'static str {
        #[cfg(target_os = "linux")]
        {
            if std::env::var("WAYLAND_DISPLAY").is_ok() {
                "wayland"
            } else if std::env::var("DISPLAY").is_ok() {
                "x11"
            } else {
                "headless"
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            "native"
        }
    }
    pub fn is_wayland() -> bool { Self::backend_name() == "wayland" }
    pub fn is_x11() -> bool { Self::backend_name() == "x11" }
}

// ============================================================
// Edge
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

impl Default for Edge {
    fn default() -> Self {
        Edge::Top
    }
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

// ============================================================
// NumericKeyConfig
// ============================================================

/// Configuration for numeric key feed switching.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NumericKeyConfig {
    #[serde(default = "default_bool_true")]
    pub enabled: bool,
    #[serde(default)]
    pub mapping: std::collections::HashMap<String, usize>,
}

fn default_bool_true() -> bool { true }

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

// ============================================================
// CyclingConfig
// ============================================================

/// Configuration for keyboard cycling commands.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CyclingConfig {
    #[serde(default = "default_bool_true")]
    pub enabled: bool,
    #[serde(default = "default_next_key")]
    pub next_key: String,
    #[serde(default = "default_prev_key")]
    pub prev_key: String,
}

fn default_next_key() -> String { "Tab".to_string() }
fn default_prev_key() -> String { "Shift+Tab".to_string() }

impl Default for CyclingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            next_key: default_next_key(),
            prev_key: default_prev_key(),
        }
    }
}

// ============================================================
// EdgeDetectionConfig
// ============================================================

/// Configuration for mouse edge detection.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EdgeDetectionConfig {
    #[serde(default = "default_bool_true")]
    pub enabled: bool,
    #[serde(default = "default_edge_sensitivity")]
    pub sensitivity: u32,
    #[serde(default = "default_edges")]
    pub edges: Vec<Edge>,
    #[serde(default = "default_trigger_action")]
    pub trigger_action: String,
}

fn default_edge_sensitivity() -> u32 { 20 }
fn default_edges() -> Vec<Edge> { vec![Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] }
fn default_trigger_action() -> String { "sidebar".to_string() }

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

// ============================================================
// PulseConfig
// ============================================================

/// Configuration for the pulse confirmation indicator.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PulseConfig {
    #[serde(default = "default_bool_true")]
    pub enabled: bool,
    #[serde(default = "default_pulse_duration")]
    pub duration_ms: u64,
    #[serde(default = "default_pulse_color")]
    pub color: String,
}

fn default_pulse_duration() -> u64 { 300 }
fn default_pulse_color() -> String { "cyan".to_string() }

impl Default for PulseConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            duration_ms: default_pulse_duration(),
            color: default_pulse_color(),
        }
    }
}

// ============================================================
// InputConfig
// ============================================================

/// Complete input configuration for direct-access navigation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputConfig {
    #[serde(default)]
    pub numeric_keys: NumericKeyConfig,
    #[serde(default)]
    pub cycling: CyclingConfig,
    #[serde(default)]
    pub edge_detection: EdgeDetectionConfig,
    #[serde(default)]
    pub pulse_confirmation: PulseConfig,
    /// Key name that toggles the overlay feeds list (story 5.5). Parsed with
    /// the same syntax as `cycling.next_key` (e.g. "F2", "Shift+Tab").
    /// Defaults to "F2"; config changes need an app restart.
    #[serde(default = "default_feed_menu_key")]
    pub feed_menu_key: String,
    /// Key name that toggles the overlay apps list (stories 5.2, 5.5). Parsed
    /// with the same syntax as `cycling.next_key` (e.g. "F3", "Shift+Tab").
    /// Defaults to "F3"; config changes need an app restart.
    #[serde(default = "default_app_menu_key")]
    pub app_menu_key: String,
    /// Key name that opens the in-app settings panel (epic 8). Parsed with
    /// the same syntax as `cycling.next_key`. Defaults to "F12"; caught
    /// locally only while KVM forwarding is off. Config changes need a restart.
    #[serde(default = "default_settings_key")]
    pub settings_key: String,
    /// Show a small fading dot at the pointer position while the system cursor
    /// is hidden, so the pointer stays visible over the video picture.
    /// Defaults to true; config changes need an app restart.
    #[serde(default = "default_cursor_dot")]
    pub cursor_dot: bool,
    /// Show the pointer dot while KVM input forwarding is active (the real
    /// cursor then drives the target desktop). Defaults to true; config
    /// changes need an app restart.
    #[serde(default = "default_cursor_dot")]
    pub cursor_dot_in_kvm: bool,
}

fn default_feed_menu_key() -> String { "F2".to_string() }

fn default_app_menu_key() -> String { "F3".to_string() }

fn default_settings_key() -> String { "F12".to_string() }

fn default_cursor_dot() -> bool { true }

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            numeric_keys: NumericKeyConfig::default(),
            cycling: CyclingConfig::default(),
            edge_detection: EdgeDetectionConfig::default(),
            pulse_confirmation: PulseConfig::default(),
            feed_menu_key: default_feed_menu_key(),
            app_menu_key: default_app_menu_key(),
            settings_key: default_settings_key(),
            cursor_dot: default_cursor_dot(),
            cursor_dot_in_kvm: default_cursor_dot(),
        }
    }
}

// ============================================================
// KvmConfig
// ============================================================

/// Valid baud rates supported by CH9329 devices.
pub const KVM_VALID_BAUD_RATES: [u32; 5] = [9600, 19200, 38400, 57600, 115200];

/// KVM configuration for a single target device.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KvmConfig {
    /// Whether KVM input forwarding is enabled for this target.
    #[serde(default = "default_kvm_enabled")]
    pub enabled: bool,
    /// Serial device path for the CH9329 KVM dongle. Defaults to `/dev/ttyUSB0`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_port: Option<String>,
    /// Baud rate for the CH9329 serial connection. Default: 9600.
    #[serde(default = "default_kvm_baud_rate")]
    pub baud_rate: u32,
    /// Time window (in seconds) for the triple-Ctrl gesture detection. Default: 1.0s.
    #[serde(default = "default_kvm_toggle_window", alias = "toggle_window_sec")]
    pub toggle_window: f64,
    /// Mouse movement mode: "relative" or "absolute". Default: "relative".
    #[serde(default = "default_kvm_mode")]
    pub default_mode: String,
    /// Keyboard release delay in milliseconds (CH9329 internal parameter).
    ///
    /// Controls how long the chip waits before releasing keys after a
    /// release command. Increase if arrow keys or fast key presses are
    /// being dropped. Default: 1 ms.
    #[serde(default = "default_kvm_release_delay_ms")]
    pub keyboard_release_delay_ms: u16,
}

fn default_kvm_enabled() -> bool { false }
fn default_kvm_baud_rate() -> u32 { 9_600 }
fn default_kvm_toggle_window() -> f64 { 1.0 }
fn default_kvm_mode() -> String { "relative".to_string() }
fn default_kvm_release_delay_ms() -> u16 { 1 }

impl Default for KvmConfig {
    fn default() -> Self {
        Self {
            enabled: default_kvm_enabled(),
            serial_port: None,
            baud_rate: default_kvm_baud_rate(),
            toggle_window: default_kvm_toggle_window(),
            default_mode: default_kvm_mode(),
            keyboard_release_delay_ms: default_kvm_release_delay_ms(),
        }
    }
}

impl KvmConfig {
    /// Validate the KVM configuration values are within acceptable bounds.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        if !(0.1..=10.0).contains(&self.toggle_window) {
            errors.push(format!(
                "toggle_window must be in [0.1, 10.0] seconds, got {}",
                self.toggle_window
            ));
        }
        if !KVM_VALID_BAUD_RATES.contains(&self.baud_rate) {
            errors.push(format!(
                "baud_rate must be one of {:?}, got {}",
                KVM_VALID_BAUD_RATES, self.baud_rate
            ));
        }
        if self.default_mode != "relative" && self.default_mode != "absolute" {
            errors.push(format!(
                "default_mode must be 'relative' or 'absolute', got '{}'",
                self.default_mode
            ));
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

// ============================================================
// GameStreamConfig — GameStream network feed devices
// ============================================================

/// Video codec preference for a GameStream network feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameStreamCodec {
    /// Let the host negotiate the best available codec.
    #[default]
    Auto,
    H264,
    Hevc,
    Av1,
}

/// GameStream network feed configuration for a device.
///
/// A device with a `gamestream` block is a network feed rather than a local
/// V4L2 capture card. `device_manager::load_config` enforces that exactly one
/// of a non-empty `by_id` or a `gamestream` block is present. All fields are
/// optional — omitted fields fall back to the documented defaults below.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GameStreamConfig {
    /// Hostname or IP address of the GameStream host (required).
    #[serde(default)]
    pub host: String,
    /// HTTP base port on the host.
    #[serde(default = "default_gamestream_port")]
    pub port: u16,
    /// Default application to launch on the host.
    #[serde(default = "default_gamestream_app")]
    pub app: String,
    /// Optional menu filter/order of apps; empty means all apps from /applist.
    #[serde(default)]
    pub apps: Vec<String>,
    /// Target resolution for the network feed.
    #[serde(default = "default_gamestream_resolution")]
    pub resolution: TargetResolution,
    /// Target frame rate (validated to 1–240).
    #[serde(default = "default_gamestream_fps")]
    pub fps: u32,
    /// Target bitrate in kbps (validated to be > 0).
    #[serde(default = "default_gamestream_bitrate_kbps")]
    pub bitrate_kbps: u32,
    /// Codec preference.
    #[serde(default)]
    pub codec: GameStreamCodec,
}

fn default_gamestream_port() -> u16 {
    47989
}

fn default_gamestream_app() -> String {
    "Desktop".to_string()
}

fn default_gamestream_resolution() -> TargetResolution {
    TargetResolution {
        width: 1920,
        height: 1080,
    }
}

fn default_gamestream_fps() -> u32 {
    60
}

fn default_gamestream_bitrate_kbps() -> u32 {
    20000
}

impl Default for GameStreamConfig {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: default_gamestream_port(),
            app: default_gamestream_app(),
            apps: Vec::new(),
            resolution: default_gamestream_resolution(),
            fps: default_gamestream_fps(),
            bitrate_kbps: default_gamestream_bitrate_kbps(),
            codec: GameStreamCodec::default(),
        }
    }
}

impl GameStreamConfig {
    /// Validate the GameStream configuration values are within acceptable
    /// bounds. Returns all validation failures at once.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        if self.host.trim().is_empty() {
            errors.push("host must not be empty".to_string());
        }
        if !(1..=240).contains(&self.fps) {
            errors.push(format!("fps must be in [1, 240], got {}", self.fps));
        }
        if self.bitrate_kbps == 0 {
            errors.push(format!("bitrate_kbps must be greater than 0, got {}", self.bitrate_kbps));
        }
        // The HTTPS port is derived as `port - 5`, so the base port must leave
        // room for it.
        if self.port <= 5 {
            errors.push(format!("port must be greater than 5, got {}", self.port));
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

// ============================================================
// AppConfig
// ============================================================

/// Unified application configuration that aggregates all config sections.
///
/// This is the root config type loaded from `~/.config/project-x/config.yaml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppConfig {
    #[serde(default)]
    pub devices: Vec<ConfigDevice>,
    #[serde(default)]
    pub window: WindowConfig,
    #[serde(default)]
    pub input: InputConfig,
    #[serde(default)]
    pub pipeline: PipelineConfig,
    #[serde(default)]
    pub audio: AudioConfig,
    #[serde(default)]
    pub monitor: MonitorConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,
}

impl AppConfig {
    /// Resolve whether audio is enabled for a device, applying the full
    /// precedence chain:
    ///
    /// 1. global `audio.enabled == false` disables audio for every device;
    /// 2. otherwise the device's own `audio_enabled` (if set);
    /// 3. otherwise `audio.per_device[<name>].audio_enabled` (if set);
    /// 4. otherwise enabled.
    ///
    /// [`ConfigDevice::is_audio_enabled`] alone only sees level 2 and ignores
    /// the global switch and the per-device map; call this instead.
    pub fn audio_enabled_for(&self, device: &ConfigDevice) -> bool {
        if !self.audio.enabled {
            return false;
        }
        if let Some(en) = device.audio_enabled {
            return en;
        }
        if let Some(settings) = self.audio.per_device.get(&device.name) {
            if let Some(en) = settings.audio_enabled {
                return en;
            }
        }
        true
    }
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    // Story 5.5: list hotkeys default to F2/F3 and missing fields fall back.
    #[test]
    fn input_config_list_hotkey_defaults() {
        let input = InputConfig::default();
        assert_eq!(input.feed_menu_key, "F2");
        assert_eq!(input.app_menu_key, "F3");

        let omitted: InputConfig = serde_yaml_ng::from_str("{}").unwrap();
        assert_eq!(omitted.feed_menu_key, "F2");
        assert_eq!(omitted.app_menu_key, "F3");

        let custom: InputConfig =
            serde_yaml_ng::from_str("feed_menu_key: Shift+F6\napp_menu_key: F7\n").unwrap();
        assert_eq!(custom.feed_menu_key, "Shift+F6");
        assert_eq!(custom.app_menu_key, "F7");

        assert_eq!(input.settings_key, "F12");
        assert_eq!(omitted.settings_key, "F12");
        let custom: InputConfig = serde_yaml_ng::from_str("settings_key: Shift+F11\n").unwrap();
        assert_eq!(custom.settings_key, "Shift+F11");
    }

    // The cursor dot is on by default and can be turned off from YAML.
    #[test]
    fn input_config_cursor_dot_defaults_to_true() {
        assert!(InputConfig::default().cursor_dot);

        let omitted: InputConfig = serde_yaml_ng::from_str("{}").unwrap();
        assert!(omitted.cursor_dot);

        let custom: InputConfig = serde_yaml_ng::from_str("cursor_dot: false\n").unwrap();
        assert!(!custom.cursor_dot);

        assert!(InputConfig::default().cursor_dot_in_kvm);
        let omitted: InputConfig = serde_yaml_ng::from_str("{}").unwrap();
        assert!(omitted.cursor_dot_in_kvm);
        let custom: InputConfig = serde_yaml_ng::from_str("cursor_dot_in_kvm: false\n").unwrap();
        assert!(!custom.cursor_dot_in_kvm);
    }

    #[test]
    fn audio_config_default_uses_documented_values() {
        let audio = AudioConfig::default();
        assert!(audio.enabled);
        assert_eq!(audio.sample_rate, 48_000);
        assert_eq!(audio.channels, 2);
        assert_eq!(audio.capture_latency_ms, 20);
        assert!(audio.output_device.is_none());
        assert!(audio.per_device.is_empty());
        assert!(audio.validate().is_ok());
    }

    #[test]
    fn monitor_config_default_uses_documented_value() {
        // A zeroed poll_interval_ms would spin the monitor thread at 100% CPU.
        assert_eq!(MonitorConfig::default().poll_interval_ms, 1000);
    }

    #[test]
    fn kvm_config_default_uses_documented_values() {
        let kvm = KvmConfig::default();
        assert!(!kvm.enabled);
        assert!(kvm.serial_port.is_none());
        assert_eq!(kvm.baud_rate, 9600);
        assert_eq!(kvm.toggle_window, 1.0);
        assert_eq!(kvm.default_mode, "relative");
        assert_eq!(kvm.keyboard_release_delay_ms, 1);
        assert!(kvm.validate().is_ok());
    }

    #[test]
    fn omitted_blocks_parse_to_documented_defaults() {
        // A config that omits the `audio:` and `monitor:` blocks entirely must
        // still yield the documented defaults, not zeroed values.
        let yaml = "devices: []\n";
        let config: AppConfig = serde_yaml_ng::from_str(yaml).unwrap();
        assert!(config.audio.enabled);
        assert_eq!(config.audio.sample_rate, 48_000);
        assert_eq!(config.audio.channels, 2);
        assert_eq!(config.audio.capture_latency_ms, 20);
        assert_eq!(config.monitor.poll_interval_ms, 1000);
        assert!(config.audio.validate().is_ok());
    }

    #[test]
    fn device_audio_enabled_defaults_to_true_and_honors_explicit_values() {
        // A device with no `audio_enabled` key falls back to enabled, matching
        // the audio config default; an explicit value must win in both
        // directions. The capture-registration path relies on this.
        let device = ConfigDevice::with_defaults("Test Device", "/dev/v4l/by-id/test-video");
        assert!(device.is_audio_enabled());

        let yaml = "devices:\n  - name: \"Muted\"\n    by_id: \"/dev/v4l/by-id/muted\"\n    audio_enabled: false\n";
        let config: AppConfig = serde_yaml_ng::from_str(yaml).unwrap();
        assert!(!config.devices[0].is_audio_enabled());

        let yaml = "devices:\n  - name: \"Loud\"\n    by_id: \"/dev/v4l/by-id/loud\"\n    audio_enabled: true\n";
        let config: AppConfig = serde_yaml_ng::from_str(yaml).unwrap();
        assert!(config.devices[0].is_audio_enabled());
    }

    #[test]
    fn kvm_block_with_missing_fields_uses_documented_defaults() {
        let yaml = "devices:\n  - name: \"KVM Target\"\n    by_id: \"/dev/v4l/by-id/usb-test-video\"\n    kvm:\n      enabled: true\n";
        let config: AppConfig = serde_yaml_ng::from_str(yaml).unwrap();
        let kvm = config.devices[0].kvm.as_ref().expect("kvm block present");
        assert!(kvm.enabled);
        assert_eq!(kvm.baud_rate, 9600);
        assert_eq!(kvm.toggle_window, 1.0);
        assert_eq!(kvm.default_mode, "relative");
        assert_eq!(kvm.keyboard_release_delay_ms, 1);
        assert!(kvm.validate().is_ok());
    }

    fn device_audio_settings(en: Option<bool>) -> DeviceAudioSettings {
        DeviceAudioSettings {
            audio_enabled: en,
            audio_input_device: None,
            sample_rate: None,
        }
    }

    #[test]
    fn audio_enabled_for_global_disabled_overrides_everything() {
        let mut config = AppConfig::default();
        config.audio.enabled = false;
        // Device explicitly enables audio — global switch still wins.
        let mut device = ConfigDevice::with_defaults("Cam", "/dev/v4l/by-id/cam");
        device.audio_enabled = Some(true);
        assert!(!config.audio_enabled_for(&device));

        // per-device map also loses to the global switch.
        config.audio.per_device.insert(
            "Cam".to_string(),
            device_audio_settings(Some(true)),
        );
        assert!(!config.audio_enabled_for(&device));
    }

    #[test]
    fn audio_enabled_for_device_level_setting_wins() {
        let mut config = AppConfig::default();
        config.audio.per_device.insert(
            "Cam".to_string(),
            device_audio_settings(Some(true)),
        );

        let mut device = ConfigDevice::with_defaults("Cam", "/dev/v4l/by-id/cam");
        device.audio_enabled = Some(false);
        assert!(!config.audio_enabled_for(&device));

        device.audio_enabled = Some(true);
        assert!(config.audio_enabled_for(&device));
    }

    #[test]
    fn audio_enabled_for_per_device_map_used_when_device_level_unset() {
        let mut config = AppConfig::default();
        let mut device = ConfigDevice::with_defaults("Cam", "/dev/v4l/by-id/cam");
        device.audio_enabled = None;

        // No per-device entry at all → enabled.
        assert!(config.audio_enabled_for(&device));

        // per-device entry disables audio for this device only.
        config.audio.per_device.insert(
            "Cam".to_string(),
            device_audio_settings(Some(false)),
        );
        assert!(!config.audio_enabled_for(&device));

        // per-device entry present but audio_enabled unset → enabled.
        config
            .audio
            .per_device
            .insert("Cam".to_string(), device_audio_settings(None));
        assert!(config.audio_enabled_for(&device));

        // A different device's entry must not apply.
        config.audio.per_device.clear();
        config.audio.per_device.insert(
            "Other".to_string(),
            device_audio_settings(Some(false)),
        );
        assert!(config.audio_enabled_for(&device));
    }

    #[test]
    fn audio_enabled_for_defaults_to_enabled() {
        let config = AppConfig::default();
        let device = ConfigDevice::with_defaults("Cam", "/dev/v4l/by-id/cam");
        assert!(config.audio_enabled_for(&device));
    }

    // ---- GameStreamConfig tests (R2 schema surface) ----

    #[test]
    fn gamestream_config_defaults_are_documented_values() {
        let gs = GameStreamConfig::default();
        assert_eq!(gs.host, "");
        assert_eq!(gs.port, 47989);
        assert_eq!(gs.app, "Desktop");
        assert!(gs.apps.is_empty());
        assert_eq!(gs.resolution.width, 1920);
        assert_eq!(gs.resolution.height, 1080);
        assert_eq!(gs.fps, 60);
        assert_eq!(gs.bitrate_kbps, 20000);
        assert_eq!(gs.codec, GameStreamCodec::Auto);
        // Empty host is rejected by validate().
        assert!(gs.validate().is_err());
    }

    #[test]
    fn gamestream_config_host_only_gets_all_defaults() {
        let yaml = r#"
host: "192.168.1.50"
"#;
        let gs: GameStreamConfig = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(gs.host, "192.168.1.50");
        assert_eq!(gs.port, 47989);
        assert_eq!(gs.app, "Desktop");
        assert!(gs.apps.is_empty());
        assert_eq!(gs.resolution.width, 1920);
        assert_eq!(gs.resolution.height, 1080);
        assert_eq!(gs.fps, 60);
        assert_eq!(gs.bitrate_kbps, 20000);
        assert_eq!(gs.codec, GameStreamCodec::Auto);
        assert!(gs.validate().is_ok());
    }

    #[test]
    fn gamestream_config_full_block_parses() {
        let yaml = r#"
host: "192.168.1.50"
port: 47990
app: "Steam Big Picture"
apps: ["Desktop", "Steam Big Picture"]
resolution: "2560x1440"
fps: 120
bitrate_kbps: 50000
codec: av1
"#;
        let gs: GameStreamConfig = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(gs.host, "192.168.1.50");
        assert_eq!(gs.port, 47990);
        assert_eq!(gs.app, "Steam Big Picture");
        assert_eq!(gs.apps, vec!["Desktop", "Steam Big Picture"]);
        assert_eq!(gs.resolution.width, 2560);
        assert_eq!(gs.resolution.height, 1440);
        assert_eq!(gs.fps, 120);
        assert_eq!(gs.bitrate_kbps, 50000);
        assert_eq!(gs.codec, GameStreamCodec::Av1);
        assert!(gs.validate().is_ok());
    }

    #[test]
    fn gamestream_config_rejects_unknown_field() {
        let yaml = r#"
host: "192.168.1.50"
bogus: 1
"#;
        let result: Result<GameStreamConfig, _> = serde_yaml_ng::from_str(yaml);
        assert!(result.is_err());
    }

    #[test]
    fn gamestream_config_validate_rejects_bad_values() {
        // Empty host.
        let mut gs = GameStreamConfig::default();
        gs.host = "  ".to_string();
        let errs = gs.validate().unwrap_err();
        assert!(errs.iter().any(|e| e.contains("host")));

        // fps out of range (too low / too high); bounds are inclusive.
        let mut gs = GameStreamConfig::default();
        gs.host = "host".to_string();
        gs.fps = 0;
        assert!(gs.validate().unwrap_err().iter().any(|e| e.contains("fps")));
        gs.fps = 241;
        assert!(gs.validate().unwrap_err().iter().any(|e| e.contains("fps")));
        gs.fps = 1;
        assert!(gs.validate().is_ok());
        gs.fps = 240;
        assert!(gs.validate().is_ok());

        // bitrate must be > 0.
        let mut gs = GameStreamConfig::default();
        gs.host = "host".to_string();
        gs.bitrate_kbps = 0;
        assert!(gs.validate().unwrap_err().iter().any(|e| e.contains("bitrate_kbps")));

        // port must leave room for the derived HTTPS port (port - 5).
        let mut gs = GameStreamConfig::default();
        gs.host = "host".to_string();
        gs.port = 5;
        assert!(gs.validate().unwrap_err().iter().any(|e| e.contains("port")));
        gs.port = 6;
        assert!(gs.validate().is_ok());
    }

    #[test]
    fn config_device_with_gamestream_block_parses() {
        let yaml = r#"
name: "Office PC"
kvm:
  enabled: true
gamestream:
  host: "192.168.1.50"
"#;
        let device: ConfigDevice = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(device.name, "Office PC");
        assert_eq!(device.by_id, "");
        let gs = device.gamestream.expect("gamestream block should be present");
        assert_eq!(gs.host, "192.168.1.50");
        assert_eq!(gs.port, 47989);
        // kvm enabled without serial_port must parse fine (transport implied).
        let kvm = device.kvm.expect("kvm block should be present");
        assert!(kvm.enabled);
        assert_eq!(kvm.serial_port, None);
        assert!(kvm.validate().is_ok());
    }

    #[test]
    fn config_device_without_gamestream_is_none() {
        // Backward compat: old-style device with by_id only parses with gamestream None.
        let yaml = r#"
name: "Capture Card"
by_id: "/dev/v4l/by-id/usb-test-video-index0"
"#;
        let device: ConfigDevice = serde_yaml_ng::from_str(yaml).unwrap();
        assert!(device.gamestream.is_none());
        assert_eq!(device.by_id, "/dev/v4l/by-id/usb-test-video-index0");
    }

    #[test]
    fn config_device_by_id_defaults_to_empty_when_absent() {
        let yaml = r#"
name: "No by_id"
gamestream:
  host: "10.0.0.5"
"#;
        let device: ConfigDevice = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(device.by_id, "");
        assert!(device.gamestream.is_some());
    }
}
