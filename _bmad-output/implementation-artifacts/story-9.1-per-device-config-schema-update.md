---
title: 'Per-Device Config Schema Update'
type: 'feature'
created: '2026-05-12'
status: 'todo'
baseline_commit: ''
context: []
---

## Intent

**Problem:** `ConfigDevice` in `device_manager/src/config.rs` only has `name`, `by_id`, optional `video_node`, and `yuv_color_range`. There's no way for the user to specify a target resolution, framerate, or preferred capture format. The capture provider has nothing to negotiate against — it just hardcodes YUYV 1080p.

**Approach:** Add three optional fields to `ConfigDevice`: `preferred_format`, `target_resolution`, and `target_fps`. These are entirely optional — if omitted, the negotiation in Story 9.0 falls back to sensible defaults. The config system already handles optional serde fields with `#[serde(default)]` and `skip_serializing_if`.

## Boundaries & Constraints

**Always:**
- All new fields must be optional with sensible defaults — existing YAML configs must continue to parse without changes.
- Validation must happen at config load time (in `load_config()`), not at runtime.
- Default target resolution is 1920×1080, default fps is 60, default preferred format is "NV12" (will negotiate down if device doesn't support it).

**Ask First:**
- If the user specifies a resolution that no connected device can physically produce.
- If the user specifies a format that conflicts with the card's hardware capabilities (e.g., MJPG on a card that only does YUYV).

**Never:**
- Do not change existing field names or their serde behavior.
- Do not make any fields required — everything is opt-in override.
- Do not add runtime config hot-reload — changes require app restart.

## I/O & Edge-Case Matrix

| Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----------|--------------|---------------------------|----------------|
| Existing config (no new fields) | Only `name` and `by_id` present | Defaults apply: NV12, 1920×1080, 60fps | Info log: "Using default capture settings for device" |
| User specifies resolution only | `target_resolution: 2560x1440` | Format defaults to NV12, fps defaults to 60 | N/A |
| User specifies all three fields | All fields present | Used as-is; validation checks against supported ranges | Parse error if values out of range |
| Invalid resolution format | `target_resolution: "2560x"` | Config fails to parse | ParseError with specific field |
| Resolution 0×0 | `target_resolution: "0x0"` | Validation error at load time | ValidationError |

## Code Map

- `device_manager/src/config.rs` -- Add `CaptureFormat` enum, `TargetResolution` struct, optional fields to `ConfigDevice`
- `core_pipeline/src/config.rs` -- Re-export `CaptureFormat` and add `TargetSpec` if not already there (may overlap with Story 9.0)

## Tasks & Acceptance

### 9.1.1: Add `CaptureFormat` enum

**File:** `device_manager/src/config.rs`

```rust
/// Preferred video capture format for a device.
///
/// Ordered by preference: NV12 (lowest CPU, hardware-accelerated) >
/// YUYV (uncompressed, moderate CPU) > MJPG (compressed, decode overhead).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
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
            _ => Err(format!("Unknown capture format: {}. Use nv12, yuyv, or mjpeg.", s)),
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
```

**Acceptance:**
- [ ] `CaptureFormat` serializes to lowercase strings in YAML
- [ ] Deserializes from "nv12", "yuyv", "yuy2", "mjpeg", "mjpg" (aliases)
- [ ] Unknown values produce a parse error
- [ ] Default is `NV12`

### 9.1.2: Add `TargetResolution` struct with parsing

**File:** `device_manager/src/config.rs`

```rust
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
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

impl From<TargetResolution> for crate::config::TargetSpec {
    fn from(res: TargetResolution) -> Self {
        crate::config::TargetSpec {
            width: res.width,
            height: res.height,
            fps: 60, // default fps
        }
    }
}
```

**Acceptance:**
- [ ] Parses "1920x1080" → `TargetResolution { width: 1920, height: 1080 }`
- [ ] Parses "2560x1440" → `TargetResolution { width: 2560, height: 1440 }`
- [ ] Rejects "1920x" with parse error
- [ ] Rejects "0x1080" with validation error
- [ ] Serializes back to "WxH" string

### 9.1.3: Add optional fields to `ConfigDevice`

**File:** `device_manager/src/config.rs`

Update the existing `ConfigDevice` struct:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigDevice {
    pub name: String,
    pub by_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_node: Option<String>,
    /// YUV color range for this capture device.
    #[serde(default)]
    pub yuv_color_range: YuvColorRange,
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
}
```

Also update `ConfigDevice::default()` or add a constructor that provides defaults:

```rust
impl ConfigDevice {
    /// Build a default config device from just the by_id path.
    /// All capture-specific fields use sensible defaults.
    pub fn with_defaults(name: &str, by_id: &str) -> Self {
        Self {
            name: name.to_string(),
            by_id: by_id.to_string(),
            video_node: None,
            yuv_color_range: YuvColorRange::default(),
            preferred_format: Some(CaptureFormat::NV12),
            target_resolution: Some(TargetResolution { width: 1920, height: 1080 }),
            target_fps: Some(60),
        }
    }

    /// Convert this config device into a TargetSpec for format negotiation.
    pub fn to_target_spec(&self) -> crate::config::TargetSpec {
        let res = self.target_resolution.unwrap_or(TargetResolution { width: 1920, height: 1080 });
        let fps = self.target_fps.unwrap_or(60);
        crate::config::TargetSpec {
            width: res.width,
            height: res.height,
            fps,
        }
    }

    /// Get the preferred format for negotiation.
    pub fn preferred_format(&self) -> CaptureFormat {
        self.preferred_format.unwrap_or(CaptureFormat::NV12)
    }
}
```

**Acceptance:**
- [ ] Existing YAML configs (without new fields) parse successfully
- [ ] New fields are omitted from serialized output when using defaults (`skip_serializing_if`)
- [ ] `with_defaults()` creates a properly configured device
- [ ] `to_target_spec()` returns correct values with overrides and defaults

### 9.1.4: Update sample config file

**File:** `sample_config.yaml` (project root) or `~/.config/project-x/config.yaml`

Add example entries for all three devices with the new fields:

```yaml
devices:
  - name: "Elgato HD60 X"
    by_id: "/dev/v4l/by-id/usb-Elgato_Game_Capture_HD60_X_00000001-video-index0"
    preferred_format: nv12
    target_resolution: "2560x1440"
    target_fps: 60
    yuv_color_range: limited

  - name: "MacroSilicon Camera 1"
    by_id: "/dev/v4l/by-id/usb-MACROSILICON_USB3_Video_23456789-video-index0"
    target_resolution: "1920x1080"
    target_fps: 60

  - name: "MacroSilicon Camera 2"
    by_id: "/dev/v4l/by-id/usb-MACROSILICON_USB3_Video_12345678-video-index0"
    target_resolution: "2560x1440"
    target_fps: 30
```

**Acceptance:**
- [ ] Updated config file parses without errors
- [ ] All three devices have correct resolution/fps settings

### 9.1.5: Add unit tests

**File:** `device_manager/src/config.rs` (new test section)

Tests:
1. `test_capture_format_serde_roundtrip` — NV12 → "nv12" → NV12
2. `test_capture_format_aliases` — "yuy2" → YUYV, "mjpg" → MJPG
3. `test_target_resolution_parse_valid` — "1920x1080", "2560x1440", "3840x2160"
4. `test_target_resolution_parse_invalid` — "1920x", "abc", "0x0"
5. `test_config_device_defaults` — `with_defaults()` produces correct defaults
6. `test_config_device_to_target_spec_with_overrides` — overrides are reflected in TargetSpec
7. `test_config_device_to_target_spec_with_defaults` — missing fields use defaults
8. `test_config_device_yaml_partial_fields` — YAML with only some new fields parses correctly
9. `test_config_device_skip_serializing_if` — serialized YAML omits fields at default values

**Acceptance:**
- [ ] All tests pass with `cargo test --lib -p device_manager`

## Verification
- Load the updated sample config and verify all fields parse correctly
- Verify that an existing config without new fields loads without errors (backward compatibility)
- CPU measurement unchanged from current state (this story only adds config, no pipeline changes yet)
