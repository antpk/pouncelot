/// Latency telemetry module for measuring and reporting pipeline latency.
///
/// This module provides infrastructure to measure input-to-photon latency
/// and output via telemetry. The system reports current latency (ms) via
/// stdout and validates the <= 15ms end-to-end latency target.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::time::Instant;

/// Pipeline stages where latency is measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Stage {
    /// When the frame is read from V4L2/FFmpeg (capture start).
    CaptureStart,
    /// When the frame data is fully available.
    CaptureEnd,
    /// When the frame exits the pipeline (ready for display).
    PipelineEnd,
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stage::CaptureStart => write!(f, "capture_start"),
            Stage::CaptureEnd => write!(f, "capture_end"),
            Stage::PipelineEnd => write!(f, "pipeline_end"),
        }
    }
}

/// Latency report with per-stage deltas and total latency.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatencyReport {
    /// Total latency in milliseconds.
    pub total_ms: f64,
    /// Capture latency in milliseconds.
    pub capture_ms: f64,
    /// Pipeline latency in milliseconds.
    pub pipeline_ms: f64,
    /// Number of samples in this report.
    pub sample_count: usize,
    /// Timestamp of this report in ISO 8601 format.
    pub timestamp_iso8601: String,
    /// Stage timestamps keyed by stage name.
    pub stages: HashMap<String, f64>,
}

impl LatencyReport {
    /// Write the latency report to a JSON file.
    pub fn write_to_file(&self, path: &str) -> std::io::Result<()> {
        let content = serde_json::to_string_pretty(self)?;
        fs::write(path, content)?;
        Ok(())
    }

    /// Serialize the report to a JSON string.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// Thread-safe latency logger that accumulates latency samples.
pub struct LatencyLogger {
    capture_start_times: Vec<Instant>,
    capture_end_times: Vec<Instant>,
    pipeline_end_times: Vec<Instant>,
}

impl LatencyLogger {
    /// Create a new empty LatencyLogger.
    pub fn new() -> Self {
        Self {
            capture_start_times: Vec::new(),
            capture_end_times: Vec::new(),
            pipeline_end_times: Vec::new(),
        }
    }

    /// Record a measurement point at a specific stage.
    pub fn record(&mut self, stage: Stage, timestamp: Instant) {
        match stage {
            Stage::CaptureStart => {
                self.capture_start_times.push(timestamp);
            }
            Stage::CaptureEnd => {
                self.capture_end_times.push(timestamp);
            }
            Stage::PipelineEnd => {
                self.pipeline_end_times.push(timestamp);
            }
        }
    }

    /// Compute a latency report from recorded samples.
    pub fn compute_report(&self) -> LatencyReport {
        let min_samples = self
            .capture_start_times
            .len()
            .min(self.capture_end_times.len())
            .min(self.pipeline_end_times.len());

        let mut total_ms = 0.0;
        let mut capture_ms = 0.0;
        let mut pipeline_ms = 0.0;

        for i in 0..min_samples {
            let start = self.capture_start_times[i];
            let end = self.capture_end_times[i];
            let pipeline_end = self.pipeline_end_times[i];

            let capture_delta = (end - start).as_secs_f64() * 1000.0;
            let pipeline_delta = (pipeline_end - end).as_secs_f64() * 1000.0;
            let total = (pipeline_end - start).as_secs_f64() * 1000.0;

            capture_ms += capture_delta;
            pipeline_ms += pipeline_delta;
            total_ms += total;
        }

        if min_samples > 0 {
            capture_ms /= min_samples as f64;
            pipeline_ms /= min_samples as f64;
            total_ms /= min_samples as f64;
        }

        let now = chrono::Utc::now();
        let timestamp_iso8601 = now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();

        let mut stages = HashMap::new();
        stages.insert("capture_start".to_string(), 0.0);
        stages.insert("capture_end".to_string(), capture_ms);
        stages.insert("pipeline_end".to_string(), total_ms);

        LatencyReport {
            total_ms,
            capture_ms,
            pipeline_ms,
            sample_count: min_samples,
            timestamp_iso8601,
            stages,
        }
    }

    /// Print latency summary to stdout in a parseable format.
    pub fn report_to_stdout(&self) {
        let report = self.compute_report();
        println!("=== Latency Report ===");
        println!("Sample Count: {}", report.sample_count);
        println!("Capture MS: {:.3}", report.capture_ms);
        println!("Pipeline MS: {:.3}", report.pipeline_ms);
        println!("Total MS: {:.3}", report.total_ms);
        println!("Timestamp: {}", report.timestamp_iso8601);
        println!("======================");
    }
}

/// Re-export LatencyStats from benchmark module (deduplication).
pub use crate::benchmark::LatencyStats;

/// Validate against the <= 15ms target using p99 latency.
pub use crate::benchmark::validate_target;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_latency_logger_records_timestamps() {
        let mut logger = LatencyLogger::new();

        let t1 = Instant::now();
        logger.record(Stage::CaptureStart, t1);
        logger.record(Stage::CaptureEnd, t1);
        logger.record(Stage::PipelineEnd, t1);

        let report = logger.compute_report();
        assert_eq!(report.sample_count, 1);
        assert_eq!(report.stages.len(), 3);
        assert!(report.stages.contains_key(&String::from("capture_start")));
        assert!(report.stages.contains_key(&String::from("capture_end")));
        assert!(report.stages.contains_key(&String::from("pipeline_end")));
    }

    #[test]
    fn test_latency_logger_zero_delta_same_timestamp() {
        let mut logger = LatencyLogger::new();
        let t = Instant::now();

        logger.record(Stage::CaptureStart, t);
        logger.record(Stage::CaptureEnd, t);
        logger.record(Stage::PipelineEnd, t);

        let report = logger.compute_report();
        assert_eq!(report.sample_count, 1);
        assert_eq!(report.capture_ms, 0.0);
        assert_eq!(report.pipeline_ms, 0.0);
        assert_eq!(report.total_ms, 0.0);
    }

    #[test]
    fn test_validate_target_pass() {
        let stats = LatencyStats {
            min: 5.0,
            max: 14.0,
            mean: 10.0,
            p50: 10.0,
            p95: 13.0,
            p99: 14.0,
            sample_count: 100,
        };
        assert!(validate_target(&stats));
    }

    #[test]
    fn test_validate_target_fail() {
        let stats = LatencyStats {
            min: 5.0,
            max: 20.0,
            mean: 12.0,
            p50: 12.0,
            p95: 18.0,
            p99: 20.0,
            sample_count: 100,
        };
        assert!(!validate_target(&stats));
    }

    #[test]
    fn test_validate_target_boundary() {
        let stats = LatencyStats {
            min: 5.0,
            max: 15.0,
            mean: 10.0,
            p50: 10.0,
            p95: 14.0,
            p99: 15.0,
            sample_count: 100,
        };
        assert!(validate_target(&stats));
    }

    #[test]
    fn test_latency_stats_default() {
        let stats = LatencyStats::default();
        assert_eq!(stats.min, f64::MAX);
        assert_eq!(stats.max, f64::MIN);
        assert_eq!(stats.mean, 0.0);
        assert_eq!(stats.p50, 0.0);
        assert_eq!(stats.p95, 0.0);
        assert_eq!(stats.p99, 0.0);
        assert_eq!(stats.sample_count, 0);
    }

    #[test]
    fn test_stage_display() {
        assert_eq!(format!("{}", Stage::CaptureStart), "capture_start");
        assert_eq!(format!("{}", Stage::CaptureEnd), "capture_end");
        assert_eq!(format!("{}", Stage::PipelineEnd), "pipeline_end");
    }
}
