//! # Pouncelot Configuration Types
//!
//! Canonical definitions for all configuration types used across the Pouncelot workspace.
//! Each crate re-exports the types it needs rather than defining local copies.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub mod endpoint;
pub mod host_check;
mod rdp_config;
pub use rdp_config::RdpConfig;
pub mod source_caps;
pub use source_caps::{InputDialect, InputRoute, SourceCaps};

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
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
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
// SourceKind
// ============================================================

/// The kind of feed source a device uses.
///
/// Every decision on a source's kind must be an exhaustive `match` on this
/// enum that names each variant — no `_` arm, no `matches!`, no `if let` —
/// so a new variant fails to compile everywhere that must handle it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SourceKind<'a> {
    /// A local V4L2 capture card addressed by a `/dev/v4l/by-id/` path.
    Capture,
    /// A network feed configured by a `gamestream` block.
    GameStream(&'a GameStreamConfig),
    /// A network feed configured by a `vnc` block (story 9.2).
    Vnc(&'a VncConfig),
    /// A network feed configured by a `spice` block (story 10).
    Spice(&'a SpiceConfig),
    /// A network feed configured by an `rdp` block (epic 11).
    Rdp(&'a RdpConfig),
}

/// Format unrecognised device keys for error messages, e.g.
/// `vnc, future_setting` (file order, each key rendered as YAML text).
/// The keys are [`serde_yaml_ng::Value`]s, so any YAML key type — string,
/// number, … — can appear. Used by the missing-source errors so a config
/// written by a newer Pouncelot tells the user which setting confused
/// this version.
pub fn format_unknown_keys<'a>(keys: impl Iterator<Item = &'a serde_yaml_ng::Value>) -> String {
    keys.map(|k| {
        // Render the key as YAML text; serde_yaml_ng appends a newline.
        serde_yaml_ng::to_string(k)
            .map(|s| s.trim_end().to_string())
            .unwrap_or_else(|_| "<unrenderable key>".to_string())
    })
    .collect::<Vec<_>>()
    .join(", ")
}

// ============================================================
// ConfigDevice
// ============================================================

/// Single device entry in the YAML config.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigDevice {
    pub name: String,
    /// Stable identifier of this source: the key its password is stored
    /// under in the secret store (`device_manager::secret_store`). Unlike
    /// `name` it never changes when the source is renamed (E09-REQ-14).
    /// Generated by [`ConfigDevice::ensure_id`] when the first password is
    /// saved (story 9.2), so it is absent on configs written before then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Whether this source is active. Disabled sources are dropped from the
    /// runtime device list (absent from F2, number keys and cycling) but keep
    /// their settings. Default: true; omitted from serialized YAML when true.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// Take control automatically when the user picks this source (T12b).
    /// Off by default; skipped while off so older versions — which refuse
    /// unknown fields — never see it. Only the setting lives here; the
    /// behaviour is added by a later task.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_control: bool,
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
    /// GameStream network feed config (optional). Exactly one of `by_id`,
    /// `gamestream`, `vnc` or `spice` must be present — enforced in
    /// `device_manager::load_config`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gamestream: Option<GameStreamConfig>,
    /// VNC network feed config (optional, story 9.2). Exactly one of
    /// `by_id`, `gamestream`, `vnc` or `spice` must be present — enforced
    /// in `device_manager::load_config`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vnc: Option<VncConfig>,
    /// SPICE network feed config (optional, story 10). Exactly one of
    /// `by_id`, `gamestream`, `vnc` or `spice` must be present — enforced
    /// in `device_manager::load_config`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spice: Option<SpiceConfig>,
    /// RDP network feed config (epic 11), the fifth kind of source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp: Option<RdpConfig>,
    /// Keys in this device's YAML block that this version of Pouncelot does
    /// not recognise (e.g. a block written by a newer version).
    /// Captured by `flatten` so a load-save-load cycle writes them back
    /// unchanged; never read at runtime. The missing-source errors name
    /// these keys; otherwise `load_config` warns about them once.
    /// Keyed by [`serde_yaml_ng::Value`] rather than `String`, so a
    /// non-string YAML key (e.g. `1: x`) still loads instead of failing
    /// the whole config.
    #[serde(flatten, default, skip_serializing_if = "serde_yaml_ng::Mapping::is_empty")]
    pub unknown: serde_yaml_ng::Mapping,
}

/// A random 128-bit identifier in hex, for [`ConfigDevice::ensure_id`].
fn random_source_id() -> String {
    use rand::Rng;
    let high = rand::rng().next_u64();
    let low = rand::rng().next_u64();
    format!("{high:016x}{low:016x}")
}

fn default_true() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

impl ConfigDevice {
    pub fn with_defaults(name: &str, by_id: &str) -> Self {
        Self {
            name: name.to_string(),
            id: None,
            enabled: true,
            auto_control: false,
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
            // Not chosen by anyone, so not set: a rate set here lifts the limit.
            target_fps: None,
            audio_enabled: None,
            audio_input_device: None,
            controls: None,
            kvm: None,
            gamestream: None,
            vnc: None,
            spice: None,
            rdp: None,
            unknown: serde_yaml_ng::Mapping::new(),
        }
    }

    /// The stable id of this source, generating and storing a random
    /// 128-bit hex id the first time it is asked for. The settings panel
    /// calls this when it first saves a password for the source (story
    /// 9.2); the id then outlives renames and looks the password up again
    /// (E09-REQ-14).
    pub fn ensure_id(&mut self) -> &str {
        self.id.get_or_insert_with(random_source_id)
    }

    /// The feed source kind of this device: [`SourceKind::GameStream`] when
    /// a `gamestream` block is present, [`SourceKind::Vnc`] when a `vnc`
    /// block is present, [`SourceKind::Spice`] when a `spice` block is
    /// present, [`SourceKind::Rdp`] when an `rdp` block is, else
    /// [`SourceKind::Capture`]. Validation still rejects
    /// devices with more than one source or none, so on a validated config
    /// the result is well-defined.
    pub fn kind(&self) -> SourceKind<'_> {
        match (&self.gamestream, &self.vnc, &self.spice, &self.rdp) {
            (Some(gs), ..) => SourceKind::GameStream(gs),
            (None, Some(vnc), ..) => SourceKind::Vnc(vnc),
            (None, None, Some(spice), _) => SourceKind::Spice(spice),
            (None, None, None, Some(rdp)) => SourceKind::Rdp(rdp),
            // Validation rejects several-or-none before the runtime sees a
            // config; these arms keep the function total. GameStream wins
            // over Vnc, Vnc over Spice, Spice over Rdp, so a config holding
            // several keeps its oldest kind.
            (None, None, None, None) => SourceKind::Capture,
        }
    }

    /// The stable key of this source in the input registry (story 9.3,
    /// extended by story 10.5 task 5a). VNC keeps its old key byte for
    /// byte: the device's stable id when it has one, otherwise
    /// `host:port` from the `vnc` block. SPICE keys carry a `spice:`
    /// prefix — `spice:<id>` with an id, otherwise
    /// `spice:<host>:<port>:<tls_port>` with a missing port as an empty
    /// string, or `spice:incus:<remote>/<project>/<instance>` — so a SPICE and a VNC source on the same address land on
    /// different slots (matrix row I3). Other kinds keep the bare id
    /// and give `None` without one. Both sides of a source — the
    /// window's `KvmManager` and the capture thread — compute the key
    /// through this function so they land on the same registry slot.
    pub fn input_slot_key(&self) -> Option<String> {
        let id = self.id.as_deref().filter(|s| !s.is_empty());
        match self.kind() {
            SourceKind::Vnc(_) => match id {
                Some(id) => Some(id.to_string()),
                None => self.vnc.as_ref().map(|v| format!("{}:{}", v.host, v.port)),
            },
            SourceKind::Spice(_) => match id {
                Some(id) => Some(format!("spice:{id}")),
                None => {
                    let spice = self.spice.as_ref()?;
                    if let Some(incus) = &spice.incus {
                        return Some(format!(
                            "spice:incus:{}/{}/{}",
                            incus.remote, incus.project, incus.instance
                        ));
                    }
                    Some(format!(
                        "spice:{}:{}:{}",
                        spice.host.trim(),
                        spice.port.map_or(String::new(), |p| p.to_string()),
                        spice.tls_port.map_or(String::new(), |p| p.to_string())
                    ))
                }
            },
            SourceKind::Rdp(rdp) => Some(match id {
                Some(id) => format!("rdp:{id}"),
                None => format!("rdp:{}:{}", rdp.host.trim(), rdp.port),
            }),
            // Capture and GameStream keep the bare id; None without one.
            SourceKind::Capture | SourceKind::GameStream(_) => id.map(str::to_string),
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Copy, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_feed: Option<usize>,
}

// ============================================================
// WindowConfig
// ============================================================

/// Configuration for creating a window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindowConfig {
    /// Window title. Empty (the default) means "Pouncelot" — the app's name.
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
    /// Screenshots are saved as `pouncelot-screenshot-{timestamp}.png` in this directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshot_directory: Option<String>,
    /// Show the pictures per second of the active source, bottom left. Skipped
    /// while off, because older versions refuse unknown fields.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub show_frame_rate: bool,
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
            show_frame_rate: false,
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

/// How the user starts and stops control (KVM forwarding).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KvmGesture {
    /// Hold Right Ctrl for [`InputConfig::kvm_hold_seconds`].
    #[default]
    HoldRightCtrl,
    /// Hold both mouse buttons for [`InputConfig::kvm_hold_seconds`].
    HoldMouseButtons,
    /// Press Right Ctrl three times within the per-source toggle window.
    TripleRightCtrl,
}

/// Complete input configuration for direct-access navigation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// Key name that switches full screen on and off, with the same syntax
    /// as `cycling.next_key`. Defaults to "F"; caught locally only while KVM
    /// forwarding is off. A default that is already taken by an older binding
    /// gives way, see [`InputConfig::fullscreen_key_taken_by`]. Skipped while
    /// default so older versions — which refuse unknown fields — never see it.
    #[serde(default = "default_fullscreen_key", skip_serializing_if = "is_default_fullscreen_key")]
    pub fullscreen_key: String,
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
    /// How the user starts and stops control (KVM forwarding): hold Right
    /// Ctrl, hold both mouse buttons, or press Right Ctrl three times.
    /// Defaults to `hold_right_ctrl`. Skipped while default so older
    /// versions — which refuse unknown fields — never see it.
    #[serde(default = "default_kvm_gesture", skip_serializing_if = "is_default_kvm_gesture")]
    pub kvm_gesture: KvmGesture,
    /// Seconds a hold gesture must be held before control toggles, and Esc or
    /// Q before the app quits, within [`KVM_HOLD_SECONDS_RANGE`]. Defaults to
    /// 1.0; the triple press does not use it. Skipped while default so older versions — which
    /// refuse unknown fields — never see it.
    #[serde(
        default = "default_kvm_hold_seconds",
        skip_serializing_if = "is_default_kvm_hold_seconds"
    )]
    pub kvm_hold_seconds: f64,
    /// Seconds control waits for a source that went missing before it gives up
    /// on it, within [`KVM_LOST_TIMEOUT_RANGE`]. `0` means no waiting: control
    /// goes off at once and does not come back. Defaults to 5.0; config
    /// changes need an app restart. Skipped while default so older versions —
    /// which refuse unknown fields — never see it.
    #[serde(
        default = "default_kvm_lost_timeout_seconds",
        skip_serializing_if = "is_default_kvm_lost_timeout_seconds"
    )]
    pub kvm_lost_timeout_seconds: f64,
}

/// Accepted range of [`InputConfig::kvm_hold_seconds`], in seconds.
pub const KVM_HOLD_SECONDS_RANGE: std::ops::RangeInclusive<f64> = 0.3..=5.0;

/// Accepted range of [`InputConfig::kvm_lost_timeout_seconds`], in seconds.
/// `0` is allowed and means "do not wait".
pub const KVM_LOST_TIMEOUT_RANGE: std::ops::RangeInclusive<f64> = 0.0..=60.0;

fn default_feed_menu_key() -> String { "F2".to_string() }

fn default_app_menu_key() -> String { "F3".to_string() }

fn default_settings_key() -> String { "F12".to_string() }

fn default_fullscreen_key() -> String { "F".to_string() }

fn is_default_fullscreen_key(key: &str) -> bool {
    normalize_key_binding(key).as_deref() == Some("F")
}

fn default_cursor_dot() -> bool { true }

fn default_kvm_gesture() -> KvmGesture { KvmGesture::default() }

fn default_kvm_hold_seconds() -> f64 { 1.0 }

fn is_default_kvm_gesture(g: &KvmGesture) -> bool { *g == KvmGesture::default() }

fn is_default_kvm_hold_seconds(v: &f64) -> bool { *v == default_kvm_hold_seconds() }

fn default_kvm_lost_timeout_seconds() -> f64 { 5.0 }

fn is_default_kvm_lost_timeout_seconds(v: &f64) -> bool { *v == default_kvm_lost_timeout_seconds() }

impl InputConfig {
    /// The six hotkey bindings as (field path, configured string).
    /// `fullscreen_key` is the newest and comes last, so in a clash the older
    /// binding wins.
    pub fn key_bindings(&self) -> [(&'static str, &str); 6] {
        [
            ("input.feed_menu_key", self.feed_menu_key.as_str()),
            ("input.app_menu_key", self.app_menu_key.as_str()),
            ("input.settings_key", self.settings_key.as_str()),
            ("input.cycling.next_key", self.cycling.next_key.as_str()),
            ("input.cycling.prev_key", self.cycling.prev_key.as_str()),
            ("input.fullscreen_key", self.fullscreen_key.as_str()),
        ]
    }

    /// The field that already uses the full screen key, if any. That field
    /// keeps the key and full screen has none. Cycling keys and the number
    /// key mapping count only while they are switched on.
    pub fn fullscreen_key_taken_by(&self) -> Option<&'static str> {
        let key = normalize_key_binding(&self.fullscreen_key)?;
        let binding = self.key_bindings().into_iter().find(|(path, value)| {
            *path != "input.fullscreen_key"
                && (self.cycling.enabled || !path.starts_with("input.cycling."))
                && normalize_key_binding(value).as_deref() == Some(key.as_str())
        });
        if let Some((path, _)) = binding {
            return Some(path);
        }
        let mapped = self.numeric_keys.enabled
            && self.numeric_keys.mapping.keys().any(|k| k.eq_ignore_ascii_case(&key));
        mapped.then_some("input.numeric_keys.mapping")
    }

    /// Hotkey rules: every binding must parse, and no two may be the same
    /// key. The later binding of a clashing pair carries the error. The
    /// default `fullscreen_key` never clashes: it gives way.
    pub fn validate_key_bindings(&self) -> Vec<FieldError> {
        let mut errors = Vec::new();
        let mut seen: Vec<(&'static str, String)> = Vec::new();
        for (path, value) in self.key_bindings() {
            let Some(canonical) = normalize_key_binding(value) else {
                errors.push(FieldError {
                    path: path.to_string(),
                    message: format!("'{value}' is not a valid key (e.g. F2, Shift+F6, Ctrl+F10, Tab)"),
                });
                continue;
            };
            if let Some((first, _)) = seen.iter().find(|(_, c)| *c == canonical) {
                // The default full screen key came later than the user's own
                // binding: that is no mistake of theirs, it just gives way.
                if path == "input.fullscreen_key" && is_default_fullscreen_key(value) {
                    continue;
                }
                errors.push(FieldError {
                    path: path.to_string(),
                    message: format!("'{canonical}' is already used by {first}"),
                });
            } else {
                seen.push((path, canonical));
            }
        }
        errors
    }
}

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
            fullscreen_key: default_fullscreen_key(),
            cursor_dot: default_cursor_dot(),
            cursor_dot_in_kvm: default_cursor_dot(),
            kvm_gesture: default_kvm_gesture(),
            kvm_hold_seconds: default_kvm_hold_seconds(),
            kvm_lost_timeout_seconds: default_kvm_lost_timeout_seconds(),
        }
    }
}

// ============================================================
// Key binding syntax
// ============================================================

/// Key names a hotkey binding may use, in canonical spelling. Mirrors the key
/// table of `windowing::input::parse_key_name` (a windowing test keeps the two
/// in sync); the config crate cannot depend on windowing.
pub const KEY_BINDING_KEYS: [&str; 28] = [
    "Tab", "Escape", "Enter", "Space", "Left", "Right", "Up", "Down", "Home", "End",
    "PageUp", "PageDown", "Insert", "Delete", "Backspace", "F1", "F2", "F3", "F4",
    "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F",
];

/// Canonical form of a key binding string ("Control+Return" -> "Ctrl+Enter"),
/// or `None` when it is not valid syntax: an optional single modifier
/// (Shift, Ctrl/Control, Alt, Meta/Super) followed by one key name. Two
/// bindings that normalize equal are the same key.
pub fn normalize_key_binding(name: &str) -> Option<String> {
    let (modifier, key) = match name.split_once('+') {
        Some((before, after)) => {
            let m = match before.trim() {
                "Shift" => "Shift",
                "Ctrl" | "Control" => "Ctrl",
                "Alt" => "Alt",
                "Meta" | "Super" => "Meta",
                _ => return None,
            };
            (Some(m), after.trim())
        }
        None => (None, name.trim()),
    };
    let key = if key == "Return" { "Enter" } else { key };
    if !KEY_BINDING_KEYS.contains(&key) {
        return None;
    }
    Some(match modifier {
        Some(m) => format!("{m}+{key}"),
        None => key.to_string(),
    })
}

// ============================================================
// KvmConfig
// ============================================================

/// Valid baud rates supported by CH9329 devices.
pub const KVM_VALID_BAUD_RATES: [u32; 5] = [9600, 19200, 38400, 57600, 115200];

/// KVM configuration for a single target device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
// VncConfig — VNC network feed devices (story 9.2)
// ============================================================

/// The kind of login a VNC host asks for (story 9.2).
///
/// Only the *kind* lives in the config — a VNC password never does
/// (INV-3); it is read from the secret store at connect time (story 9.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VncLoginKind {
    /// No credentials — for hosts without authentication.
    #[default]
    None,
    /// Classic VNC password authentication.
    Password,
    /// Apple Remote Desktop (macOS screen sharing) authentication.
    Apple,
}

/// VNC network feed configuration for a device (story 9.2).
///
/// A device with a `vnc` block is a network feed rather than a local V4L2
/// capture card. `device_manager::load_config` enforces that exactly one of
/// a non-empty `by_id`, a `gamestream` block, a `vnc` block or a `spice`
/// block is present.
/// The block holds no password (INV-3) — the credential lives in the secret
/// store, keyed by the source id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VncConfig {
    /// Hostname or IP address of the VNC host (required).
    #[serde(default)]
    pub host: String,
    /// TCP port of the VNC server.
    #[serde(default = "default_vnc_port")]
    pub port: u16,
    /// Which login the host asks for.
    #[serde(default)]
    pub login: VncLoginKind,
    /// User name for an Apple Remote Desktop login; ignored otherwise.
    #[serde(default)]
    pub user: String,
}

fn default_vnc_port() -> u16 {
    5900
}

impl Default for VncConfig {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: default_vnc_port(),
            login: VncLoginKind::default(),
            user: String::new(),
        }
    }
}

impl VncConfig {
    /// Validate the VNC configuration values. Returns all validation
    /// failures at once: the host must not be empty, the port must be a
    /// real one (0 is not — story 9.2 review J), and an Apple Remote
    /// Desktop login requires a user name.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        if self.host.trim().is_empty() {
            errors.push("host must not be empty".to_string());
        }
        if self.port == 0 {
            errors.push("port must be between 1 and 65535".to_string());
        }
        if self.login == VncLoginKind::Apple && self.user.trim().is_empty() {
            errors.push("user must not be empty for an apple login".to_string());
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

// ============================================================
// SpiceConfig — SPICE network feed devices (story 10, task 1c-1)
// ============================================================

/// The kind of login a SPICE host asks for (story 10).
///
/// Only the *kind* lives in the config — a SPICE password never does
/// (INV-3); it is read from the secret store at connect time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpiceLoginKind {
    /// No credentials — for hosts without authentication.
    #[default]
    None,
    /// SPICE password authentication.
    Password,
}

/// SPICE network feed configuration for a device (story 10, task 1c-1).
///
/// Like [`VncConfig`], a device with a `spice` block is a network feed
/// rather than a local V4L2 capture card. The block holds no password
/// (INV-3) — the credential lives in the secret store, keyed by the
/// source id.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpiceConfig {
    /// Hostname or IP address of the SPICE host (required).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    /// TCP port of the plain SPICE server. Neither port gets a default
    /// on load; set `port`, `tls_port` or both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// TLS port. With a TLS port set the connection is encrypted or it
    /// fails; with both set, this is the port used everywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_port: Option<u16>,
    /// CA certificate (PEM) of a private CA; needs a TLS port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_file: Option<PathBuf>,
    /// Which login the host asks for.
    #[serde(default)]
    pub login: SpiceLoginKind,
    /// A VM on an Incus server, instead of an address. Excludes `host`,
    /// the ports, `ca_file` and `login`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incus: Option<SpiceIncusConfig>,
}

/// An Incus instance whose SPICE console is the feed.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpiceIncusConfig {
    /// Name of the server in the Incus client config.
    #[serde(default)]
    pub remote: String,
    #[serde(default = "default_incus_project")]
    pub project: String,
    #[serde(default)]
    pub instance: String,
}

fn default_incus_project() -> String {
    "default".to_string()
}

impl SpiceIncusConfig {
    fn check(&self, errors: &mut Vec<String>) {
        let remote = self.remote.trim();
        if remote.is_empty() {
            errors.push("incus.remote must not be empty".to_string());
        } else if remote.contains(['/', '\\']) || remote == "." || remote == ".." {
            errors.push("incus.remote is not a server name".to_string());
        }
        if self.instance.trim().is_empty() {
            errors.push("incus.instance must not be empty".to_string());
        }
        if self.project.trim().is_empty() {
            errors.push("incus.project must not be empty".to_string());
        }
    }
}

impl SpiceConfig {
    /// The port used for connecting, the availability probe, the feed
    /// list and the log: the TLS port when set, else the plain port.
    /// `None` for an Incus source.
    pub fn endpoint_port(&self) -> Option<u16> {
        if self.incus.is_some() {
            return None;
        }
        self.tls_port.or(self.port)
    }

    /// Validate the SPICE configuration values. Returns all validation
    /// failures at once (story 10, F2).
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        if let Some(incus) = &self.incus {
            incus.check(&mut errors);
            let set = [
                ("host", !self.host.is_empty()),
                ("port", self.port.is_some()),
                ("tls_port", self.tls_port.is_some()),
                ("ca_file", self.ca_file.is_some()),
                ("login", self.login != SpiceLoginKind::None),
            ];
            for (field, _) in set.iter().filter(|(_, set)| *set) {
                errors.push(format!("{field} cannot be used together with incus"));
            }
            return if errors.is_empty() { Ok(()) } else { Err(errors) };
        }

        if self.host.trim().is_empty() {
            errors.push("host must not be empty".to_string());
        }
        if self.port.is_none() && self.tls_port.is_none() {
            errors.push("set port, tls_port or both".to_string());
        }
        if self.port == Some(0) {
            errors.push("port must be between 1 and 65535".to_string());
        }
        if self.tls_port == Some(0) {
            errors.push("tls_port must be between 1 and 65535".to_string());
        }
        if let Some(ca_file) = &self.ca_file {
            if self.tls_port.is_none() {
                errors.push("ca_file needs a tls_port".to_string());
            }
            // A blank path is not absolute, so one check covers both.
            if !ca_file.is_absolute() {
                errors.push("ca_file must be an absolute path".to_string());
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

// ============================================================
// FieldError
// ============================================================

/// A single validation failure with a dotted field path, e.g. `"pipeline"`,
/// `"audio"`, `"devices[0]"`, `"devices[1].name"`, `"devices[0].kvm"`.
/// Produced by [`AppConfig::validate_all`] so a settings panel can show
/// inline errors per field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    /// Path of the offending field within the config document.
    pub path: String,
    /// Human-readable description of the problem.
    pub message: String,
}

// ============================================================
// SecretsConfig
// ============================================================

/// Where source passwords are stored (E09-REQ-17). The choice is made once
/// in the settings panel; the store itself never falls back from one kind
/// to the other on its own (E09-REQ-16) — a failing keyring is an error the
/// caller shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretStoreKind {
    /// The system's own store: the freedesktop Secret Service on Linux,
    /// Credential Manager on Windows. The default, and `keyring` in the
    /// config on every system.
    #[default]
    Keyring,
    /// A private file (`secrets.yaml` in the config directory, mode 0600)
    /// the user chose.
    File,
}

/// The `secrets:` config section. Skipped entirely on save while it holds
/// only the default (E09-REQ-17), so a config that never mentions secrets
/// stays free of the key — and of any password — on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SecretsConfig {
    #[serde(default)]
    pub store: SecretStoreKind,
}

impl SecretsConfig {
    /// True while the section holds only defaults, i.e. it can be left out
    /// of a saved config without changing anything.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

// ============================================================
// AppConfig
// ============================================================

/// Unified application configuration that aggregates all config sections.
///
/// This is the root config type loaded from `~/.config/pouncelot/config.yaml`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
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
    /// Where source passwords are stored. Never holds a password itself;
    /// skipped on save while default (E09-REQ-17).
    #[serde(default, skip_serializing_if = "SecretsConfig::is_default")]
    pub secrets: SecretsConfig,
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

    /// The first source that is switched on. What is read from one source
    /// only comes from it: brightness, contrast, the starting colour range
    /// and the triple Right Ctrl time.
    pub fn first_enabled_device(&self) -> Option<&ConfigDevice> {
        self.devices.iter().find(|d| d.enabled)
    }

    /// Collect every configuration problem at once. Never panics and never
    /// stops at the first error — a settings panel needs the full list to
    /// mark every offending field.
    ///
    /// Rules checked:
    /// - [`PipelineConfig::validate`] → path `"pipeline"`
    /// - [`AudioConfig::validate`] → path `"audio"`
    /// - per device `i`: [`KvmConfig::validate`] (if present) →
    ///   `"devices[i].kvm"`; [`GameStreamConfig::validate`] (if present) →
    ///   `"devices[i].gamestream"`; [`VncConfig::validate`] (if present) →
    ///   `"devices[i].vnc"`; [`SpiceConfig::validate`] (if present) →
    ///   `"devices[i].spice"`; exactly one of a non-empty `by_id`, a
    ///   `gamestream` block, a `vnc` block or a `spice` block →
    ///   `"devices[i]"`; non-empty name → `"devices[i].name"`
    /// - across devices: unique non-empty names (case-sensitive) →
    ///   `"devices[i].name"` on the duplicate; no non-empty `by_id` used by
    ///   two devices → `"devices[i].by_id"` on the duplicate; unique
    ///   non-empty source `id`s — passwords are keyed by the id, so two
    ///   sources sharing one would share one password → `"devices[i].id"`
    ///   on the duplicate.
    ///
    /// - hotkeys: each of `input.feed_menu_key`, `app_menu_key`, `settings_key`,
    ///   `cycling.next_key`, `cycling.prev_key`, `fullscreen_key` must parse
    ///   and no two may be equal -> `"input.<field>"` (e.g.
    ///   `"input.cycling.next_key"`); the default `fullscreen_key` gives way
    ///
    /// Empty names are skipped by the uniqueness check — the non-empty-name
    /// rule already reports them.
    pub fn validate_all(&self) -> Vec<FieldError> {
        let mut errors = Vec::new();

        if let Err(messages) = self.pipeline.validate() {
            errors.extend(messages.into_iter().map(|message| FieldError {
                path: "pipeline".to_string(),
                message,
            }));
        }
        if let Err(messages) = self.audio.validate() {
            errors.extend(messages.into_iter().map(|message| FieldError {
                path: "audio".to_string(),
                message,
            }));
        }

        errors.extend(self.input.validate_key_bindings());

        // `!contains` also rejects NaN: every range comparison with NaN is
        // false.
        if !KVM_HOLD_SECONDS_RANGE.contains(&self.input.kvm_hold_seconds) {
            errors.push(FieldError {
                path: "input.kvm_hold_seconds".to_string(),
                message: "hold time must be between 0.3 and 5 seconds".to_string(),
            });
        }

        if !KVM_LOST_TIMEOUT_RANGE.contains(&self.input.kvm_lost_timeout_seconds) {
            errors.push(FieldError {
                path: "input.kvm_lost_timeout_seconds".to_string(),
                message: "the wait for a lost source must be between 0 and 60 seconds".to_string(),
            });
        }

        if self.window.width == 0 {
            errors.push(FieldError {
                path: "window.width".to_string(),
                message: "window width must be greater than 0".to_string(),
            });
        }
        if self.window.height == 0 {
            errors.push(FieldError {
                path: "window.height".to_string(),
                message: "window height must be greater than 0".to_string(),
            });
        }
        if self.monitor.poll_interval_ms == 0 {
            errors.push(FieldError {
                path: "monitor.poll_interval_ms".to_string(),
                message: "poll interval must be greater than 0 ms".to_string(),
            });
        }

        for (i, device) in self.devices.iter().enumerate() {
            if let Some(ref kvm) = device.kvm {
                if let Err(messages) = kvm.validate() {
                    errors.extend(messages.into_iter().map(|message| FieldError {
                        path: format!("devices[{}].kvm", i),
                        message,
                    }));
                }
            }
            if let Some(ref gamestream) = device.gamestream {
                if let Err(messages) = gamestream.validate() {
                    errors.extend(messages.into_iter().map(|message| FieldError {
                        path: format!("devices[{}].gamestream", i),
                        message,
                    }));
                }
            }
            if let Some(ref vnc) = device.vnc {
                if let Err(messages) = vnc.validate() {
                    errors.extend(messages.into_iter().map(|message| FieldError {
                        path: format!("devices[{}].vnc", i),
                        message,
                    }));
                }
            }
            if let Some(ref spice) = device.spice {
                if let Err(messages) = spice.validate() {
                    errors.extend(messages.into_iter().map(|message| FieldError {
                        path: format!("devices[{}].spice", i),
                        message,
                    }));
                }
            }

            if let Some(ref rdp) = device.rdp {
                if let Err(messages) = rdp.validate() {
                    errors.extend(messages.into_iter().map(|message| FieldError {
                        path: format!("devices[{}].rdp", i),
                        message,
                    }));
                }
            }

            if let Some(res) = device.target_resolution {
                if res.width == 0 || res.height == 0 {
                    errors.push(FieldError {
                        path: format!("devices[{}].target_resolution", i),
                        message: "resolution width and height must be greater than 0".to_string(),
                    });
                }
            }
            if let Some(fps) = device.target_fps {
                if !(1..=240).contains(&fps) {
                    errors.push(FieldError {
                        path: format!("devices[{}].target_fps", i),
                        message: format!("target_fps must be between 1 and 240 (got {fps})"),
                    });
                }
            }
            if let Some(ref gamestream) = device.gamestream {
                let res = gamestream.resolution;
                if res.width == 0 || res.height == 0 {
                    errors.push(FieldError {
                        path: format!("devices[{}].gamestream.resolution", i),
                        message: "resolution width and height must be greater than 0".to_string(),
                    });
                }
            }

            // Exactly one of by_id / gamestream / vnc / spice (E09-REQ-05).
            let has_by_id = !device.by_id.trim().is_empty();
            let has_gamestream = device.gamestream.is_some();
            let has_vnc = device.vnc.is_some();
            let has_spice = device.spice.is_some();
            let has_rdp = device.rdp.is_some();
            let source_count = usize::from(has_by_id)
                + usize::from(has_gamestream)
                + usize::from(has_vnc)
                + usize::from(has_spice)
                + usize::from(has_rdp);
            if source_count != 1 {
                let message = if source_count > 1 {
                    "specify exactly one feed source — by_id (V4L2 capture card), gamestream (network feed), vnc, spice or rdp — not more than one".to_string()
                } else if device.unknown.is_empty() {
                    "missing feed source — set by_id (V4L2 capture card), a gamestream, vnc, spice or rdp block".to_string()
                } else {
                    // Settings this version does not know explain the
                    // missing feed source — name them (E09-REQ-04).
                    format!(
                        "missing feed source — unrecognised setting{} {} found; this version of Pouncelot supports by_id (capture card), gamestream, vnc, spice or rdp",
                        if device.unknown.len() == 1 { "" } else { "s" },
                        format_unknown_keys(device.unknown.keys()),
                    )
                };
                errors.push(FieldError {
                    path: format!("devices[{}]", i),
                    message,
                });
            }

            if device.name.trim().is_empty() {
                errors.push(FieldError {
                    path: format!("devices[{}].name", i),
                    message: "name must not be empty".to_string(),
                });
            }
        }

        // Cross-device uniqueness (case-sensitive names; non-empty by_id only).
        let mut seen_names: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        let mut seen_by_ids: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        let mut seen_ids: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for (i, device) in self.devices.iter().enumerate() {
            if !device.name.trim().is_empty() {
                match seen_names.get(device.name.as_str()) {
                    Some(&first) => errors.push(FieldError {
                        path: format!("devices[{}].name", i),
                        message: format!(
                            "duplicate device name '{}' (first used by devices[{}])",
                            device.name, first
                        ),
                    }),
                    None => {
                        seen_names.insert(device.name.as_str(), i);
                    }
                }
            }
            let by_id = device.by_id.trim();
            if !by_id.is_empty() {
                match seen_by_ids.get(by_id) {
                    Some(&first) => errors.push(FieldError {
                        path: format!("devices[{}].by_id", i),
                        message: format!(
                            "by_id '{}' is already used by devices[{}]",
                            device.by_id, first
                        ),
                    }),
                    None => {
                        seen_by_ids.insert(by_id, i);
                    }
                }
            }
            // The password is keyed by the source id: two sources with the
            // same id would read and write one password (review D).
            if let Some(id) = device.id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
                match seen_ids.get(id) {
                    Some(&first) => errors.push(FieldError {
                        path: format!("devices[{}].id", i),
                        message: format!(
                            "duplicate source id '{id}' (first used by devices[{first}]); passwords are stored per id, so each source needs its own"
                        ),
                    }),
                    None => {
                        seen_ids.insert(id, i);
                    }
                }
            }
        }

        errors
    }

    /// Indices (into `self.devices`) of the enabled devices — the runtime
    /// feed order once disabled sources are dropped.
    pub fn active_device_indices(&self) -> Vec<usize> {
        self.devices
            .iter()
            .enumerate()
            .filter(|(_, device)| device.enabled)
            .map(|(i, _)| i)
            .collect()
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

    // The control gesture defaults to holding Right Ctrl; all three YAML
    // names parse.
    #[test]
    fn input_config_kvm_gesture_defaults_and_names() {
        assert_eq!(InputConfig::default().kvm_gesture, KvmGesture::HoldRightCtrl);

        let omitted: InputConfig = serde_yaml_ng::from_str("{}").unwrap();
        assert_eq!(omitted.kvm_gesture, KvmGesture::HoldRightCtrl);

        let hold_ctrl: InputConfig =
            serde_yaml_ng::from_str("kvm_gesture: hold_right_ctrl\n").unwrap();
        assert_eq!(hold_ctrl.kvm_gesture, KvmGesture::HoldRightCtrl);

        let hold_mouse: InputConfig =
            serde_yaml_ng::from_str("kvm_gesture: hold_mouse_buttons\n").unwrap();
        assert_eq!(hold_mouse.kvm_gesture, KvmGesture::HoldMouseButtons);

        let triple: InputConfig =
            serde_yaml_ng::from_str("kvm_gesture: triple_right_ctrl\n").unwrap();
        assert_eq!(triple.kvm_gesture, KvmGesture::TripleRightCtrl);
    }

    // The hold time defaults to 1 s. Both new keys are skipped while
    // default (older versions refuse unknown fields) and round-trip once
    // set.
    #[test]
    fn input_config_kvm_fields_skip_defaults_and_round_trip() {
        assert_eq!(InputConfig::default().kvm_hold_seconds, 1.0);
        let omitted: InputConfig = serde_yaml_ng::from_str("{}").unwrap();
        assert_eq!(omitted.kvm_hold_seconds, 1.0);

        let default_yaml = serde_yaml_ng::to_string(&InputConfig::default()).unwrap();
        assert!(!default_yaml.contains("kvm_gesture"));
        assert!(!default_yaml.contains("kvm_hold_seconds"));
        // Other values are still written.
        assert!(default_yaml.contains("feed_menu_key"));

        let mut custom = InputConfig::default();
        custom.kvm_gesture = KvmGesture::HoldMouseButtons;
        custom.kvm_hold_seconds = 2.5;
        let yaml = serde_yaml_ng::to_string(&custom).unwrap();
        assert!(yaml.contains("kvm_gesture: hold_mouse_buttons"));
        assert!(yaml.contains("kvm_hold_seconds: 2.5"));
        let back: InputConfig = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back, custom);
    }

    // The hold time is validated against KVM_HOLD_SECONDS_RANGE; NaN is an
    // error too.
    #[test]
    fn input_config_kvm_hold_seconds_validation() {
        let rejected = |v: f64| {
            let mut config = AppConfig::default();
            config.input.kvm_hold_seconds = v;
            config
                .validate_all()
                .iter()
                .any(|e| e.path == "input.kvm_hold_seconds")
        };
        assert!(rejected(0.1));
        assert!(rejected(9.0));
        assert!(rejected(f64::NAN));
        assert!(!rejected(0.3));
        assert!(!rejected(5.0));
        assert!(!rejected(1.0));
    }

    // The waiting time for a lost source defaults to 5 s. Like the other new
    // keys it is skipped while default (older versions refuse unknown fields),
    // an old file without it still loads, and another value round-trips.
    #[test]
    fn input_config_kvm_lost_timeout_skips_default_and_round_trips() {
        assert_eq!(InputConfig::default().kvm_lost_timeout_seconds, 5.0);

        // An old file that does not know the field.
        let old: InputConfig = serde_yaml_ng::from_str("kvm_hold_seconds: 2.0\n").unwrap();
        assert_eq!(old.kvm_lost_timeout_seconds, 5.0);
        assert_eq!(old.kvm_hold_seconds, 2.0);

        let default_yaml = serde_yaml_ng::to_string(&InputConfig::default()).unwrap();
        assert!(!default_yaml.contains("kvm_lost_timeout_seconds"));

        let mut custom = InputConfig::default();
        custom.kvm_lost_timeout_seconds = 12.5;
        let yaml = serde_yaml_ng::to_string(&custom).unwrap();
        assert!(yaml.contains("kvm_lost_timeout_seconds: 12.5"));
        let back: InputConfig = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back, custom);
    }

    // The waiting time is validated against KVM_LOST_TIMEOUT_RANGE; 0 (never
    // come back) and NaN are meaningful and an error respectively.
    #[test]
    fn input_config_kvm_lost_timeout_validation() {
        let rejected = |v: f64| {
            let mut config = AppConfig::default();
            config.input.kvm_lost_timeout_seconds = v;
            config
                .validate_all()
                .iter()
                .any(|e| e.path == "input.kvm_lost_timeout_seconds")
        };
        assert!(!rejected(0.0));
        assert!(!rejected(5.0));
        assert!(!rejected(60.0));
        assert!(rejected(-0.5));
        assert!(rejected(60.5));
        assert!(rejected(f64::NAN));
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
    fn first_enabled_device_skips_switched_off_sources() {
        let mut config = AppConfig::default();
        config.devices.clear();
        assert!(config.first_enabled_device().is_none());
        for name in ["Off", "On", "Also on"] {
            config.devices.push(ConfigDevice::with_defaults(name, "/dev/v4l/by-id/cam"));
        }
        config.devices[0].enabled = false;
        assert_eq!(config.first_enabled_device().map(|d| d.name.as_str()), Some("On"));
        for device in &mut config.devices {
            device.enabled = false;
        }
        assert!(config.first_enabled_device().is_none());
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

    // ============================================================
    // Story 0 (epic 8): enabled flag, validate_all, active_device_indices
    // ============================================================

    #[test]
    fn device_enabled_defaults_to_true_and_round_trips() {
        // Omitted → true.
        let yaml = "name: \"Cam\"\nby_id: \"/dev/v4l/by-id/cam\"\n";
        let device: ConfigDevice = serde_yaml_ng::from_str(yaml).unwrap();
        assert!(device.enabled);
        assert!(ConfigDevice::with_defaults("Cam", "/dev/v4l/by-id/cam").enabled);

        // Explicit false parses back as false.
        let yaml = "name: \"Cam\"\nby_id: \"/dev/v4l/by-id/cam\"\nenabled: false\n";
        let device: ConfigDevice = serde_yaml_ng::from_str(yaml).unwrap();
        assert!(!device.enabled);
    }

    #[test]
    fn device_enabled_true_is_not_serialized() {
        // enabled: true is the default, so it must never appear in YAML output.
        let device = ConfigDevice::with_defaults("Cam", "/dev/v4l/by-id/cam");
        let yaml = serde_yaml_ng::to_string(&device).expect("serialize");
        assert!(
            !yaml.contains("enabled"),
            "enabled: true must be skipped in serialization, got:\n{}",
            yaml
        );

        // enabled: false IS emitted.
        let mut device = ConfigDevice::with_defaults("Cam", "/dev/v4l/by-id/cam");
        device.enabled = false;
        let yaml = serde_yaml_ng::to_string(&device).expect("serialize");
        assert!(yaml.contains("enabled: false"), "got:\n{}", yaml);

        // ... and survives a round trip.
        let parsed: ConfigDevice = serde_yaml_ng::from_str(&yaml).unwrap();
        assert!(!parsed.enabled);
        assert_eq!(parsed.name, "Cam");
        assert_eq!(parsed.by_id, "/dev/v4l/by-id/cam");
    }

    fn test_device(name: &str, by_id: &str) -> ConfigDevice {
        ConfigDevice::with_defaults(name, by_id)
    }

    #[test]
    fn validate_all_reports_pipeline_and_audio_errors() {
        let mut config = AppConfig::default();
        assert!(config.validate_all().is_empty());

        config.pipeline.fps = 0;
        config.audio.sample_rate = 1_000;
        let errors = config.validate_all();
        let paths: Vec<&str> = errors.iter().map(|e| e.path.as_str()).collect();
        assert!(paths.contains(&"pipeline"), "got paths: {:?}", paths);
        assert!(paths.contains(&"audio"), "got paths: {:?}", paths);
        assert!(errors.iter().all(|e| !e.message.is_empty()));
    }

    #[test]
    fn validate_all_reports_kvm_and_gamestream_errors() {
        // KVM with an invalid baud rate.
        let mut config = AppConfig::default();
        let mut device = test_device("Cam", "/dev/v4l/by-id/cam");
        let mut kvm = KvmConfig::default();
        kvm.enabled = true;
        kvm.baud_rate = 1234;
        device.kvm = Some(kvm);
        config.devices.push(device);
        let errors = config.validate_all();
        assert!(
            errors.iter().any(|e| e.path == "devices[0].kvm"),
            "got: {:?}",
            errors
        );

        // GameStream with a zero bitrate.
        let mut config = AppConfig::default();
        let mut device = test_device("Office PC", "");
        let mut gs = GameStreamConfig::default();
        gs.host = "192.168.1.50".to_string();
        gs.bitrate_kbps = 0;
        device.gamestream = Some(gs);
        config.devices.push(device);
        let errors = config.validate_all();
        assert!(
            errors.iter().any(|e| e.path == "devices[0].gamestream"),
            "got: {:?}",
            errors
        );
    }

    #[test]
    fn validate_all_enforces_by_id_xor_gamestream_and_names() {
        // Both by_id and gamestream → error on the device itself.
        let mut config = AppConfig::default();
        let mut device = test_device("Cam", "/dev/v4l/by-id/cam");
        let mut gs = GameStreamConfig::default();
        gs.host = "192.168.1.50".to_string();
        device.gamestream = Some(gs);
        config.devices.push(device);
        let errors = config.validate_all();
        assert!(
            errors.iter().any(|e| e.path == "devices[0]"),
            "both sources set, got: {:?}",
            errors
        );

        // Neither by_id nor gamestream → error on the device itself.
        let mut config = AppConfig::default();
        config.devices.push(test_device("Empty", ""));
        let errors = config.validate_all();
        assert!(
            errors.iter().any(|e| e.path == "devices[0]"),
            "no source set, got: {:?}",
            errors
        );

        // Empty name → error on devices[i].name.
        let mut config = AppConfig::default();
        config.devices.push(test_device("", "/dev/v4l/by-id/cam"));
        let errors = config.validate_all();
        assert!(
            errors.iter().any(|e| e.path == "devices[0].name"),
            "got: {:?}",
            errors
        );

        // Duplicate names (case-sensitive) → error on the later device.
        let mut config = AppConfig::default();
        config.devices.push(test_device("Cam", "/dev/v4l/by-id/cam"));
        config.devices.push(test_device("cam", "/dev/v4l/by-id/cam2"));
        assert!(
            config.validate_all().is_empty(),
            "'Cam' and 'cam' differ case-sensitively and must not clash"
        );
        config.devices.push(test_device("CAM", "/dev/v4l/by-id/cam3"));
        config.devices.push(test_device("Cam", "/dev/v4l/by-id/cam4"));
        let errors = config.validate_all();
        assert!(
            errors
                .iter()
                .any(|e| e.path == "devices[3].name" && e.message.contains("Cam")),
            "duplicate name not reported, got: {:?}",
            errors
        );
    }

    // Review D: two sources sharing one password-store id would read and
    // write one password; validate_all must refuse the duplicate.
    #[test]
    fn validate_all_reports_duplicate_source_ids() {
        let mut config = AppConfig::default();
        let mut a = test_device("A", "/dev/v4l/by-id/a");
        let mut b = test_device("B", "/dev/v4l/by-id/b");
        a.id = Some("same-id".to_string());
        b.id = Some(" same-id ".to_string());
        config.devices.push(a);
        config.devices.push(b);
        let errors = config.validate_all();
        assert!(
            errors
                .iter()
                .any(|e| e.path == "devices[1].id" && e.message.contains("same-id")),
            "duplicate id not reported, got: {errors:?}"
        );

        // Distinct ids, and ids that are not set, are fine.
        let mut config = AppConfig::default();
        let mut a = test_device("A", "/dev/v4l/by-id/a");
        a.id = Some("id-a".to_string());
        config.devices.push(a);
        config.devices.push(test_device("B", "/dev/v4l/by-id/b"));
        assert!(config.validate_all().is_empty());
    }

    #[test]
    fn validate_all_rejects_zero_sizes_rates_and_intervals() {
        let mut config = AppConfig::default();
        config.devices = vec![ConfigDevice::with_defaults("A", "/dev/v4l/by-id/a")];
        assert!(config.validate_all().is_empty());

        config.window.width = 0;
        config.window.height = 0;
        config.monitor.poll_interval_ms = 0;
        config.devices[0].target_resolution = Some(TargetResolution { width: 0, height: 1080 });
        config.devices[0].target_fps = Some(0);
        let paths: Vec<String> = config.validate_all().into_iter().map(|e| e.path).collect();
        for expected in [
            "window.width",
            "window.height",
            "monitor.poll_interval_ms",
            "devices[0].target_resolution",
            "devices[0].target_fps",
        ] {
            assert!(paths.iter().any(|p| p == expected), "missing {expected}: {paths:?}");
        }

        config.devices[0].target_fps = Some(241);
        assert!(config.validate_all().iter().any(|e| e.path == "devices[0].target_fps"));
        config.devices[0].target_fps = Some(240);
        config.devices[0].target_resolution = Some(TargetResolution { width: 1920, height: 0 });
        assert!(config.validate_all().iter().any(|e| e.path == "devices[0].target_resolution"));
    }

    #[test]
    fn validate_all_rejects_zero_gamestream_resolution() {
        let mut config = AppConfig::default();
        let mut dev = ConfigDevice::with_defaults("N", "");
        let mut gs = GameStreamConfig::default();
        gs.host = "10.0.0.2".to_string();
        gs.resolution = TargetResolution { width: 0, height: 0 };
        dev.gamestream = Some(gs);
        config.devices = vec![dev];
        assert!(config.validate_all().iter().any(|e| e.path == "devices[0].gamestream.resolution"));
    }

    #[test]
    fn validate_all_reports_duplicate_by_id() {
        let mut config = AppConfig::default();
        config.devices.push(test_device("Cam A", "/dev/v4l/by-id/shared"));
        config.devices.push(test_device("Cam B", "/dev/v4l/by-id/shared"));
        let errors = config.validate_all();
        assert!(
            errors
                .iter()
                .any(|e| e.path == "devices[1].by_id" && e.message.contains("shared")),
            "got: {:?}",
            errors
        );

        // GameStream devices have empty by_id — two of them must not clash.
        let mut config = AppConfig::default();
        let mut a = test_device("PC A", "");
        let mut gs_a = GameStreamConfig::default();
        gs_a.host = "192.168.1.50".to_string();
        a.gamestream = Some(gs_a);
        let mut b = test_device("PC B", "");
        let mut gs_b = GameStreamConfig::default();
        gs_b.host = "192.168.1.51".to_string();
        b.gamestream = Some(gs_b);
        config.devices.push(a);
        config.devices.push(b);
        assert!(config.validate_all().is_empty());
    }

    #[test]
    fn validate_all_collects_every_rule_at_once() {
        // One broken config exercising every rule; all paths must appear.
        let mut config = AppConfig::default();
        config.pipeline.buffer_count = 0;
        config.audio.channels = 0;

        let mut bad_kvm = test_device("Bad KVM", "/dev/v4l/by-id/kvm");
        let mut kvm = KvmConfig::default();
        kvm.enabled = true;
        kvm.baud_rate = 7;
        bad_kvm.kvm = Some(kvm);
        config.devices.push(bad_kvm);

        let mut both = test_device("Both", "/dev/v4l/by-id/both");
        both.gamestream = Some(GameStreamConfig::default());
        config.devices.push(both);

        config.devices.push(test_device("Dup", "/dev/v4l/by-id/dup"));
        config.devices.push(test_device("Dup", "/dev/v4l/by-id/dup"));
        config.devices.push(test_device("", "/dev/v4l/by-id/dup3"));
        config.devices.push(test_device("No Source", ""));

        let errors = config.validate_all();
        let paths: Vec<&str> = errors.iter().map(|e| e.path.as_str()).collect();
        for expected in [
            "pipeline",
            "audio",
            "devices[0].kvm",
            "devices[1]",
            "devices[3].name",
            "devices[3].by_id",
            "devices[4].name",
            "devices[5]",
        ] {
            assert!(paths.contains(&expected), "missing {:?} in {:?}", expected, paths);
        }
    }

    #[test]
    fn active_device_indices_skips_disabled_devices() {
        let mut config = AppConfig::default();
        let mut a = test_device("A", "/dev/v4l/by-id/a");
        let mut b = test_device("B", "/dev/v4l/by-id/b");
        let mut c = test_device("C", "/dev/v4l/by-id/c");
        b.enabled = false;
        config.devices.push(a);
        config.devices.push(b);
        config.devices.push(c);
        assert_eq!(config.active_device_indices(), vec![0, 2]);

        // All disabled → empty.
        for device in &mut config.devices {
            device.enabled = false;
        }
        assert!(config.active_device_indices().is_empty());
    }

    #[test]
    fn normalize_key_binding_canonicalizes_and_rejects() {
        assert_eq!(normalize_key_binding("F2").as_deref(), Some("F2"));
        assert_eq!(normalize_key_binding("Control+Return").as_deref(), Some("Ctrl+Enter"));
        assert_eq!(normalize_key_binding(" Shift + Tab ").as_deref(), Some("Shift+Tab"));
        assert_eq!(normalize_key_binding("Super+F1").as_deref(), Some("Meta+F1"));
        assert_eq!(normalize_key_binding("F13"), None);
        assert_eq!(normalize_key_binding("Hyper+F1"), None);
        assert_eq!(normalize_key_binding(""), None);
        assert_eq!(normalize_key_binding("Ctrl+Shift+F1"), None);
    }

    #[test]
    fn validate_all_reports_invalid_and_duplicate_hotkeys() {
        let mut config = AppConfig::default();
        config.input.app_menu_key = "F13".to_string();
        let errors = config.validate_all();
        assert!(errors.iter().any(|e| e.path == "input.app_menu_key"), "got: {errors:?}");

        let mut config = AppConfig::default();
        config.input.settings_key = "F2".to_string(); // clashes with feed_menu_key
        let errors = config.validate_all();
        assert_eq!(errors.len(), 1, "got: {errors:?}");
        assert_eq!(errors[0].path, "input.settings_key");

        // Aliases of the same key clash too; cycling keys are checked.
        let mut config = AppConfig::default();
        config.input.feed_menu_key = "Control+Return".to_string();
        config.input.cycling.next_key = "Ctrl+Enter".to_string();
        let errors = config.validate_all();
        assert!(errors.iter().any(|e| e.path == "input.cycling.next_key"), "got: {errors:?}");
    }

    // ============================================================
    // Story 9.1 groundwork: SourceKind and unknown device keys
    // ============================================================

    #[test]
    fn kind_is_capture_for_cards_and_gamestream_for_network_feeds() {
        let card = ConfigDevice::with_defaults("Cam", "/dev/v4l/by-id/cam");
        assert_eq!(card.kind(), SourceKind::Capture);

        let mut feed = ConfigDevice::with_defaults("Office PC", "");
        let gs = GameStreamConfig {
            host: "192.168.1.50".to_string(),
            ..GameStreamConfig::default()
        };
        feed.gamestream = Some(gs.clone());
        assert_eq!(feed.kind(), SourceKind::GameStream(&gs));
    }

    #[test]
    fn unknown_device_keys_round_trip_and_known_fields_are_unchanged() {
        // E09-REQ-20: keys this version does not know are captured verbatim
        // and written back on save; every known field behaves exactly as
        // before (defaults, Option fields, kvm, gamestream, vnc, spice).
        // (`vnc:` was the unknown-key example before story 9.2 made it a
        // known source, `spice:` before story 10 — `nx:` takes its place.)
        let yaml = r#"
name: "Mac"
by_id: "/dev/v4l/by-id/mac"
enabled: false
future_setting: 3
nx:
  host: "192.168.1.99"
  port: 5900
controls:
  brightness: 127
target_fps: 30
audio_enabled: true
kvm:
  enabled: true
"#;
        let device: ConfigDevice = serde_yaml_ng::from_str(yaml).unwrap();

        // Known fields deserialize exactly as before.
        assert_eq!(device.name, "Mac");
        assert_eq!(device.by_id, "/dev/v4l/by-id/mac");
        assert!(!device.enabled);
        assert_eq!(device.target_fps, Some(30));
        assert_eq!(device.audio_enabled, Some(true));
        assert_eq!(device.controls.as_ref().and_then(|c| c.brightness), Some(127));
        assert!(device.kvm.as_ref().expect("kvm block").enabled);
        assert!(device.gamestream.is_none());
        assert!(device.vnc.is_none());
        // Fields absent from the YAML keep their previous behaviour.
        assert_eq!(device.preferred_format, None);
        assert_eq!(device.video_node, None);
        assert_eq!(device.brightness_offset, None);

        // The unknown keys are captured verbatim.
        assert_eq!(device.unknown.len(), 2, "got: {:?}", device.unknown);
        assert_eq!(
            device.unknown["future_setting"],
            serde_yaml_ng::from_str::<serde_yaml_ng::Value>("3").unwrap()
        );
        assert!(device.unknown["nx"].is_mapping());

        // Round trip: the unknown keys and values survive to_string and
        // from_str unchanged, and so does everything else.
        let serialized = serde_yaml_ng::to_string(&device).unwrap();
        assert!(serialized.contains("future_setting: 3"), "got:\n{}", serialized);
        assert!(serialized.contains("nx:"), "got:\n{}", serialized);
        let reparsed: ConfigDevice = serde_yaml_ng::from_str(&serialized).unwrap();
        assert_eq!(reparsed, device);
        assert_eq!(reparsed.unknown, device.unknown);
    }

    #[test]
    fn non_string_yaml_key_beside_a_known_source_loads_and_round_trips() {
        // O4: the unknown map is keyed by YAML value, so a non-string key
        // (here the number 1) beside a known source must not fail the
        // whole load — and load → save → load must keep the key and value.
        let yaml = "name: \"Mac\"\nby_id: \"/dev/v4l/by-id/mac\"\n1: x\n";
        let device: ConfigDevice = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(device.name, "Mac");
        assert_eq!(device.by_id, "/dev/v4l/by-id/mac");
        assert_eq!(device.unknown.len(), 1, "got: {:?}", device.unknown);

        let serialized = serde_yaml_ng::to_string(&device).unwrap();
        let reparsed: ConfigDevice = serde_yaml_ng::from_str(&serialized).unwrap();
        assert_eq!(reparsed, device);
        assert_eq!(reparsed.unknown, device.unknown);
    }

    #[test]
    fn device_without_unknown_keys_writes_no_extra_yaml() {
        // A clean device serializes without any trace of the unknown map and
        // round-trips back to an empty map.
        let device = ConfigDevice::with_defaults("Cam", "/dev/v4l/by-id/cam");
        let yaml = serde_yaml_ng::to_string(&device).unwrap();
        assert!(yaml.contains("by_id:"), "got:\n{}", yaml);
        let reparsed: ConfigDevice = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(reparsed, device);
        assert!(reparsed.unknown.is_empty());
    }

    #[test]
    fn validate_all_missing_source_names_unknown_keys() {
        // E09-REQ-04: only an unknown block → the error names the block.
        // (`nx:` stands in for the pre-9.2 `vnc:` and pre-story-10 `spice:`
        // examples, which are known sources now.)
        let device: ConfigDevice =
            serde_yaml_ng::from_str("name: \"Mac\"\nnx:\n  host: \"192.168.1.99\"\n").unwrap();
        let mut config = AppConfig::default();
        config.devices.push(device);
        let errors = config.validate_all();
        let err = errors
            .iter()
            .find(|e| e.path == "devices[0]")
            .unwrap_or_else(|| panic!("device error, got: {:?}", errors));
        assert!(err.message.contains("nx"), "must name the setting: {}", err.message);
        assert!(err.message.contains("by_id"), "must name what is supported: {}", err.message);

        // Several unknown keys are all named.
        let device: ConfigDevice = serde_yaml_ng::from_str(
            "name: \"Mac\"\nteradici:\n  host: x\nnx:\n  host: y\nfuture_setting: 3\n",
        )
        .unwrap();
        let mut config = AppConfig::default();
        config.devices.push(device);
        let errors = config.validate_all();
        let err = errors
            .iter()
            .find(|e| e.path == "devices[0]")
            .unwrap_or_else(|| panic!("device error, got: {:?}", errors));
        for key in ["teradici", "nx", "future_setting"] {
            assert!(err.message.contains(key), "must name {}: {}", key, err.message);
        }

        // Without unknown keys the message is unchanged.
        let mut config = AppConfig::default();
        config.devices.push(test_device("Empty", ""));
        let errors = config.validate_all();
        let err = errors
            .iter()
            .find(|e| e.path == "devices[0]")
            .unwrap_or_else(|| panic!("device error, got: {:?}", errors));
        assert!(
            err.message.contains("missing feed source"),
            "got: {}",
            err.message
        );
    }

    // ============================================================
    // Story 9.2: VNC source config (E09-REQ-05)
    // ============================================================

    #[test]
    fn vnc_config_defaults_and_yaml_round_trip() {
        // Defaults: port 5900, no login, no user.
        let vnc = VncConfig::default();
        assert_eq!(vnc.port, 5900);
        assert_eq!(vnc.login, VncLoginKind::None);
        assert!(vnc.user.is_empty());
        assert!(vnc.host.is_empty());

        // A full block parses.
        let yaml = "host: \"192.168.1.99\"\nport: 5901\nlogin: password\nuser: \"deck\"\n";
        let vnc: VncConfig = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(vnc.host, "192.168.1.99");
        assert_eq!(vnc.port, 5901);
        assert_eq!(vnc.login, VncLoginKind::Password);
        assert_eq!(vnc.user, "deck");

        // Round trip through YAML.
        let serialized = serde_yaml_ng::to_string(&vnc).unwrap();
        let reparsed: VncConfig = serde_yaml_ng::from_str(&serialized).unwrap();
        assert_eq!(reparsed, vnc);

        // Unknown keys inside the block fail the parse — a password key
        // must not sneak into config.yaml (INV-3).
        let result: Result<VncConfig, _> = serde_yaml_ng::from_str("host: h\npassword: secret\n");
        assert!(result.is_err(), "the block must not accept a password key");
    }

    #[test]
    fn vnc_login_kind_parses_the_three_yaml_names() {
        let none: VncLoginKind = serde_yaml_ng::from_str("none").unwrap();
        assert_eq!(none, VncLoginKind::None);
        let password: VncLoginKind = serde_yaml_ng::from_str("password").unwrap();
        assert_eq!(password, VncLoginKind::Password);
        let apple: VncLoginKind = serde_yaml_ng::from_str("apple").unwrap();
        assert_eq!(apple, VncLoginKind::Apple);
    }

    #[test]
    fn vnc_config_validate_requires_host_and_apple_user() {
        // Empty host → error.
        let mut vnc = VncConfig::default();
        let errors = vnc.validate().unwrap_err();
        assert!(errors.iter().any(|e| e.contains("host")), "got: {:?}", errors);

        // Host set → ok.
        vnc.host = "192.168.1.99".to_string();
        assert!(vnc.validate().is_ok());

        // Apple login requires a user name.
        let mut apple = vnc.clone();
        apple.login = VncLoginKind::Apple;
        let errors = apple.validate().unwrap_err();
        assert!(errors.iter().any(|e| e.contains("user")), "got: {:?}", errors);

        // With a user the apple login passes; a password login needs none.
        let mut apple = vnc.clone();
        apple.login = VncLoginKind::Apple;
        apple.user = "deck".to_string();
        assert!(apple.validate().is_ok());
        let mut pw = vnc;
        pw.login = VncLoginKind::Password;
        assert!(pw.validate().is_ok());
    }

    #[test]
    fn vnc_config_validate_rejects_port_zero() {
        // Story 9.2 review J: port 0 is not a valid VNC endpoint — the UI
        // range starts at 1, and a hand-edited 0 in config.yaml is
        // rejected here.
        let mut vnc = VncConfig::default();
        vnc.host = "192.168.1.99".to_string();
        assert!(vnc.validate().is_ok(), "the default port is valid");
        vnc.port = 0;
        let errors = vnc.validate().unwrap_err();
        assert!(errors.iter().any(|e| e.contains("port")), "got: {:?}", errors);
        vnc.port = 1;
        assert!(vnc.validate().is_ok(), "port 1 is valid");
    }

    // ============================================================
    // Story 10, task 1c-1: SPICE source config
    // ============================================================

    #[test]
    fn spice_config_defaults_and_yaml_round_trip() {
        // Defaults: no ports, no CA file, no login.
        let spice = SpiceConfig::default();
        assert!(spice.host.is_empty());
        assert_eq!(spice.port, None);
        assert_eq!(spice.tls_port, None);
        assert_eq!(spice.ca_file, None);
        assert_eq!(spice.login, SpiceLoginKind::None);

        // A full block parses.
        let yaml = "host: \"192.168.1.50\"\nport: 5900\ntls_port: 5901\nca_file: \"/etc/pouncelot/spice-ca.pem\"\nlogin: password\n";
        let spice: SpiceConfig = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(spice.host, "192.168.1.50");
        assert_eq!(spice.port, Some(5900));
        assert_eq!(spice.tls_port, Some(5901));
        assert_eq!(
            spice.ca_file.as_deref(),
            Some(std::path::Path::new("/etc/pouncelot/spice-ca.pem"))
        );
        assert_eq!(spice.login, SpiceLoginKind::Password);

        // Round trip through YAML keeps the full block.
        let serialized = serde_yaml_ng::to_string(&spice).unwrap();
        let reparsed: SpiceConfig = serde_yaml_ng::from_str(&serialized).unwrap();
        assert_eq!(reparsed, spice);

        // A minimal block (host and port only) parses, and the written
        // YAML has no tls_port or ca_file key.
        let minimal: SpiceConfig = serde_yaml_ng::from_str("host: h\nport: 5900\n").unwrap();
        assert_eq!(minimal.host, "h");
        assert_eq!(minimal.port, Some(5900));
        let serialized = serde_yaml_ng::to_string(&minimal).unwrap();
        assert!(
            !serialized.contains("tls_port") && !serialized.contains("ca_file"),
            "got: {serialized}"
        );
        let reparsed: SpiceConfig = serde_yaml_ng::from_str(&serialized).unwrap();
        assert_eq!(reparsed, minimal);
    }

    #[test]
    fn spice_login_kind_parses_the_two_yaml_names() {
        let none: SpiceLoginKind = serde_yaml_ng::from_str("none").unwrap();
        assert_eq!(none, SpiceLoginKind::None);
        let password: SpiceLoginKind = serde_yaml_ng::from_str("password").unwrap();
        assert_eq!(password, SpiceLoginKind::Password);

        // VNC's apple login is not a SPICE login.
        let apple: Result<SpiceLoginKind, _> = serde_yaml_ng::from_str("apple");
        assert!(apple.is_err(), "apple must not parse as a SPICE login");
    }

    #[test]
    fn spice_config_refuses_unknown_keys() {
        // A password key must not sneak into config.yaml (INV-3).
        let result: Result<SpiceConfig, _> =
            serde_yaml_ng::from_str("host: h\nport: 5900\npassword: secret\n");
        assert!(result.is_err(), "the block must not accept a password key");
    }

    /// A path the system the tests run on calls absolute.
    const ABSOLUTE_CA: &str = if cfg!(windows) { "C:/ca.pem" } else { "/tmp/ca.pem" };

    #[test]
    fn spice_config_validate_table() {
        // (config, expected validation messages) — all failures at once.
        let cases: Vec<(SpiceConfig, Vec<&str>)> = vec![
            (
                SpiceConfig::default(),
                vec!["host must not be empty", "set port, tls_port or both"],
            ),
            (
                SpiceConfig { host: "h".into(), ..SpiceConfig::default() },
                vec!["set port, tls_port or both"],
            ),
            (
                SpiceConfig { host: "h".into(), port: Some(0), ..SpiceConfig::default() },
                vec!["port must be between 1 and 65535"],
            ),
            (
                SpiceConfig { host: "h".into(), tls_port: Some(0), ..SpiceConfig::default() },
                vec!["tls_port must be between 1 and 65535"],
            ),
            (
                SpiceConfig {
                    host: "h".into(),
                    port: Some(5900),
                    ca_file: Some(ABSOLUTE_CA.into()),
                    ..SpiceConfig::default()
                },
                vec!["ca_file needs a tls_port"],
            ),
            (
                SpiceConfig {
                    host: "h".into(),
                    tls_port: Some(5901),
                    ca_file: Some("ca.pem".into()),
                    ..SpiceConfig::default()
                },
                vec!["ca_file must be an absolute path"],
            ),
            (
                SpiceConfig {
                    host: "h".into(),
                    tls_port: Some(5901),
                    ca_file: Some(PathBuf::new()),
                    ..SpiceConfig::default()
                },
                vec!["ca_file must be an absolute path"],
            ),
            (
                SpiceConfig { host: "h".into(), port: Some(5900), ..SpiceConfig::default() },
                vec![],
            ),
            (
                SpiceConfig { host: "h".into(), tls_port: Some(5901), ..SpiceConfig::default() },
                vec![],
            ),
            (
                SpiceConfig {
                    host: "h".into(),
                    port: Some(5900),
                    tls_port: Some(5901),
                    ca_file: Some(ABSOLUTE_CA.into()),
                    login: SpiceLoginKind::Password,
                    incus: None,
                },
                vec![],
            ),
            (
                SpiceConfig {
                    port: Some(0),
                    tls_port: Some(0),
                    ca_file: Some("ca.pem".into()),
                    ..SpiceConfig::default()
                },
                vec![
                    "host must not be empty",
                    "port must be between 1 and 65535",
                    "tls_port must be between 1 and 65535",
                    "ca_file must be an absolute path",
                ],
            ),
        ];

        for (config, expected) in cases {
            match config.validate() {
                Ok(()) => assert!(
                    expected.is_empty(),
                    "unexpected Ok for {:?}, expected: {:?}",
                    config,
                    expected
                ),
                Err(errors) => {
                    let expected: Vec<String> = expected.into_iter().map(String::from).collect();
                    assert_eq!(errors, expected, "for config {:?}", config);
                }
            }
        }
    }

    fn incus(remote: &str, project: &str, instance: &str) -> SpiceConfig {
        SpiceConfig {
            incus: Some(SpiceIncusConfig {
                remote: remote.to_string(),
                project: project.to_string(),
                instance: instance.to_string(),
            }),
            ..SpiceConfig::default()
        }
    }

    #[test]
    fn spice_incus_yaml_round_trip_and_project_default() {
        let rows = [
            ("incus: { remote: lab, instance: vm1 }\n", incus("lab", "default", "vm1")),
            ("incus: { remote: lab, project: p, instance: vm1 }\n", incus("lab", "p", "vm1")),
        ];
        for (yaml, expected) in rows {
            let spice: SpiceConfig = serde_yaml_ng::from_str(yaml).unwrap();
            assert_eq!(spice, expected);
            assert_eq!(spice.endpoint_port(), None);
            let written = serde_yaml_ng::to_string(&spice).unwrap();
            assert!(!written.contains("host"), "{written}");
            assert_eq!(serde_yaml_ng::from_str::<SpiceConfig>(&written).unwrap(), spice);
        }

        let address: SpiceConfig = serde_yaml_ng::from_str("host: h\nport: 5900\n").unwrap();
        let written = serde_yaml_ng::to_string(&address).unwrap();
        assert!(!written.contains("incus"), "{written}");
    }

    #[test]
    fn spice_incus_validate_table() {
        let ok = incus("lab", "default", "vm1");
        let excluded = |field: &str| format!("{field} cannot be used together with incus");
        let remote_name = "incus.remote is not a server name".to_string();
        let rows: Vec<(SpiceConfig, Vec<String>)> = vec![
            (ok.clone(), vec![]),
            (
                incus(" ", "", " "),
                ["remote", "instance", "project"]
                    .map(|f| format!("incus.{f} must not be empty"))
                    .to_vec(),
            ),
            (incus("a/b", "p", "v"), vec![remote_name.clone()]),
            (incus("a\\b", "p", "v"), vec![remote_name.clone()]),
            (incus(".", "p", "v"), vec![remote_name.clone()]),
            (incus("..", "p", "v"), vec![remote_name]),
            (SpiceConfig { host: "h".into(), ..ok.clone() }, vec![excluded("host")]),
            (SpiceConfig { port: Some(0), ..ok.clone() }, vec![excluded("port")]),
            (SpiceConfig { tls_port: Some(1), ..ok.clone() }, vec![excluded("tls_port")]),
            (SpiceConfig { ca_file: Some("ca.pem".into()), ..ok.clone() }, vec![excluded("ca_file")]),
            (SpiceConfig { login: SpiceLoginKind::Password, ..ok }, vec![excluded("login")]),
        ];
        for (config, expected) in rows {
            assert_eq!(config.validate().err().unwrap_or_default(), expected, "{config:?}");
        }

        let mut device = test_device("Vm", "");
        device.spice = Some(incus("", "default", "vm1"));
        let mut app = AppConfig::default();
        app.devices.push(device);
        let errors = app.validate_all();
        assert!(
            errors.iter().any(|e| e.path == "devices[0].spice"
                && e.message.contains("incus.remote")),
            "{errors:?}"
        );
    }

    #[test]
    fn spice_config_endpoint_port_prefers_tls() {
        // Port only.
        let spice = SpiceConfig { host: "h".into(), port: Some(5900), ..SpiceConfig::default() };
        assert_eq!(spice.endpoint_port(), Some(5900));
        // TLS only.
        let spice = SpiceConfig { host: "h".into(), tls_port: Some(5901), ..SpiceConfig::default() };
        assert_eq!(spice.endpoint_port(), Some(5901));
        // Both: the TLS port is the one used everywhere.
        let spice = SpiceConfig {
            host: "h".into(),
            port: Some(5900),
            tls_port: Some(5901),
            ..SpiceConfig::default()
        };
        assert_eq!(spice.endpoint_port(), Some(5901));
    }

    #[test]
    fn an_rdp_block_is_a_source_of_its_own() {
        let mut config = AppConfig::default();
        config.devices.push(ConfigDevice::with_defaults("Windows", ""));
        config.devices[0].rdp = Some(RdpConfig { host: "pc".into(), user: "me".into(), ..RdpConfig::default() });
        assert!(matches!(config.devices[0].kind(), SourceKind::Rdp(_)));
        assert_eq!(config.validate_all(), []);

        config.devices[0].vnc = Some(VncConfig { host: "pc".into(), ..VncConfig::default() });
        assert!(config.validate_all().iter().any(|e| e.path == "devices[0]"));
        config.devices[0].vnc = None;
        config.devices[0].rdp = Some(RdpConfig::default());
        assert!(config.validate_all().iter().all(|e| e.path == "devices[0].rdp"));
    }

    #[test]
    fn kind_is_vnc_for_vnc_devices() {
        let mut feed = ConfigDevice::with_defaults("Mac", "");
        let vnc = VncConfig {
            host: "192.168.1.99".to_string(),
            ..VncConfig::default()
        };
        feed.vnc = Some(vnc.clone());
        assert_eq!(feed.kind(), SourceKind::Vnc(&vnc));
    }

    /// Story 10.5 task 5a: the input registry key table. VNC keys stay
    /// byte for byte the story 9.3 ones; SPICE keys carry a `spice:`
    /// prefix, so same-address VNC and SPICE sources get different slots
    /// (matrix row I3).
    #[test]
    fn input_slot_key_table() {
        fn vnc_dev(id: Option<&str>) -> ConfigDevice {
            let mut d = test_device("v", "");
            d.id = id.map(str::to_string);
            d.vnc = Some(VncConfig { host: "10.0.0.9".to_string(), port: 5900, ..Default::default() });
            d
        }
        fn spice_dev(id: Option<&str>, port: Option<u16>, tls: Option<u16>) -> ConfigDevice {
            let mut d = test_device("s", "");
            d.id = id.map(str::to_string);
            d.spice = Some(SpiceConfig { host: "10.0.0.9".to_string(), port, tls_port: tls, ..Default::default() });
            d
        }

        fn incus_dev(id: Option<&str>) -> ConfigDevice {
            let mut d = spice_dev(id, None, None);
            d.spice = Some(incus("lab", "default", "vm1"));
            d
        }

        fn rdp_dev(id: Option<&str>) -> ConfigDevice {
            let mut d = test_device("r", "");
            d.id = id.map(str::to_string);
            d.rdp = Some(RdpConfig { host: "10.0.0.9".to_string(), ..Default::default() });
            d
        }

        // (what, device, expected key)
        let rows: Vec<(&str, ConfigDevice, Option<String>)> = vec![
            ("incus with id", incus_dev(Some("abc123")), Some("spice:abc123".to_string())),
            ("incus without id", incus_dev(None), Some("spice:incus:lab/default/vm1".to_string())),
            // VNC: the id wins, else `host:port` — unchanged from story 9.3.
            ("vnc with id", vnc_dev(Some("abc123")), Some("abc123".to_string())),
            ("vnc without id", vnc_dev(None), Some("10.0.0.9:5900".to_string())),
            // SPICE: prefixed id, else host:port:tls_port.
            ("spice with id", spice_dev(Some("abc123"), None, None), Some("spice:abc123".to_string())),
            ("spice both ports", spice_dev(None, Some(5900), Some(5901)), Some("spice:10.0.0.9:5900:5901".to_string())),
            // A missing port is an empty string.
            ("spice tls port only", spice_dev(None, None, Some(5901)), Some("spice:10.0.0.9::5901".to_string())),
            ("rdp with id", rdp_dev(Some("abc123")), Some("rdp:abc123".to_string())),
            ("rdp without id", rdp_dev(None), Some("rdp:10.0.0.9:3389".to_string())),
            // Other kinds: the bare id, None without one.
            ("capture without id", test_device("c", ""), None),
        ];
        for (what, device, expected) in &rows {
            assert_eq!(&device.input_slot_key(), expected, "{what}");
        }

        // Row I3: a VNC and a SPICE source on the same address, no ids,
        // get different keys — so different registry slots.
        let i3_vnc = vnc_dev(None);
        let i3_spice = spice_dev(None, Some(5900), None);
        assert_ne!(i3_vnc.input_slot_key(), i3_spice.input_slot_key());
    }

    #[test]
    fn validate_all_reports_vnc_source_errors() {
        // Empty host in a vnc block → devices[i].vnc error, but the block
        // still counts as the (present) feed source.
        let mut config = AppConfig::default();
        let mut device = test_device("Mac", "");
        device.vnc = Some(VncConfig::default()); // host empty
        config.devices.push(device);
        let errors = config.validate_all();
        assert!(
            errors.iter().any(|e| e.path == "devices[0].vnc"),
            "got: {:?}",
            errors
        );
        assert!(
            !errors.iter().any(|e| e.path == "devices[0]"),
            "a vnc block is a source, got: {:?}",
            errors
        );

        // vnc: plus by_id → devices[0] error naming the sources.
        let mut config = AppConfig::default();
        let mut device = test_device("Mac", "/dev/v4l/by-id/mac");
        let mut vnc = VncConfig::default();
        vnc.host = "192.168.1.99".to_string();
        device.vnc = Some(vnc);
        config.devices.push(device);
        let errors = config.validate_all();
        let err = errors
            .iter()
            .find(|e| e.path == "devices[0]")
            .unwrap_or_else(|| panic!("device error, got: {:?}", errors));
        assert!(err.message.contains("vnc"), "got: {}", err.message);
        assert!(err.message.contains("by_id"), "got: {}", err.message);

        // A valid vnc device alone → no errors at all.
        let mut config = AppConfig::default();
        let mut device = test_device("Mac", "");
        device.vnc = Some({
            let mut vnc = VncConfig::default();
            vnc.host = "192.168.1.99".to_string();
            vnc
        });
        config.devices.push(device);
        let errors = config.validate_all();
        assert!(errors.is_empty(), "got: {:?}", errors);
    }

    // ============================================================
    // Story 10 (task 1c-3): a spice block is a device source (F1, F2)
    // ============================================================

    #[test]
    fn spice_device_round_trips_validates_and_clashes() {
        // F1: a spice block survives a YAML round trip and kind() is Spice.
        let yaml = "name: \"Farm\"\nspice:\n  host: \"192.0.2.60\"\n  port: 5900\n  tls_port: 5901\n  login: password\n";
        let device: ConfigDevice = serde_yaml_ng::from_str(yaml).unwrap();
        let spice = device.spice.clone().expect("spice block");
        assert_eq!(device.kind(), SourceKind::Spice(&spice));
        let serialized = serde_yaml_ng::to_string(&device).unwrap();
        let back: ConfigDevice = serde_yaml_ng::from_str(&serialized).unwrap();
        assert_eq!(back, device);

        // F2: a valid block validates clean.
        let mut config = AppConfig::default();
        config.devices.push(device.clone());
        let errors = config.validate_all();
        assert!(errors.is_empty(), "got: {:?}", errors);

        // A bad block reports devices[0].spice and still counts as a source.
        let mut bad = device.clone();
        bad.spice.as_mut().expect("spice block").host = String::new();
        let mut config = AppConfig::default();
        config.devices.push(bad);
        let errors = config.validate_all();
        assert!(
            errors.iter().any(|e| e.path == "devices[0].spice"),
            "got: {:?}",
            errors
        );
        assert!(
            !errors.iter().any(|e| e.path == "devices[0]"),
            "a spice block is a source, got: {:?}",
            errors
        );

        // spice next to each other source → the "exactly one" error (table).
        let valid_spice = SpiceConfig {
            host: "192.0.2.60".to_string(),
            port: Some(5900),
            ..SpiceConfig::default()
        };
        let valid_vnc = VncConfig { host: "192.0.2.61".to_string(), ..VncConfig::default() };
        let valid_gs = GameStreamConfig { host: "192.0.2.62".to_string(), ..GameStreamConfig::default() };
        let cases: Vec<(&str, ConfigDevice)> = vec![
            (
                "vnc",
                {
                    let mut d = test_device("Farm", "");
                    d.spice = Some(valid_spice.clone());
                    d.vnc = Some(valid_vnc);
                    d
                },
            ),
            (
                "gamestream",
                {
                    let mut d = test_device("Farm", "");
                    d.spice = Some(valid_spice.clone());
                    d.gamestream = Some(valid_gs);
                    d
                },
            ),
            (
                "by_id",
                {
                    let mut d = test_device("Farm", "/dev/v4l/by-id/farm");
                    d.spice = Some(valid_spice);
                    d
                },
            ),
        ];
        for (other, device) in cases {
            let mut config = AppConfig::default();
            config.devices.push(device);
            let errors = config.validate_all();
            let err = errors
                .iter()
                .find(|e| e.path == "devices[0]")
                .unwrap_or_else(|| panic!("{} clash: device error, got: {:?}", other, errors));
            assert!(
                err.message.contains("exactly one"),
                "{} clash: got: {}",
                other,
                err.message
            );
        }
    }

    // ---- Story 9.4: stable source ids and the secrets section ----

    // E09-REQ-14: the id is generated once, is 128-bit hex, is skipped on
    // save while absent, survives a rename and round-trips through YAML.
    #[test]
    fn device_id_is_generated_once_and_survives_rename() {
        let mut device = test_device("PC", "/dev/v4l/by-id/x");
        assert!(device.id.is_none());

        // Skipped while None: a pre-9.4 config stays byte-identical. (Match
        // on a top-level `id:` line — `by_id:` values contain "id:" too.)
        let yaml = serde_yaml_ng::to_string(&device).unwrap();
        assert!(
            !yaml.lines().any(|l| l.starts_with("id:")),
            "got: {yaml}"
        );

        let first = device.ensure_id().to_string();
        assert_eq!(first.len(), 32, "128 bits in hex: {first}");
        assert!(
            first.chars().all(|c| c.is_ascii_hexdigit()),
            "not hex: {first}"
        );

        // The id is stable across calls and across renames (E09-REQ-14).
        device.name = "Renamed".to_string();
        assert_eq!(device.ensure_id(), first);

        // Persisted and loaded back unchanged.
        let yaml = serde_yaml_ng::to_string(&device).unwrap();
        assert!(
            yaml.lines().any(|l| l.starts_with("id:")),
            "got: {yaml}"
        );
        let mut back: ConfigDevice = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back, device);
        assert_eq!(back.ensure_id(), first);
    }

    // E09-REQ-17: a config that never mentions secrets saves back without a
    // `secrets` key — and therefore without any password.
    #[test]
    fn secrets_section_is_omitted_while_default() {
        let mut config = AppConfig::default();
        config.devices.push(test_device("PC", "/dev/v4l/by-id/x"));

        let yaml = serde_yaml_ng::to_string(&config).unwrap();
        assert!(!yaml.contains("secrets"), "got: {yaml}");

        let back: AppConfig = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back.secrets.store, SecretStoreKind::Keyring);
        assert_eq!(back, config);
    }

    // E09-REQ-17: `secrets: {store: file}` loads and round-trips.
    #[test]
    fn secrets_file_choice_round_trips() {
        let config: AppConfig = serde_yaml_ng::from_str("secrets:\n  store: file\n").unwrap();
        assert_eq!(config.secrets.store, SecretStoreKind::File);

        let yaml = serde_yaml_ng::to_string(&config).unwrap();
        assert!(yaml.contains("store: file"), "got: {yaml}");
        let back: AppConfig = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back, config);

        // An unknown value under `secrets:` fails loudly (deny_unknown_fields
        // on the section and the enum).
        assert!(serde_yaml_ng::from_str::<AppConfig>("secrets:\n  store: dropbox\n").is_err());
        assert!(serde_yaml_ng::from_str::<AppConfig>("secrets:\n  token: x\n").is_err());
    }

    // ============================================================
    // Full screen key
    // ============================================================

    #[test]
    fn fullscreen_key_defaults_to_f_and_is_written_only_when_changed() {
        let omitted: InputConfig = serde_yaml_ng::from_str("{}").unwrap();
        assert_eq!(omitted.fullscreen_key, "F");
        assert_eq!(omitted.fullscreen_key_taken_by(), None);
        let yaml = serde_yaml_ng::to_string(&InputConfig::default()).unwrap();
        assert!(!yaml.contains("fullscreen_key"));

        let custom = InputConfig { fullscreen_key: "Shift+F11".to_string(), ..Default::default() };
        let yaml = serde_yaml_ng::to_string(&custom).unwrap();
        assert!(yaml.contains("fullscreen_key: Shift+F11"));
        let back: InputConfig = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back, custom);
    }

    #[test]
    fn show_frame_rate_defaults_to_off_and_is_written_only_when_on() {
        let omitted: WindowConfig = serde_yaml_ng::from_str("{}").unwrap();
        assert!(!omitted.show_frame_rate);
        let yaml = serde_yaml_ng::to_string(&WindowConfig::default()).unwrap();
        assert!(!yaml.contains("show_frame_rate"), "got: {yaml}");

        let on = WindowConfig { show_frame_rate: true, ..Default::default() };
        let yaml = serde_yaml_ng::to_string(&on).unwrap();
        assert!(yaml.contains("show_frame_rate: true"), "got: {yaml}");
        let back: WindowConfig = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back, on);
    }

    #[test]
    fn default_fullscreen_key_gives_way_to_an_older_binding() {
        let config = |yaml: &str| -> AppConfig { serde_yaml_ng::from_str(yaml).unwrap() };
        for (yaml, owner) in [
            ("input: { cycling: { next_key: F } }", "input.cycling.next_key"),
            ("input: { settings_key: F }", "input.settings_key"),
            ("input: { numeric_keys: { mapping: { f: 2 } } }", "input.numeric_keys.mapping"),
        ] {
            let config = config(yaml);
            assert!(config.validate_all().is_empty(), "{yaml}: {:?}", config.validate_all());
            assert_eq!(config.input.fullscreen_key_taken_by(), Some(owner), "{yaml}");
        }
        // Switched-off cycling and number keys do not hold the key.
        for yaml in [
            "input: { cycling: { enabled: false, next_key: F } }",
            "input: { numeric_keys: { enabled: false, mapping: { f: 2 } } }",
            "input: { cycling: { next_key: Shift+F } }",
        ] {
            assert_eq!(config(yaml).input.fullscreen_key_taken_by(), None, "{yaml}");
        }
    }

    #[test]
    fn chosen_fullscreen_key_that_clashes_is_an_error() {
        let mut config = AppConfig::default();
        config.input.fullscreen_key = "F2".to_string();
        let errors = config.validate_all();
        assert_eq!(errors.len(), 1, "got: {errors:?}");
        assert_eq!(errors[0].path, "input.fullscreen_key");
        assert_eq!(config.input.fullscreen_key_taken_by(), Some("input.feed_menu_key"));
        config.input.fullscreen_key = "G".to_string();
        assert_eq!(config.validate_all()[0].path, "input.fullscreen_key");
    }

    // T12b task A: the per-source "take control automatically" flag.
    #[test]
    fn auto_control_defaults_to_false_and_is_skipped_when_false() {
        let dev = ConfigDevice::with_defaults("PC", "/dev/v4l/by-id/a");
        assert!(!dev.auto_control);
        let yaml = serde_yaml_ng::to_string(&dev).unwrap();
        assert!(!yaml.contains("auto_control"), "{yaml}");
    }

    #[test]
    fn auto_control_absent_from_yaml_reads_as_false() {
        let dev: ConfigDevice =
            serde_yaml_ng::from_str("name: PC\nby_id: /dev/v4l/by-id/a\n").unwrap();
        assert!(!dev.auto_control);
    }

    #[test]
    fn auto_control_true_round_trips() {
        let mut dev = ConfigDevice::with_defaults("PC", "/dev/v4l/by-id/a");
        dev.auto_control = true;
        let yaml = serde_yaml_ng::to_string(&dev).unwrap();
        assert!(yaml.contains("auto_control: true"), "{yaml}");
        let back: ConfigDevice = serde_yaml_ng::from_str(&yaml).unwrap();
        assert!(back.auto_control);
        assert_eq!(back, dev);
    }
}
