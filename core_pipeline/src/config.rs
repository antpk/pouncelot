//! Pipeline configuration — re-exported from the canonical crate.

pub use pouncelot_config::{PipelineConfig, YuvColorRange};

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
    fn pipeline_config_yaml_parse() {
        // Each case: (name, yaml, expected fps, buffer_count, latency_target_ms).
        let cases: Vec<(&str, &str, u32, u32, u32)> = vec![
            ("all fields present", "fps: 30\nbuffer_count: 8\nlatency_target_ms: 20\n", 30, 8, 20),
            // Missing fields fall back to their serde defaults (4 buffers, 15 ms).
            ("only fps given, the rest default", "fps: 24\n", 24, 4, 15),
        ];

        for (name, yaml, fps, buffer_count, latency_target_ms) in cases {
            let config: PipelineConfig = serde_yaml_ng::from_str(yaml)
                .unwrap_or_else(|e| panic!("{name}: parse PipelineConfig from yaml: {e}"));

            assert_eq!(config.fps, fps, "{name}: fps");
            assert_eq!(config.buffer_count, buffer_count, "{name}: buffer_count");
            assert_eq!(
                config.latency_target_ms, latency_target_ms,
                "{name}: latency_target_ms"
            );
        }
    }

    #[test]
    fn pipeline_config_validation_rejects_bad_values() {
        // Each case: (name, config, expected error count, field named in the
        // first error). The last row is the one config that is invalid in all
        // three fields at once.
        let cases: Vec<(&str, PipelineConfig, usize, &str)> = vec![
            ("fps too low", PipelineConfig { fps: 0, buffer_count: 4, latency_target_ms: 15 }, 1, "fps"),
            ("fps too high", PipelineConfig { fps: 121, buffer_count: 4, latency_target_ms: 15 }, 1, "fps"),
            ("buffer_count zero", PipelineConfig { fps: 60, buffer_count: 0, latency_target_ms: 15 }, 1, "buffer_count"),
            ("buffer_count too high", PipelineConfig { fps: 60, buffer_count: 65, latency_target_ms: 15 }, 1, "buffer_count"),
            ("latency too high", PipelineConfig { fps: 60, buffer_count: 4, latency_target_ms: 101 }, 1, "latency_target_ms"),
            ("all three invalid", PipelineConfig { fps: 0, buffer_count: 100, latency_target_ms: 200 }, 3, "fps"),
        ];

        for (name, config, error_count, field) in cases {
            let errors = config.validate().unwrap_err();
            assert_eq!(errors.len(), error_count, "{name}: expected {error_count} error(s), got {errors:?}");
            assert!(
                errors[0].contains(field),
                "{name}: first error should name {field}, got {}",
                errors[0]
            );
        }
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
