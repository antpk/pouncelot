//! # Pipeline Configuration
//!
//! Defines `PipelineConfig` — the configuration parameters for the video
//! capture and processing pipeline. Used by `VideoCapture` and the
//! application layer to control frame rate, buffer pool size, and
//! latency targets.

use serde::{Deserialize, Serialize};

/// YUV color range for the GPU fragment shader conversion.
///
/// Controls whether the capture device sends limited-range (16-235/16-240)
/// or full-range (0-255) YUV data. The shader applies the appropriate
/// remapping to convert to full-range RGB for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum YuvColorRange {
    /// Full-range (0-255): no conversion needed.
    /// Use for capture devices that send full-range data.
    #[default]
    Full,
    /// Limited-range (Y: 16-235, UV: 16-240):
    /// shader applies limited→full remapping.
    /// Use for standard BT.709 video (broadcast TV range).
    Limited,
}

/// Configuration for the video capture pipeline.
///
/// Controls frame rate, buffer pool capacity, and latency targets.
/// All fields have sensible defaults — override only what you need.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PipelineConfig {
    /// Target frames per second for capture.
    /// Valid range: [1, 120].
    #[serde(default = "default_fps")]
    pub fps: u32,

    /// Number of buffers in the zero-copy pool.
    /// Valid range: [1, 64].
    #[serde(default = "default_buffer_count")]
    pub buffer_count: u32,

    /// Target latency in milliseconds from capture to display.
    /// Valid range: [1, 100].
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
    ///
    /// # Returns
    ///
    /// `Ok(())` if all values are valid, or `Err(ValidationError)` with
    /// a list of specific validation issues.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_config_default_is_valid() {
        let config = PipelineConfig::default();
        assert_eq!(config.fps, 60);
        assert_eq!(config.buffer_count, 4);
        assert_eq!(config.latency_target_ms, 15);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn pipeline_config_custom_values() {
        let config = PipelineConfig {
            fps: 30,
            buffer_count: 8,
            latency_target_ms: 10,
        };
        assert_eq!(config.fps, 30);
        assert_eq!(config.buffer_count, 8);
        assert_eq!(config.latency_target_ms, 10);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn pipeline_config_serde_roundtrip() {
        let config = PipelineConfig {
            fps: 120,
            buffer_count: 16,
            latency_target_ms: 5,
        };

        let yaml = serde_yaml_ng::to_string(&config).expect("serialize PipelineConfig");
        let deserialized: PipelineConfig =
            serde_yaml_ng::from_str(&yaml).expect("deserialize PipelineConfig");

        assert_eq!(deserialized.fps, config.fps);
        assert_eq!(deserialized.buffer_count, config.buffer_count);
        assert_eq!(deserialized.latency_target_ms, config.latency_target_ms);
    }

    #[test]
    fn pipeline_config_yaml_parse() {
        let yaml = r#"
fps: 30
buffer_count: 8
latency_target_ms: 20
"#;

        let config: PipelineConfig =
            serde_yaml_ng::from_str(yaml).expect("parse PipelineConfig from yaml");

        assert_eq!(config.fps, 30);
        assert_eq!(config.buffer_count, 8);
        assert_eq!(config.latency_target_ms, 20);
    }

    #[test]
    fn pipeline_config_yaml_defaults_when_fields_missing() {
        let yaml = r#"
fps: 24
"#;

        let config: PipelineConfig =
            serde_yaml_ng::from_str(yaml).expect("parse PipelineConfig with partial yaml");

        assert_eq!(config.fps, 24);
        assert_eq!(config.buffer_count, 4); // default
        assert_eq!(config.latency_target_ms, 15); // default
    }

    #[test]
    fn pipeline_config_validation_rejects_fps_too_low() {
        let config = PipelineConfig {
            fps: 0,
            buffer_count: 4,
            latency_target_ms: 15,
        };
        let errors = config.validate().unwrap_err();
        assert!(errors.len() >= 1);
        assert!(errors[0].contains("fps"));
    }

    #[test]
    fn pipeline_config_validation_rejects_fps_too_high() {
        let config = PipelineConfig {
            fps: 121,
            buffer_count: 4,
            latency_target_ms: 15,
        };
        let errors = config.validate().unwrap_err();
        assert!(errors.len() >= 1);
        assert!(errors[0].contains("fps"));
    }

    #[test]
    fn pipeline_config_validation_rejects_buffer_count_zero() {
        let config = PipelineConfig {
            fps: 60,
            buffer_count: 0,
            latency_target_ms: 15,
        };
        let errors = config.validate().unwrap_err();
        assert!(errors.len() >= 1);
        assert!(errors[0].contains("buffer_count"));
    }

    #[test]
    fn pipeline_config_validation_rejects_buffer_count_too_high() {
        let config = PipelineConfig {
            fps: 60,
            buffer_count: 65,
            latency_target_ms: 15,
        };
        let errors = config.validate().unwrap_err();
        assert!(errors.len() >= 1);
        assert!(errors[0].contains("buffer_count"));
    }

    #[test]
    fn pipeline_config_validation_rejects_latency_too_high() {
        let config = PipelineConfig {
            fps: 60,
            buffer_count: 4,
            latency_target_ms: 101,
        };
        let errors = config.validate().unwrap_err();
        assert!(errors.len() >= 1);
        assert!(errors[0].contains("latency_target_ms"));
    }

    #[test]
    fn pipeline_config_validation_rejects_multiple_errors() {
        let config = PipelineConfig {
            fps: 0,
            buffer_count: 100,
            latency_target_ms: 200,
        };
        let errors = config.validate().unwrap_err();
        assert_eq!(errors.len(), 3);
    }

    #[test]
    fn pipeline_config_boundary_values_valid() {
        let config = PipelineConfig {
            fps: 1,
            buffer_count: 1,
            latency_target_ms: 1,
        };
        assert!(config.validate().is_ok());

        let config = PipelineConfig {
            fps: 120,
            buffer_count: 64,
            latency_target_ms: 100,
        };
        assert!(config.validate().is_ok());
    }
}
