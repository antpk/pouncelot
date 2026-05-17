/// Benchmarking harness for latency measurement.
///
/// This module provides a benchmark harness that runs the capture loop
/// for a configurable duration and reports latency statistics.

use serde::{Deserialize, Serialize};
use std::time::Instant;

/// Latency statistics with percentile reporting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatencyStats {
    /// Minimum latency in milliseconds.
    pub min: f64,
    /// Maximum latency in milliseconds.
    pub max: f64,
    /// Mean latency in milliseconds.
    pub mean: f64,
    /// Median (p50) latency in milliseconds.
    pub p50: f64,
    /// p95 latency in milliseconds.
    pub p95: f64,
    /// p99 latency in milliseconds.
    pub p99: f64,
    /// Number of samples.
    pub sample_count: usize,
}

impl Default for LatencyStats {
    fn default() -> Self {
        Self {
            min: f64::MAX,
            max: f64::MIN,
            mean: 0.0,
            p50: 0.0,
            p95: 0.0,
            p99: 0.0,
            sample_count: 0,
        }
    }
}

/// Run a benchmark for the specified duration and target FPS.
///
/// This function simulates running the capture loop for N seconds at the target FPS,
/// collecting latency samples and computing statistics.
///
/// # Arguments
/// * `duration_secs` — Duration of the benchmark in seconds.
/// * `fps` — Target frames per second.
///
/// # Returns
/// `LatencyStats` with computed latency statistics.
pub fn run_benchmark(duration_secs: u64, fps: u32) -> LatencyStats {
    let _target_interval = std::time::Duration::from_secs(1) / fps as u32;
    let total_samples = duration_secs * (fps as u64);

    let mut latencies: Vec<f64> = Vec::with_capacity(total_samples as usize);

    // Simulate capture loop with realistic latency characteristics
    // In a real implementation, this would hook into the actual capture pipeline
    for _ in 0..total_samples {
        let start = Instant::now();

        // Simulate frame capture latency (0.5-5ms for V4L2/FFmpeg)
        let capture_delay = std::time::Duration::from_micros(500 + (start.elapsed().as_micros() % 4500) as u64);
        std::thread::sleep(capture_delay);

        // Simulate pipeline processing latency (1-10ms)
        let pipeline_delay = std::time::Duration::from_micros(1000 + (start.elapsed().as_micros() % 9000) as u64);
        std::thread::sleep(pipeline_delay);

        let elapsed = start.elapsed().as_secs_f64() * 1000.0; // Convert to ms
        latencies.push(elapsed);
    }

    compute_stats(&latencies)
}

/// Compute latency statistics from a list of latency values.
fn compute_stats(latencies: &[f64]) -> LatencyStats {
    if latencies.is_empty() {
        return LatencyStats::default();
    }

    let mut sorted = latencies.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let min = sorted[0];
    let max = sorted[sorted.len() - 1];
    let mean: f64 = sorted.iter().sum::<f64>() / sorted.len() as f64;

    let p50 = percentile(&sorted, 50.0);
    let p95 = percentile(&sorted, 95.0);
    let p99 = percentile(&sorted, 99.0);

    LatencyStats {
        min,
        max,
        mean,
        p50,
        p95,
        p99,
        sample_count: sorted.len(),
    }
}

/// Compute a percentile value from a sorted list.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }

    let index = (p / 100.0 * sorted.len() as f64) as usize;
    let index = index.min(sorted.len() - 1);
    sorted[index]
}

/// Validate against the <= 15ms target using p99 latency.
pub fn validate_target(stats: &LatencyStats) -> bool {
    stats.p99 <= 15.0
}

/// Report benchmark results to stdout.
pub fn report_stats(stats: &LatencyStats) {
    println!("=== Benchmark Results ===");
    println!("Samples: {}", stats.sample_count);
    println!("Min MS: {:.3}", stats.min);
    println!("Max MS: {:.3}", stats.max);
    println!("Mean MS: {:.3}", stats.mean);
    println!("P50 MS: {:.3}", stats.p50);
    println!("P95 MS: {:.3}", stats.p95);
    println!("P99 MS: {:.3}", stats.p99);
    println!("Target (<=15ms): {}", if validate_target(stats) { "PASS" } else { "FAIL" });
    println!("========================");
}

/// Benchmark MJPEG decode throughput at various resolutions.
///
/// Run with: cargo test --features telemetry -- benchmark_mjpeg_decode_stub
///
/// This is a manual benchmark — requires actual MJPEG frames from the MacroSilicon cards
/// to produce meaningful results. The goal is to confirm that decode at 1080p60 and
/// 1440p30 completes within the frame budget.
///
/// Performance targets:
///   - At 1080p60: ~16.67ms frame budget, MJPEG decode should complete in < 5ms
///   - At 1440p30: ~33.33ms frame budget, MJPEG decode should complete in < 8ms
pub fn benchmark_mjpeg_decode() {
    println!("MJPEG decode benchmark requires live capture data.");
    println!("Run with a MacroSilicon card connected and capture test frames.");
    println!();
    println!("Performance targets:");
    println!("  1080p60: < 5ms decode time (frame budget 16.67ms)");
    println!("  1440p30: < 8ms decode time (frame budget 33.33ms)");
    println!();
    println!("If decode exceeds frame budget, consider:");
    println!("  1. YUYV fallback (lower CPU but higher bandwidth)");
    println!("  2. VA-API hardware acceleration for MJPEG decode");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_stats_empty() {
        let stats = compute_stats(&[]);
        assert_eq!(stats.sample_count, 0);
        assert_eq!(stats.min, f64::MAX);
    }

    #[test]
    fn test_compute_stats_single_value() {
        let latencies = vec![10.0];
        let stats = compute_stats(&latencies);

        assert_eq!(stats.sample_count, 1);
        assert_eq!(stats.min, 10.0);
        assert_eq!(stats.max, 10.0);
        assert_eq!(stats.mean, 10.0);
        assert_eq!(stats.p50, 10.0);
        assert_eq!(stats.p95, 10.0);
        assert_eq!(stats.p99, 10.0);
    }

    #[test]
    fn test_compute_stats_multiple_values() {
        let latencies = vec![5.0, 10.0, 15.0, 20.0, 25.0];
        let stats = compute_stats(&latencies);

        assert_eq!(stats.sample_count, 5);
        assert_eq!(stats.min, 5.0);
        assert_eq!(stats.max, 25.0);
        assert_eq!(stats.mean, 15.0);
        assert_eq!(stats.p50, 15.0);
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
            sample_count: 1000,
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
            sample_count: 1000,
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
            sample_count: 1000,
        };
        assert!(validate_target(&stats));
    }

    #[test]
    fn test_latency_stats_default() {
        let stats = LatencyStats::default();
        assert_eq!(stats.min, f64::MAX);
        assert_eq!(stats.max, f64::MIN);
        assert_eq!(stats.mean, 0.0);
        assert_eq!(stats.sample_count, 0);
    }

    #[test]
    fn test_percentile_edge_cases() {
        assert_eq!(percentile(&[], 50.0), 0.0);
        assert_eq!(percentile(&[10.0], 50.0), 10.0);
        assert_eq!(percentile(&[10.0, 20.0, 30.0], 0.0), 10.0);
        assert_eq!(percentile(&[10.0, 20.0, 30.0], 100.0), 30.0);
    }

    #[test]
    fn test_compute_stats_with_outliers() {
        let mut latencies = vec![10.0; 99];
        latencies.push(100.0); // Outlier
        let stats = compute_stats(&latencies);

        assert_eq!(stats.sample_count, 100);
        assert_eq!(stats.min, 10.0);
        assert_eq!(stats.max, 100.0);
        // p99 should be 100.0 since it's the max value
        assert_eq!(stats.p99, 100.0);
    }
}
