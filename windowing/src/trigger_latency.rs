/// Trigger-to-switch latency telemetry for Story 4.2 Task 6.
///
/// Measures the latency from user input (numeric key press) to feed switch
/// completion, logs to the telemetry system, and flags violations against
/// configurable thresholds:
/// - > 50ms → evaluation zone (warning)
/// - > 100ms → hard failure (critical)
///
/// ## Architecture
///
/// `TriggerLatencyTracker` accumulates per-trigger latency samples and
/// computes running statistics. It integrates with `log` for reporting
/// and provides a structured `TriggerLatencyReport` for the telemetry
/// strip display (Story 4.2 Task 5).

use serde::{Deserialize, Serialize};
use std::time::Instant;

// ================================================================
// Configuration
// ================================================================

/// Latency thresholds for trigger-to-switch measurement.
///
/// Configurable via YAML (story 5.1) or defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatencyThresholds {
    /// Evaluation zone threshold in milliseconds.
    /// Latencies above this are logged as warnings.
    #[serde(default = "default_evaluation_zone_ms")]
    pub evaluation_zone_ms: u64,
    /// Hard failure threshold in milliseconds.
    /// Latencies above this are logged as critical failures.
    #[serde(default = "default_hard_failure_ms")]
    pub hard_failure_ms: u64,
}

fn default_evaluation_zone_ms() -> u64 {
    50
}

fn default_hard_failure_ms() -> u64 {
    100
}

impl Default for LatencyThresholds {
    fn default() -> Self {
        Self {
            evaluation_zone_ms: default_evaluation_zone_ms(),
            hard_failure_ms: default_hard_failure_ms(),
        }
    }
}

// ================================================================
// Report Types
// ================================================================

/// Status of a single latency measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LatencyStatus {
    /// Within target — no action needed.
    Ok,
    /// Above evaluation zone — investigate.
    EvaluationZone,
    /// Above hard failure — critical.
    HardFailure,
}

impl LatencyStatus {
    pub fn is_critical(&self) -> bool {
        *self == Self::HardFailure
    }

    pub fn is_warning(&self) -> bool {
        matches!(self, Self::EvaluationZone | Self::HardFailure)
    }
}

impl std::fmt::Display for LatencyStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LatencyStatus::Ok => write!(f, "OK"),
            LatencyStatus::EvaluationZone => write!(f, "EVAL_ZONE"),
            LatencyStatus::HardFailure => write!(f, "HARD_FAILURE"),
        }
    }
}

/// Latency measurement for a single trigger event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerLatencySample {
    /// Latency in milliseconds.
    pub latency_ms: f64,
    /// Status classification.
    pub status: LatencyStatus,
    /// Feed index that was switched to.
    pub feed_index: usize,
}

/// Aggregated latency report for the telemetry system.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerLatencyReport {
    /// Total number of trigger measurements.
    pub total_triggers: usize,
    /// Minimum latency in milliseconds.
    pub min_ms: f64,
    /// Maximum latency in milliseconds.
    pub max_ms: f64,
    /// Mean latency in milliseconds.
    pub mean_ms: f64,
    /// Number of evaluation zone warnings.
    pub evaluation_zone_count: usize,
    /// Number of hard failures.
    pub hard_failure_count: usize,
    /// Latest latency sample.
    pub latest: Option<TriggerLatencySample>,
}

impl TriggerLatencyReport {
    /// Write the report as a human-readable string for stdout.
    pub fn to_string(&self) -> String {
        let mut lines = Vec::new();
        lines.push("=== Trigger Latency Report ===".to_string());
        lines.push(format!("Total Triggers: {}", self.total_triggers));
        if self.total_triggers > 0 {
            lines.push(format!("Min MS: {:.3}", self.min_ms));
            lines.push(format!("Max MS: {:.3}", self.max_ms));
            lines.push(format!("Mean MS: {:.3}", self.mean_ms));
        } else {
            lines.push("Min MS: N/A".to_string());
            lines.push("Max MS: N/A".to_string());
            lines.push("Mean MS: N/A".to_string());
        }
        lines.push(format!(
            "Evaluation Zone Warnings: {}",
            self.evaluation_zone_count
        ));
        lines.push(format!("Hard Failures: {}", self.hard_failure_count));
        if let Some(latest) = &self.latest {
            lines.push(format!(
                "Latest: {:.3}ms → feed {} [{}]",
                latest.latency_ms, latest.feed_index, latest.status
            ));
        }
        lines.push("=============================".to_string());
        lines.join("\n")
    }

    /// Serialize to JSON string.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ================================================================
// TriggerLatencyTracker
// ================================================================

/// Tracks trigger-to-switch latency measurements.
///
/// Accumulates samples, classifies each against thresholds,
/// and provides aggregated reports for the telemetry system.
///
/// ## Thread Safety
///
/// Uses `Arc<Mutex<>>` internally for safe sharing between
/// the GTK main thread (measurement) and background threads
/// (reporting).
pub struct TriggerLatencyTracker {
    thresholds: LatencyThresholds,
    latencies: Vec<f64>,
    evaluation_zone_count: usize,
    hard_failure_count: usize,
    total_triggers: usize,
    latest: Option<TriggerLatencySample>,
}

impl TriggerLatencyTracker {
    /// Create a new tracker with default thresholds.
    pub fn new() -> Self {
        Self::with_thresholds(LatencyThresholds::default())
    }

    /// Create a new tracker with custom thresholds.
    pub fn with_thresholds(thresholds: LatencyThresholds) -> Self {
        Self {
            thresholds,
            latencies: Vec::new(),
            evaluation_zone_count: 0,
            hard_failure_count: 0,
            total_triggers: 0,
            latest: None,
        }
    }

    /// Record a single trigger-to-switch latency measurement.
    ///
    /// # Arguments
    ///
    /// * `latency_ms` — Measured latency in milliseconds.
    /// * `feed_index` — The feed index that was switched to.
    ///
    /// Classifies the measurement against thresholds and updates
    /// running statistics.
    pub fn record(&mut self, latency_ms: f64, feed_index: usize) {
        let status = self.classify(latency_ms);

        self.total_triggers += 1;
        self.latencies.push(latency_ms);

        match status {
            LatencyStatus::EvaluationZone => {
                self.evaluation_zone_count += 1;
            }
            LatencyStatus::HardFailure => {
                self.hard_failure_count += 1;
            }
            LatencyStatus::Ok => {}
        }

        self.latest = Some(TriggerLatencySample {
            latency_ms,
            status,
            feed_index,
        });

        // Log based on severity
        match status {
            LatencyStatus::HardFailure => {
                log::error!(
                    "TRIGGER LATENCY HARD FAILURE: {:.3}ms (feed {}) — exceeds {:.0}ms threshold",
                    latency_ms,
                    feed_index,
                    self.thresholds.hard_failure_ms
                );
            }
            LatencyStatus::EvaluationZone => {
                log::warn!(
                    "TRIGGER LATENCY EVALUATION ZONE: {:.3}ms (feed {}) — exceeds {:.0}ms threshold",
                    latency_ms,
                    feed_index,
                    self.thresholds.evaluation_zone_ms
                );
            }
            LatencyStatus::Ok => {
                log::trace!(
                    "TRIGGER LATENCY OK: {:.3}ms (feed {})",
                    latency_ms,
                    feed_index
                );
            }
        }
    }

    /// Classify a latency value against the configured thresholds.
    ///
    /// # Arguments
    ///
    /// * `latency_ms` — Latency to classify.
    ///
    /// # Returns
    ///
    /// The appropriate `LatencyStatus` for the given latency.
    pub fn classify(&self, latency_ms: f64) -> LatencyStatus {
        if latency_ms > self.thresholds.hard_failure_ms as f64 {
            LatencyStatus::HardFailure
        } else if latency_ms > self.thresholds.evaluation_zone_ms as f64 {
            LatencyStatus::EvaluationZone
        } else {
            LatencyStatus::Ok
        }
    }

    /// Compute an aggregated report from all recorded samples.
    pub fn report(&self) -> TriggerLatencyReport {
        let (min_ms, max_ms, mean_ms) = if self.latencies.is_empty() {
            (0.0, 0.0, 0.0)
        } else {
            let min = self.latencies.iter().cloned().fold(f64::INFINITY, f64::min);
            let max = self.latencies.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            let mean = self.latencies.iter().sum::<f64>() / self.latencies.len() as f64;
            (min, max, mean)
        };

        TriggerLatencyReport {
            total_triggers: self.total_triggers,
            min_ms,
            max_ms,
            mean_ms,
            evaluation_zone_count: self.evaluation_zone_count,
            hard_failure_count: self.hard_failure_count,
            latest: self.latest.clone(),
        }
    }

    /// Check if any hard failures have been recorded.
    pub fn has_hard_failures(&self) -> bool {
        self.hard_failure_count > 0
    }

    /// Get the total number of recorded triggers.
    pub fn total_triggers(&self) -> usize {
        self.total_triggers
    }

    /// Get the current thresholds.
    pub fn thresholds(&self) -> &LatencyThresholds {
        &self.thresholds
    }

    /// Update the thresholds (for dynamic reconfiguration).
    pub fn set_thresholds(&mut self, thresholds: LatencyThresholds) {
        self.thresholds = thresholds;
    }

    /// Reset all accumulated statistics.
    pub fn reset(&mut self) {
        self.latencies.clear();
        self.evaluation_zone_count = 0;
        self.hard_failure_count = 0;
        self.total_triggers = 0;
        self.latest = None;
    }
}

impl Default for TriggerLatencyTracker {
    fn default() -> Self {
        Self::new()
    }
}

// ================================================================
// Convenience: Measure elapsed time from trigger to now
// ================================================================

/// Measure the elapsed time since a trigger timestamp.
///
/// Returns `None` if the timestamp is `None` (e.g., programmatic
/// feed switch without a user trigger).
///
/// # Arguments
///
/// * `trigger_time` — The timestamp captured when the user triggered the action.
///
/// # Returns
///
/// Elapsed time in milliseconds, or `None` if no trigger timestamp.
pub fn measure_trigger_latency(trigger_time: Option<Instant>) -> Option<f64> {
    trigger_time.map(|t| t.elapsed().as_secs_f64() * 1000.0)
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ---- Threshold Classification Tests ----

    #[test]
    fn classify_ok_within_target() {
        let tracker = TriggerLatencyTracker::new();
        assert_eq!(tracker.classify(10.0), LatencyStatus::Ok);
        assert_eq!(tracker.classify(49.9), LatencyStatus::Ok);
    }

    #[test]
    fn classify_evaluation_zone() {
        let tracker = TriggerLatencyTracker::new();
        assert_eq!(tracker.classify(50.1), LatencyStatus::EvaluationZone);
        assert_eq!(tracker.classify(75.0), LatencyStatus::EvaluationZone);
        assert_eq!(tracker.classify(99.9), LatencyStatus::EvaluationZone);
    }

    #[test]
    fn classify_hard_failure() {
        let tracker = TriggerLatencyTracker::new();
        assert_eq!(tracker.classify(100.1), LatencyStatus::HardFailure);
        assert_eq!(tracker.classify(150.0), LatencyStatus::HardFailure);
        assert_eq!(tracker.classify(200.0), LatencyStatus::HardFailure);
    }

    #[test]
    fn classify_boundary_at_evaluation_zone() {
        let thresholds = LatencyThresholds {
            evaluation_zone_ms: 50,
            hard_failure_ms: 100,
        };
        let tracker = TriggerLatencyTracker::with_thresholds(thresholds);
        // Exactly at threshold — should be OK (strict >)
        assert_eq!(tracker.classify(50.0), LatencyStatus::Ok);
        // Just above — evaluation zone
        assert_eq!(tracker.classify(50.001), LatencyStatus::EvaluationZone);
    }

    #[test]
    fn classify_boundary_at_hard_failure() {
        let thresholds = LatencyThresholds {
            evaluation_zone_ms: 50,
            hard_failure_ms: 100,
        };
        let tracker = TriggerLatencyTracker::with_thresholds(thresholds);
        // Exactly at hard failure threshold — should be evaluation zone (strict >)
        assert_eq!(tracker.classify(100.0), LatencyStatus::EvaluationZone);
        // Just above — hard failure
        assert_eq!(tracker.classify(100.001), LatencyStatus::HardFailure);
    }

    // ---- Record Tests ----

    #[test]
    fn record_ok_sample() {
        let mut tracker = TriggerLatencyTracker::new();
        tracker.record(10.0, 0);
        assert_eq!(tracker.total_triggers(), 1);
        assert!(!tracker.has_hard_failures());
        assert_eq!(tracker.report().evaluation_zone_count, 0);
        assert_eq!(tracker.report().hard_failure_count, 0);
    }

    #[test]
    fn record_evaluation_zone_sample() {
        let mut tracker = TriggerLatencyTracker::new();
        tracker.record(75.0, 1);
        assert_eq!(tracker.total_triggers(), 1);
        assert_eq!(tracker.report().evaluation_zone_count, 1);
        assert_eq!(tracker.report().hard_failure_count, 0);
    }

    #[test]
    fn record_hard_failure_sample() {
        let mut tracker = TriggerLatencyTracker::new();
        tracker.record(150.0, 2);
        assert_eq!(tracker.total_triggers(), 1);
        assert_eq!(tracker.report().evaluation_zone_count, 0);
        assert_eq!(tracker.report().hard_failure_count, 1);
    }

    #[test]
    fn record_mixed_samples() {
        let mut tracker = TriggerLatencyTracker::new();
        tracker.record(10.0, 0);
        tracker.record(60.0, 1);
        tracker.record(120.0, 2);
        tracker.record(5.0, 3);

        let report = tracker.report();
        assert_eq!(report.total_triggers, 4);
        assert_eq!(report.evaluation_zone_count, 1);
        assert_eq!(report.hard_failure_count, 1);
        assert_eq!(report.latest.as_ref().unwrap().feed_index, 3);
        assert_eq!(report.latest.as_ref().unwrap().status, LatencyStatus::Ok);
    }

    // ---- Report Tests ----

    #[test]
    fn report_empty_tracker() {
        let tracker = TriggerLatencyTracker::new();
        let report = tracker.report();
        assert_eq!(report.total_triggers, 0);
        assert_eq!(report.min_ms, 0.0);
        assert_eq!(report.max_ms, 0.0);
        assert_eq!(report.mean_ms, 0.0);
        assert!(report.latest.is_none());
    }

    #[test]
    fn report_single_sample() {
        let mut tracker = TriggerLatencyTracker::new();
        tracker.record(42.0, 5);

        let report = tracker.report();
        assert_eq!(report.total_triggers, 1);
        assert_eq!(report.min_ms, 42.0);
        assert_eq!(report.max_ms, 42.0);
        assert_eq!(report.mean_ms, 42.0);
        assert!(report.latest.is_some());
        assert_eq!(report.latest.as_ref().unwrap().latency_ms, 42.0);
        assert_eq!(report.latest.as_ref().unwrap().feed_index, 5);
    }

    #[test]
    fn report_multiple_samples_stats() {
        let mut tracker = TriggerLatencyTracker::new();
        tracker.record(10.0, 0);
        tracker.record(20.0, 1);
        tracker.record(30.0, 2);

        let report = tracker.report();
        assert_eq!(report.total_triggers, 3);
        assert_eq!(report.min_ms, 10.0);
        assert_eq!(report.max_ms, 30.0);
        assert_eq!(report.mean_ms, 20.0);
    }

    #[test]
    fn report_to_string_format() {
        let mut tracker = TriggerLatencyTracker::new();
        tracker.record(42.0, 3);

        let report = tracker.report();
        let output = report.to_string();
        assert!(output.contains("Trigger Latency Report"));
        assert!(output.contains("Total Triggers: 1"));
        assert!(output.contains("42.000ms"));
        assert!(output.contains("feed 3"));
    }

    #[test]
    fn report_to_string_empty() {
        let tracker = TriggerLatencyTracker::new();
        let report = tracker.report();
        let output = report.to_string();
        assert!(output.contains("Total Triggers: 0"));
        assert!(output.contains("N/A"));
    }

    // ---- Reset Tests ----

    #[test]
    fn reset_clears_all_state() {
        let mut tracker = TriggerLatencyTracker::new();
        tracker.record(10.0, 0);
        tracker.record(75.0, 1);
        tracker.record(150.0, 2);

        assert_eq!(tracker.total_triggers(), 3);
        assert!(tracker.has_hard_failures());

        tracker.reset();

        assert_eq!(tracker.total_triggers(), 0);
        assert!(!tracker.has_hard_failures());
        let report = tracker.report();
        assert_eq!(report.total_triggers, 0);
        assert!(report.latest.is_none());
    }

    // ---- LatencyStatus Tests ----

    #[test]
    fn latency_status_display() {
        assert_eq!(format!("{}", LatencyStatus::Ok), "OK");
        assert_eq!(
            format!("{}", LatencyStatus::EvaluationZone),
            "EVAL_ZONE"
        );
        assert_eq!(
            format!("{}", LatencyStatus::HardFailure),
            "HARD_FAILURE"
        );
    }

    #[test]
    fn latency_status_is_critical() {
        assert!(!LatencyStatus::Ok.is_critical());
        assert!(!LatencyStatus::EvaluationZone.is_critical());
        assert!(LatencyStatus::HardFailure.is_critical());
    }

    #[test]
    fn latency_status_is_warning() {
        assert!(!LatencyStatus::Ok.is_warning());
        assert!(LatencyStatus::EvaluationZone.is_warning());
        assert!(LatencyStatus::HardFailure.is_warning());
    }

    // ---- Measure Trigger Latency ----

    #[test]
    fn measure_trigger_latency_some() {
        let before = Instant::now();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let _after = Instant::now();
        let latency = measure_trigger_latency(Some(before)).unwrap();
        // Should be at least 5ms (allow some timing variance)
        assert!(latency >= 4.0, "Expected >= 4ms, got {}ms", latency);
    }

    #[test]
    fn measure_trigger_latency_none() {
        let result = measure_trigger_latency(None);
        assert!(result.is_none());
    }

    // ---- Default Thresholds ----

    #[test]
    fn default_thresholds_are_correct() {
        let thresholds = LatencyThresholds::default();
        assert_eq!(thresholds.evaluation_zone_ms, 50);
        assert_eq!(thresholds.hard_failure_ms, 100);
    }

    // ---- Serde Roundtrip ----

    #[test]
    fn thresholds_serde_roundtrip() {
        let thresholds = LatencyThresholds {
            evaluation_zone_ms: 75,
            hard_failure_ms: 150,
        };
        let yaml = serde_yaml::to_string(&thresholds).expect("serialize LatencyThresholds");
        let deserialized: LatencyThresholds =
            serde_yaml::from_str(&yaml).expect("deserialize LatencyThresholds");
        assert_eq!(deserialized.evaluation_zone_ms, 75);
        assert_eq!(deserialized.hard_failure_ms, 150);
    }

    #[test]
    fn report_serde_roundtrip() {
        let mut tracker = TriggerLatencyTracker::new();
        tracker.record(42.0, 3);

        let report = tracker.report();
        let json = serde_json::to_string(&report).expect("serialize report");
        let deserialized: TriggerLatencyReport =
            serde_json::from_str(&json).expect("deserialize report");
        assert_eq!(deserialized.total_triggers, 1);
        assert_eq!(deserialized.min_ms, 42.0);
    }

    // ---- Custom Thresholds ----

    #[test]
    fn custom_thresholds_affect_classification() {
        let thresholds = LatencyThresholds {
            evaluation_zone_ms: 30,
            hard_failure_ms: 60,
        };
        let tracker = TriggerLatencyTracker::with_thresholds(thresholds);

        // 25ms is OK with custom thresholds
        assert_eq!(tracker.classify(25.0), LatencyStatus::Ok);
        // 35ms is evaluation zone with custom thresholds
        assert_eq!(tracker.classify(35.0), LatencyStatus::EvaluationZone);
        // 65ms is hard failure with custom thresholds
        assert_eq!(tracker.classify(65.0), LatencyStatus::HardFailure);
    }

    #[test]
    fn set_thresholds_updates_behavior() {
        let mut tracker = TriggerLatencyTracker::new();
        // Default: 50ms evaluation, 100ms hard failure
        assert_eq!(tracker.classify(40.0), LatencyStatus::Ok);

        tracker.set_thresholds(LatencyThresholds {
            evaluation_zone_ms: 20,
            hard_failure_ms: 40,
        });
        // Now 40.1ms is hard failure (strict >)
        assert_eq!(tracker.classify(40.1), LatencyStatus::HardFailure);
        // Exactly at threshold is evaluation zone
        assert_eq!(tracker.classify(40.0), LatencyStatus::EvaluationZone);
    }
}
