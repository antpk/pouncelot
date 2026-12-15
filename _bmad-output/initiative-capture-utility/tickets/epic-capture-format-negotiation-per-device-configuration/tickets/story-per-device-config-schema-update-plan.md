---
title: "Per-Device Config Schema Update"
type: feature
ticket: "1"
created: "2026-05-17"
status: done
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
- [x] `CaptureFormat` serializes to lowercase strings in YAML
- [x] Deserializes from "nv12", "yuyv", "yuy2", "mjpeg", "mjpg" (aliases)
- [x] Unknown values produce a parse error
- [x] Default is `NV12`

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
- [x] Parses "1920x1080" → `TargetResolution { width: 1920, height: 1080 }`
- [x] Parses "2560x1440" → `TargetResolution { width: 2560, height: 1440 }`
- [x] Rejects "1920x" with parse error
- [x] Rejects "0x1080" with validation error
- [x] Serializes back to "WxH" string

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
- [x] Existing YAML configs (without new fields) parse successfully
- [x] New fields are omitted from serialized output when using defaults (`skip_serializing_if`)
- [x] `with_defaults()` creates a properly configured device
- [x] `to_target_spec()` returns correct values with overrides and defaults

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
- [x] Updated config file parses without errors
- [x] All three devices have correct resolution/fps settings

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
- [x] All tests pass with `cargo test --lib -p device_manager` (102 total, 17 story 9.1 tests)

## Verification
- [x] Load the updated sample config and verify all fields parse correctly — `make check` passes
- [x] Verify that an existing config without new fields loads without errors (backward compatibility) — `test_backward_compatible_config_parsing` passes
- [x] CPU measurement unchanged from current state (this story only adds config, no pipeline changes yet)
- [x] All 102 device_manager tests pass, including 17 new story 9.1 tests

## Dev Agent Record

### Implementation Plan
Added three optional fields to `ConfigDevice` (`preferred_format`, `target_resolution`, `target_fps`) along with supporting types (`CaptureFormat` enum, `TargetResolution` struct, `TargetSpec` struct). Also added `ConfigDevice::with_defaults()`, `.to_target_spec()`, and `.preferred_format()` helper methods. Updated `DeviceRegistry::save_to_config()` to populate new fields as `None`. Added 17 unit tests covering serialization roundtrips, alias handling, parse errors, defaults, skip_serializing_if behavior, and backward compatibility.

### Debug Log
- **Build env issue**: Host linker broken (missing crtbeginS.o, libgcc). Resolved by using Podman container (`make build`, `make check`).
- **Test fix**: `test_target_resolution_parse_invalid` for "1920x" expected "Invalid width" but actual error was "Invalid height" (empty string after x parses as valid width, fails on height). Fixed test assertion.
- **Registry breakage**: `DeviceRegistry::save_to_config()` struct initializer missing new fields. Added `preferred_format: None`, `target_resolution: None`, `target_fps: None` to maintain backward compatibility.

### Completion Notes
Story 9.1 complete. All acceptance criteria satisfied:
1. `CaptureFormat` enum with NV12/YUYV/MJPG values, FromStr parsing, serde serialize/deserialize — all working
2. `TargetResolution` struct with "WxH" parsing, validation (zero dimensions rejected), serde roundtrip — all working
3. `ConfigDevice` updated with 3 optional fields + helper methods — all working
4. `sample_config.yaml` updated with 3 device examples using new fields + legacy device example
5. 17 unit tests added and passing (102 total for device_manager crate)
6. `DeviceRegistry::save_to_config()` patched to include new fields as None

### File List
- `device_manager/src/config.rs` — Modified: Added CaptureFormat enum, TargetResolution struct, TargetSpec struct, 3 new optional fields to ConfigDevice, helper methods (with_defaults, to_target_spec, preferred_format), 17 new unit tests
- `device_manager/src/registry.rs` — Modified: Added new optional fields to ConfigDevice initializer in save_to_config()
- `sample_config.yaml` — Modified: Replaced placeholder devices with 3 real device examples using new fields + legacy device example
- `_bmad-output/project-context.md` — Updated: Expanded containerized build section with accurate Podman/Makefile details, rust:1.95 base image

### Change Log
- Added CaptureFormat enum (NV12/YUYV/MJPG) with FromStr and serde support — 2026-05-12
- Added TargetResolution struct with "WxH" parsing and validation — 2026-05-12
- Added TargetSpec struct for capture negotiation — 2026-05-12
- Added 3 optional fields to ConfigDevice (preferred_format, target_resolution, target_fps) — 2026-05-12
- Added ConfigDevice::with_defaults(), .to_target_spec(), .preferred_format() helpers — 2026-05-12
- Updated DeviceRegistry::save_to_config() to include new fields — 2026-05-12
- Updated sample_config.yaml with real device examples — 2026-05-12
- Added 17 unit tests for story 9.1 types and behavior — 2026-05-12

## v6 record frontmatter

```yaml
title: 'Per-Device Config Schema Update'
type: 'feature'
created: '2026-05-12'
status: 'done'
baseline_commit: ''
context: []
```
