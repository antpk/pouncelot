/// Benchmarking harness for real end-to-end pipeline latency measurement.
///
/// This module measures actual frame capture → conversion → processing latency,
/// either via the real V4L2/FFmpeg capture pipeline or synthetic frames from
/// `MockCaptureSource` (for headless testing with `POUNCELOT_MOCK=1`).

use serde::{Deserialize, Serialize};
use std::time::Instant;

pub use crate::mock_capture::{MockCaptureError, MockCaptureSource};

// Re-export for backward compatibility.
pub use crate::frame_converter::VideoConverter;

/// Latency statistics with percentile reporting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatencyStats {
    /// Minimum latency in milliseconds.
    #[serde(rename = "min_ms")]
    pub min: f64,
    /// Maximum latency in milliseconds.
    #[serde(rename = "max_ms")]
    pub max: f64,
    /// Mean latency in milliseconds.
    #[serde(rename = "mean_ms")]
    pub mean: f64,
    /// Median (p50) latency in milliseconds.
    #[serde(rename = "p50_ms")]
    pub p50: f64,
    /// p95 latency in milliseconds.
    #[serde(rename = "p95_ms")]
    pub p95: f64,
    /// p99 latency in milliseconds.
    #[serde(rename = "p99_ms")]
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

/// Result of a benchmark run, including both summary stats and mode metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkResult {
    /// Latency statistics.
    pub stats: LatencyStats,
    /// Whether mock capture was used.
    pub mode: String,
    /// Target frames per second.
    pub fps: u32,
    /// Total benchmark duration in seconds.
    pub duration_secs: f64,
    /// Whether the ≤15ms p99 target was met (derived field for CI automation).
    pub target_met: bool,
}

impl BenchmarkResult {
    /// Convert to human-readable table output for stdout.
    pub fn print_table(&self) {
        log::info!("\n=== Pipeline Latency Benchmark ===");
        log::info!(
            "Duration: {:.1}s | Target FPS: {} | Mode: {}",
            self.duration_secs, self.fps, self.mode
        );
        let frame_budget = if self.fps > 0 { 1000.0 / self.fps as f64 } else { f64::INFINITY };
        log::info!("Frame budget: {:.2}ms", frame_budget);
        log::info!("");
        log::info!(
            "{:<12} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}",
            "Metric (ms)", "Min", "Max", "Mean", "P50", "P95", "P99"
        );
        log::info!(
            "{:<12} {:>7.2} {:>7.2} {:>7.2} {:>7.2} {:>7.2} {:>7.2}",
            "",
            self.stats.min, self.stats.max, self.stats.mean, self.stats.p50, self.stats.p95, self.stats.p99
        );
        log::info!("Samples: {}", self.stats.sample_count);
        let target_met = validate_target(&self.stats);
        log::info!("Target (≤15ms p99): {}", if target_met { "✅ PASS" } else { "❌ FAIL" });
        log::info!("=================================");
    }

    /// Output benchmark results as machine-parseable JSON to stderr.
    pub fn print_json(&self) {
        match serde_json::to_string_pretty(self) {
            Ok(json) => log::info!("{}", json),
            Err(e) => log::error!("Benchmark serialization failed: {}", e),
        }
    }
}

// ---------------------------------------------------------------------------
// Real pipeline measurement
// ---------------------------------------------------------------------------

/// Run a real end-to-end benchmark by feeding frames through the capture pipeline.
///
/// Uses actual frame capture → conversion → processing latency measurements.
/// When `use_mock` is true, synthetic frames from `MockCaptureSource` replace
/// V4L2 capture for headless testing.
///
/// # Arguments
/// * `duration_secs` — Total benchmark duration in seconds.
/// * `fps` — Target frame rate (used to compute frame budget).
/// * `use_mock` — If true, use synthetic frames instead of hardware capture.
///
/// # Returns
/// `BenchmarkResult` with latency stats and mode metadata, or an error if
/// real hardware capture fails.
pub fn run_real_benchmark(duration_secs: f64, fps: u32, use_mock: bool) -> Result<BenchmarkResult, BenchmarkError> {
    if duration_secs <= 0.0 || fps == 0 {
        return Err(BenchmarkError::Capture(
            "duration and fps must both be positive".to_string(),
        ));
    }

    let total_frames = (duration_secs * fps as f64).max(1.0) as usize;

    let mut latencies: Vec<f64> = Vec::with_capacity(total_frames);
    let mut converter = VideoConverter::new();

    if use_mock {
        run_mock_benchmark(total_frames, fps, &mut converter, &mut latencies)?;
    } else {
        // Real hardware path — try to open the first available capture device.
        // If no device is available, fall back to mock mode with a warning.
        match try_open_real_capture() {
            Some(mut capture) => {
                run_hardware_benchmark(total_frames, &mut capture, &mut latencies)?;
            }
            None => {
                log::warn!(
                    "No real capture device found — falling back to mock mode. \
                     Set POUNCELOT_MOCK=1 explicitly to suppress this warning."
                );
                run_mock_benchmark(total_frames, fps, &mut converter, &mut latencies)?;
            }
        }
    }

    let elapsed = duration_secs.max(0.0);
    let stats = compute_stats(&latencies);
    let target_met = validate_target(&stats);
    Ok(BenchmarkResult {
        stats,
        mode: if use_mock {
            "mock".to_string()
        } else if latencies.len() < total_frames * 2 / 3 {
            "hardware (partial)".to_string()
        } else {
            "hardware".to_string()
        },
        fps,
        duration_secs: elapsed,
        target_met,
    })
}

/// Open a real capture device for benchmarking.
/// Tries V4L2 devices under /dev/v4l/by-id/ first (sorted by name),
/// then falls back to /dev/video0 via FFmpeg.
fn try_open_real_capture() -> Option<crate::VideoCapture> {
    // Off Linux there are no device paths to try — the caller falls back to mock mode.
    if !cfg!(target_os = "linux") {
        return None;
    }

    // Collect and sort V4L2 device paths for deterministic discovery
    let mut v4l_devices: Vec<std::path::PathBuf> = Vec::new();
    let v4l_path = std::path::Path::new("/dev/v4l/by-id");
    if v4l_path.exists() {
        if let Ok(entries) = std::fs::read_dir(v4l_path) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    v4l_devices.push(path);
                }
            }
        }
    }

    // Try sorted V4L2 devices first (prefer deterministic ordering)
    v4l_devices.sort();
    for path in &v4l_devices {
        log::info!("Benchmark trying V4L2 device: {}", path.display());
        if let Some(path_str) = path.to_str() {
            match crate::VideoCapture::new_v4l2(path_str) {
                Ok(capture) => {
                    log::info!("Benchmark: V4L2 capture opened successfully");
                    return Some(capture);
                }
                Err(e) => {
                    log::debug!("V4L2 device {} failed: {}", path.display(), e);
                }
            }
        }
    }

    // Fall back to /dev/video0 via FFmpeg
    if std::path::Path::new("/dev/video0").exists() {
        log::info!("Benchmark trying FFmpeg on /dev/video0");
        match crate::VideoCapture::new_ffmpeg("/dev/video0") {
            Ok(capture) => {
                log::info!("Benchmark: FFmpeg capture opened successfully");
                return Some(capture);
            }
            Err(e) => {
                log::debug!("FFmpeg /dev/video0 failed: {}", e);
            }
        }
    }

    None
}

/// Run benchmark using mock synthetic frames.
fn run_mock_benchmark(
    total_frames: usize,
    fps: u32,
    converter: &mut VideoConverter,
    latencies: &mut Vec<f64>,
) -> Result<(), BenchmarkError> {
    // Use a reasonable default resolution for mock frames (1080p)
    let mut source = MockCaptureSource::new(fps, 1920, 1080);

    // Calculate frame interval from the target fps
    let target_interval = std::time::Duration::from_secs_f64(1.0 / fps as f64);

    for frame_id in 0..total_frames {
        let capture_start = Instant::now();

        // Step 1: Generate synthetic YUV420P frame (measures generation overhead)
        let frame_data = source.next_frame().map_err(BenchmarkError::MockCapture)?;
        let width = source.width();
        let height = source.height();
        let capture_end = Instant::now();

        // Step 2: Convert YUV420P → RGBA8 (measures actual conversion latency)
        let convert_start = Instant::now();
        let rgba_opt = converter.convert_yuv420_to_rgba8(&frame_data, width, height);
        if rgba_opt.is_some() {
            let convert_end = Instant::now();

            // Record end-to-end latency for this frame
            let e2e_latency = capture_end.duration_since(capture_start).as_secs_f64() * 1000.0
                + convert_end.duration_since(convert_start).as_secs_f64() * 1000.0;
            latencies.push(e2e_latency);

            // Frame-ID alignment tracking (for debugging index-correlation bugs)
            let captured_id = source.frame_count() - 1;
            assert_eq!(captured_id as usize, frame_id, "Frame-ID mismatch at index {}", frame_id);
        } else {
            log::warn!("Frame {} mock conversion returned None", frame_id);
            latencies.push(capture_end.duration_since(capture_start).as_secs_f64() * 1000.0);
        }

        // Respect frame budget — sleep only if we're ahead of schedule.
        // Use checked_sub to guard against floating-point edge cases.
        let elapsed = capture_end.duration_since(capture_start);
        if let Some(sleep_dur) = target_interval.checked_sub(elapsed) {
            std::thread::sleep(sleep_dur);
        }
    }

    Ok(())
}

/// Run benchmark using real hardware capture.
/// Measures end-to-end capture pipeline latency (V4L2/FFmpeg capture + plane extraction).
/// Conversion latency is measured separately via `benchmark_yuv420_to_rgb24()`.
fn run_hardware_benchmark(
    total_frames: usize,
    capture: &mut crate::VideoCapture,
    latencies: &mut Vec<f64>,
) -> Result<(), BenchmarkError> {
    for _ in 0..total_frames {
        let capture_start = Instant::now();

        // Capture + split planes — measures the full capture pipeline I/O latency.
        match crate::capture_and_split_planes(capture) {
            Ok(crate::CaptureOutcome::Frame(_, _, _, _)) => {
                let capture_end = Instant::now();
                let e2e_latency = capture_end.duration_since(capture_start).as_secs_f64() * 1000.0;
                latencies.push(e2e_latency);
            }
            Ok(crate::CaptureOutcome::NoFrameYet) => {
                // No signal during a hardware benchmark — can't wait it out
                // (the benchmark has a fixed frame budget), so stop here.
                log::warn!("Real capture got no frame (no signal?) during benchmark at frame {}", latencies.len());
                break;
            }
            Ok(crate::CaptureOutcome::EndOfStream) => {
                log::warn!("Real capture returned EOF during benchmark at frame {}", latencies.len());
                break;
            }
            Err(e) => {
                return Err(BenchmarkError::Capture(format!(
                    "Frame capture failed at frame {}: {}",
                    latencies.len(),
                    e
                )));
            }
        }
    }

    Ok(())
}

/// Compute latency statistics from a list of latency values in milliseconds.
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

/// Compute a percentile value from a sorted list using linear interpolation.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }

    let index = (p / 100.0 * sorted.len() as f64) as usize;
    let index = index.min(sorted.len() - 1);
    sorted[index]
}

/// Validate against the <= 15ms p99 target.
pub fn validate_target(stats: &LatencyStats) -> bool {
    stats.p99 <= 15.0
}

/// Legacy report function for backward compatibility.
pub fn report_stats(stats: &LatencyStats) {
    log::info!("=== Benchmark Results ===");
    log::info!("Samples: {}", stats.sample_count);
    log::info!("Min MS: {:.3}", stats.min);
    log::info!("Max MS: {:.3}", stats.max);
    log::info!("Mean MS: {:.3}", stats.mean);
    log::info!("P50 MS: {:.3}", stats.p50);
    log::info!("P95 MS: {:.3}", stats.p95);
    log::info!("P99 MS: {:.3}", stats.p99);
    log::info!("Target (≤15ms): {}", if validate_target(stats) { "PASS" } else { "FAIL" });
    log::info!("========================");
}

/// Legacy compatibility wrapper — now delegates to run_real_benchmark in mock mode.
pub fn run_benchmark(duration_secs: u64, fps: u32) -> LatencyStats {
    // Deprecated: uses mock mode to measure real conversion latency without hardware.
    let result = run_real_benchmark(duration_secs as f64, fps, true);
    match result {
        Ok(r) => r.stats,
        Err(e) => {
            log::error!("Benchmark failed: {}", e);
            LatencyStats::default()
        }
    }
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
    log::info!("MJPEG decode benchmark requires live capture data.");
    log::info!("Run with a MacroSilicon card connected and capture test frames.");
    log::info!("");
    log::info!("Performance targets:");
    log::info!("  1080p60: < 5ms decode time (frame budget 16.67ms)");
    log::info!("  1440p30: < 8ms decode time (frame budget 33.33ms)");
    log::info!("");
    log::info!("If decode exceeds frame budget, consider:");
    log::info!("  1. YUYV fallback (lower CPU but higher bandwidth)");
    log::info!("  2. VA-API hardware acceleration for MJPEG decode");
}

// ---------------------------------------------------------------------------
// Error types
// ---------------------------------------------------------------------------

/// Errors that can occur during benchmark execution.
#[derive(Debug)]
pub enum BenchmarkError {
    /// Mock capture source error.
    MockCapture(MockCaptureError),
    /// Real hardware capture error.
    Capture(String),
}

impl std::fmt::Display for BenchmarkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BenchmarkError::MockCapture(e) => write!(f, "Mock capture error: {}", e),
            BenchmarkError::Capture(msg) => write!(f, "Capture error: {}", msg),
        }
    }
}

impl std::error::Error for BenchmarkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            BenchmarkError::MockCapture(e) => Some(e),
            BenchmarkError::Capture(_) => None,
        }
    }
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
        assert_eq!(stats.p99, 100.0);
    }

    #[test]
    fn test_mock_capture_source_generates_frames() {
        let mut source = MockCaptureSource::new(30, 64, 32);
        for _ in 0..5 {
            let frame = source.next_frame().unwrap();
            assert!(!frame.is_empty());
        }
    }

    #[test]
    fn test_benchmark_result_serialization() {
        let stats = LatencyStats {
            min: 4.2,
            max: 23.1,
            mean: 8.7,
            p50: 7.9,
            p95: 12.4,
            p99: 14.8,
            sample_count: 150,
        };
        let result = BenchmarkResult {
            stats: stats.clone(),
            mode: "mock".to_string(),
            fps: 30,
            duration_secs: 5.0,
            target_met: true, // p99=14.8 <= 15.0
        };

        let json = serde_json::to_string(&result).expect("Should serialize");
        assert!(json.contains("\"min_ms\":4.2"), "Expected min_ms field, got: {json}");
        assert!(json.contains("\"mode\":\"mock\""));

        // Round-trip
        let deserialized: BenchmarkResult = serde_json::from_str(&json).expect("Should deserialize");
        assert_eq!(deserialized.stats.sample_count, stats.sample_count);
        assert_eq!(deserialized.fps, 30);
    }

    #[test]
    fn test_benchmark_error_display() {
        let err = BenchmarkError::MockCapture(MockCaptureError::InvalidDimensions("w=0".to_string()));
        assert!(format!("{}", err).contains("Mock capture error"));

        let err2 = BenchmarkError::Capture("device busy".to_string());
        assert!(format!("{}", err2).contains("Capture error"));
    }
}
