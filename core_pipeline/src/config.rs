//! Pipeline configuration — re-exported from the canonical crate.

pub use project_x_config::{PipelineConfig, YuvColorRange};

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
