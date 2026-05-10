/// Trigger latency tracking for input-to-photon measurements.
///
/// Provides `TriggerLatencyTracker` for measuring the time between
/// a user input (key press) and the corresponding visual update.

use std::time::{Duration, Instant};

use log::debug;
use serde::{Deserialize, Serialize};

/// Latency threshold configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatencyThresholds {
    /// Warning threshold in milliseconds (default: 15ms).
    pub warning_ms: f64,
    /// Critical threshold in milliseconds (default: 50ms).
    pub critical_ms: f64,
}

impl Default for LatencyThresholds {
    fn default() -> Self {
        Self {
            warning_ms: 15.0,
            critical_ms: 50.0,
        }
    }
}

/// Current latency status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum LatencyStatus {
    #[default]
    Normal,
    Warning,
    Critical,
}

impl std::fmt::Display for LatencyThresholds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "warning={}ms, critical={}ms", self.warning_ms, self.critical_ms)
    }
}

/// A single latency measurement sample.
#[derive(Debug, Clone)]
pub struct TriggerLatencySample {
    /// Timestamp of the trigger (input event).
    pub trigger_time: Instant,
    /// Timestamp of the response (visual update).
    pub response_time: Instant,
    /// Latency in milliseconds.
    pub latency_ms: f64,
    /// Status of the measurement.
    pub status: LatencyStatus,
}

/// Latency measurement report.
#[derive(Debug, Clone, Serialize)]
pub struct TriggerLatencyReport {
    /// Number of samples collected.
    pub sample_count: u64,
    /// Average latency in milliseconds.
    pub avg_latency_ms: f64,
    /// Minimum latency in milliseconds.
    pub min_latency_ms: f64,
    /// Maximum latency in milliseconds.
    pub max_latency_ms: f64,
    /// P95 latency in milliseconds.
    pub p95_latency_ms: f64,
    /// P99 latency in milliseconds.
    pub p99_latency_ms: f64,
    /// Number of warnings.
    pub warning_count: u64,
    /// Number of critical measurements.
    pub critical_count: u64,
}

/// Trigger latency tracker.
///
/// Measures the time between a user input event and the corresponding
/// visual update (frame render). Reports latency statistics.
pub struct TriggerLatencyTracker {
    /// Thresholds for warning/critical classification.
    thresholds: LatencyThresholds,
    /// Samples collected so far.
    samples: Vec<TriggerLatencySample>,
    /// Last trigger time (for measuring response latency).
    last_trigger: Option<Instant>,
    /// Maximum number of samples to keep (for memory efficiency).
    max_samples: usize,
}

impl Default for TriggerLatencyTracker {
    fn default() -> Self {
        Self {
            thresholds: LatencyThresholds::default(),
            samples: Vec::new(),
            last_trigger: None,
            max_samples: 1000,
        }
    }
}

impl TriggerLatencyTracker {
    /// Create a new `TriggerLatencyTracker` with custom thresholds.
    pub fn with_thresholds(thresholds: LatencyThresholds) -> Self {
        Self {
            thresholds,
            ..Default::default()
        }
    }

    /// Record a trigger event (e.g., key press).
    pub fn record_trigger(&mut self) {
        self.last_trigger = Some(Instant::now());
    }

    /// Record a transition event (used for feed switching latency).
    pub fn record_transition(&mut self, trigger_time: Instant) {
        self.last_trigger = Some(trigger_time);
    }

    /// Record a response event (e.g., frame render).
    ///
    /// This calculates the latency since the last trigger event
    /// and stores the measurement.
    pub fn record_response(&mut self) {
        if let Some(trigger_time) = self.last_trigger {
            let response_time = Instant::now();
            let latency = response_time.duration_since(trigger_time).as_secs_f64() * 1000.0;

            let status = if latency > self.thresholds.critical_ms {
                LatencyStatus::Critical
            } else if latency > self.thresholds.warning_ms {
                LatencyStatus::Warning
            } else {
                LatencyStatus::Normal
            };

            let sample = TriggerLatencySample {
                trigger_time,
                response_time,
                latency_ms: latency,
                status,
            };

            debug!(
                "Trigger latency: {:.2}ms ({:?})",
                latency, status
            );

            self.samples.push(sample);

            // Trim old samples
            if self.samples.len() > self.max_samples {
                self.samples.drain(..self.samples.len() - self.max_samples);
            }
        }
    }

    /// Get the current report of latency statistics.
    pub fn report(&self) -> TriggerLatencyReport {
        if self.samples.is_empty() {
            return TriggerLatencyReport {
                sample_count: 0,
                avg_latency_ms: 0.0,
                min_latency_ms: 0.0,
                max_latency_ms: 0.0,
                p95_latency_ms: 0.0,
                p99_latency_ms: 0.0,
                warning_count: 0,
                critical_count: 0,
            };
        }

        let mut latencies: Vec<f64> = self.samples.iter().map(|s| s.latency_ms).collect();
        latencies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        let sample_count = latencies.len() as u64;
        let avg = latencies.iter().sum::<f64>() / latencies.len() as f64;
        let min = latencies[0];
        let max = *latencies.last().unwrap();

        let p95_idx = (latencies.len() as f64 * 0.95) as usize;
        let p99_idx = (latencies.len() as f64 * 0.99) as usize;
        let p95 = latencies.get(p95_idx).copied().unwrap_or(max);
        let p99 = latencies.get(p99_idx).copied().unwrap_or(max);

        let warning_count = self.samples.iter()
            .filter(|s| s.status == LatencyStatus::Warning)
            .count() as u64;
        let critical_count = self.samples.iter()
            .filter(|s| s.status == LatencyStatus::Critical)
            .count() as u64;

        TriggerLatencyReport {
            sample_count,
            avg_latency_ms: avg,
            min_latency_ms: min,
            max_latency_ms: max,
            p95_latency_ms: p95,
            p99_latency_ms: p99,
            warning_count,
            critical_count,
        }
    }

    /// Measure the latency of a closure and record the result.
    pub fn measure<F, R>(&mut self, f: F) -> R
    where
        F: FnOnce() -> R,
    {
        let start = Instant::now();
        let result = f();
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;

        debug!("Measured: {:.2}ms", elapsed);

        result
    }
}

/// Measure the latency of a closure and return the elapsed time.
pub fn measure_trigger_latency<F, R>(f: F) -> (R, Duration)
where
    F: FnOnce() -> R,
{
    let start = Instant::now();
    let result = f();
    let elapsed = start.elapsed();
    (result, elapsed)
}
