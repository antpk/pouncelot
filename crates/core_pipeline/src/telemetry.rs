/// Latency telemetry module for measuring and reporting pipeline latency.
///
/// This module provides infrastructure to measure input-to-photon latency
/// and output via telemetry. The system reports current latency (ms) via
/// stdout and validates the <= 15ms end-to-end latency target.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::fs::OpenOptions;
use std::io::Write;
use std::time::Instant;

/// Pipeline stages where latency is measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Stage {
    /// When the frame is read from V4L2/FFmpeg (capture start).
    CaptureStart,
    /// When the frame data is fully available after capture completes.
    CaptureEnd,
    /// When the frame exits the pipeline (ready for display).
    PipelineEnd,
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> std::fmt::Result {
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
    /// Serialize the report to a pretty-printed JSON string.
    pub fn to_json(&self) -> String {
        match serde_json::to_string_pretty(self) {
            Ok(s) => s,
            Err(e) => {
                log::error!("telemetry: failed to serialize report to JSON: {}", e);
                String::new()
            }
        }
    }

    /// Serialize the report to a single-line JSON string (for JSONL file output).
    pub fn to_json_line(&self) -> String {
        match serde_json::to_string(self) {
            Ok(s) => s,
            Err(e) => {
                log::error!("telemetry: failed to serialize report to JSON line: {}", e);
                String::new()
            }
        }
    }
}

/// A recorded frame measurement with its assigned frame ID.
#[derive(Debug)]
pub struct FrameRecord {
    /// Unique monotonically-increasing frame identifier.
    pub frame_id: u64,
    /// The pipeline stage that was recorded.
    pub stage: Stage,
    /// Timestamp of the measurement.
    pub timestamp: Instant,
}

/// Thread-safe latency logger that accumulates latency samples keyed by frame ID.
///
/// Uses HashMap<u64, Instant> for correct frame-level alignment even when
/// stages drop or add frames independently (unlike Vec index alignment).
pub struct LatencyLogger {
    /// Frame ID → timestamp mapping per stage. Only frames with entries in ALL
    /// three maps are included in the report (correct correlation).
    capture_start: HashMap<u64, Instant>,
    capture_end: HashMap<u64, Instant>,
    pipeline_end: HashMap<u64, Instant>,
    /// Monotonically increasing frame counter. Uses AtomicU64 for thread-safe
    /// increment without locking the entire logger.
    next_frame_id: std::sync::atomic::AtomicU64,
}

impl LatencyLogger {
    /// Create a new empty LatencyLogger.
    pub fn new() -> Self {
        Self {
            capture_start: HashMap::new(),
            capture_end: HashMap::new(),
            pipeline_end: HashMap::new(),
            next_frame_id: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Record a measurement with an auto-incrementing frame ID.
    ///
    /// Each call generates a unique frame ID, ensuring correct correlation
    /// between frames even when different stages record different numbers of
    /// samples (e.g., dropped frames in the pipeline).
    ///
    /// Returns the FrameRecord for tracking/frame-ID reuse if needed downstream.
    pub fn record(&mut self, stage: Stage, timestamp: Instant) -> FrameRecord {
        let frame_id = self.next_frame_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        match stage {
            Stage::CaptureStart => {
                self.capture_start.insert(frame_id, timestamp);
            }
            Stage::CaptureEnd => {
                self.capture_end.insert(frame_id, timestamp);
            }
            Stage::PipelineEnd => {
                self.pipeline_end.insert(frame_id, timestamp);
            }
        }
        FrameRecord { frame_id, stage, timestamp }
    }

    /// Compute a latency report using frame-ID intersection.
    ///
    /// Only frames present in ALL three stage maps are included. This ensures
    /// correct alignment even when frames are dropped or stages record different
    /// numbers of samples.
    pub fn compute_report(&self) -> LatencyReport {
        // Find frame IDs present in all three maps for correct correlation
        let common_ids: Vec<u64> = self.capture_start.keys()
            .filter(|id| self.capture_end.contains_key(id) && self.pipeline_end.contains_key(id))
            .copied()
            .collect();

        let mut total_ms = 0.0;
        let mut capture_ms = 0.0;
        let mut pipeline_ms = 0.0;

        for &frame_id in &common_ids {
            let start = self.capture_start[&frame_id];
            let end = self.capture_end[&frame_id];
            let pipeline_end = self.pipeline_end[&frame_id];

            let capture_delta = (end - start).as_secs_f64() * 1000.0;
            let pipeline_delta = (pipeline_end - end).as_secs_f64() * 1000.0;
            let total = (pipeline_end - start).as_secs_f64() * 1000.0;

            capture_ms += capture_delta;
            pipeline_ms += pipeline_delta;
            total_ms += total;
        }

        let sample_count = common_ids.len();
        if sample_count > 0 {
            capture_ms /= sample_count as f64;
            pipeline_ms /= sample_count as f64;
            total_ms /= sample_count as f64;
        }

        let timestamp_iso8601 = format_utc_timestamp_millis(std::time::SystemTime::now());

        let mut stages = HashMap::new();
        stages.insert("capture_start".to_string(), 0.0);
        stages.insert("capture_end".to_string(), capture_ms);
        stages.insert("pipeline_end".to_string(), total_ms);

        LatencyReport {
            total_ms,
            capture_ms,
            pipeline_ms,
            sample_count,
            timestamp_iso8601,
            stages,
        }
    }

    /// Print latency summary to stdout in a parseable format.
    pub fn report_to_stdout(&self) {
        let report = self.compute_report();
        let output = format!(
            "=== Latency Report ===\n\
             Sample Count: {}\n\
             Capture MS: {:.3}\n\
             Pipeline MS: {:.3}\n\
             Total MS: {:.3}\n\
             Timestamp: {}\n\
             ======================
            ",
            report.sample_count,
            report.capture_ms,
            report.pipeline_ms,
            report.total_ms,
            report.timestamp_iso8601
        );
        // Print to both stdout and stderr for maximum visibility
        eprint!("{}", output);
    }

    /// Append a JSONL (JSON Lines) report to the specified file path.
    ///
    /// Creates the file if it doesn't exist, appends otherwise.
    pub fn flush_to_file(&self, path: &str) -> std::io::Result<()> {
        let report = self.compute_report();
        let json_line = report.to_json_line();

        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        writeln!(file, "{}", json_line)?;
        Ok(())
    }

    /// Get a human-readable summary for logging.
    pub fn summary(&self) -> String {
        let report = self.compute_report();
        format!(
            "latency_frames={} capture_ms={:.3} pipeline_ms={:.3} total_ms={:.3}",
            report.sample_count, report.capture_ms, report.pipeline_ms, report.total_ms
        )
    }

    /// Allocate a new unique frame ID without recording any stage.
    ///
    /// Call this once per video frame in the capture thread. The returned
    /// ID should be passed to `record_with_frame_id()` for all three
    /// stages (CaptureStart, CaptureEnd, PipelineEnd) to ensure correct
    /// cross-thread correlation.
    pub fn allocate_frame_id(&mut self) -> u64 {
        self.next_frame_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    /// Record a measurement with an explicit frame ID.
    ///
    /// Use this when sharing a frame ID across stages from different
    /// threads (e.g., capture thread → window thread). The frame ID is
    /// allocated once via `allocate_frame_id()` and passed to all three
    /// stage recordings for correct correlation in `compute_report()`.
    pub fn record_with_frame_id(&mut self, stage: Stage, frame_id: u64, timestamp: Instant) {
        match stage {
            Stage::CaptureStart => {
                self.capture_start.insert(frame_id, timestamp);
            }
            Stage::CaptureEnd => {
                self.capture_end.insert(frame_id, timestamp);
            }
            Stage::PipelineEnd => {
                self.pipeline_end.insert(frame_id, timestamp);
            }
        }
    }

    /// Compact the internal HashMaps after a report is written.
    ///
    /// Clears all stage maps and resets the frame counter. Call this
    /// after `compute_report()` + `flush_to_file()` / `report_to_stdout()`
    /// to prevent unbounded memory growth during long sessions.
    /// At 60 FPS for 1 hour = ~216k entries per map; compacting keeps
    /// only the current report's data (~N entries where N = samples since last flush).
    pub fn compact(&mut self) {
        self.capture_start.clear();
        self.capture_end.clear();
        self.pipeline_end.clear();
        self.next_frame_id.store(0, std::sync::atomic::Ordering::Relaxed);
    }

    /// Get the number of recorded samples per stage (for debugging).
    pub fn sample_counts(&self) -> (usize, usize, usize) {
        (
            self.capture_start.len(),
            self.capture_end.len(),
            self.pipeline_end.len(),
        )
    }
}

impl Default for LatencyLogger {
    fn default() -> Self {
        Self::new()
    }
}

/// Formats `time` as UTC text with the same shape chrono's
/// `%Y-%m-%dT%H:%M:%S%.3fZ` produced, e.g. `2026-12-28T06:03:10.961Z`.
/// Milliseconds are cut off, never rounded. Times before the Unix epoch
/// format as the calendar date and time they fall on and never panic.
fn format_utc_timestamp_millis(time: std::time::SystemTime) -> String {
    let (secs, millis) = match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_millis() as i64),
        Err(e) => {
            let d = e.duration();
            (-(d.as_secs() as i64), -(d.subsec_millis() as i64))
        }
    };
    let total_millis = secs.saturating_mul(1000).saturating_add(millis);
    let days = total_millis.div_euclid(86_400_000);
    let day_millis = total_millis.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let hour = day_millis / 3_600_000;
    let minute = (day_millis / 60_000) % 60;
    let second = (day_millis / 1000) % 60;
    let milli = day_millis % 1000;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
}

/// Calendar date (year, month, day) `days` days after 1970-01-01 in the
/// proleptic Gregorian calendar; correct for negative days too.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = (z - era * 146_097) as u32; // [0, 146096]
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (year + i64::from(month <= 2), month, day)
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
        let r0 = logger.record(Stage::CaptureStart, t1);
        let r1 = logger.record(Stage::CaptureEnd, t1);
        let r2 = logger.record(Stage::PipelineEnd, t1);

        // Frame IDs should be monotonically increasing (one per call)
        assert_eq!(r0.frame_id, 0);
        assert_eq!(r1.frame_id, 1);
        assert_eq!(r2.frame_id, 2);

        let report = logger.compute_report();
        // All three frames have different IDs → no common frame in all stages
        assert_eq!(report.sample_count, 0);
    }

    #[test]
    fn test_latency_logger_frame_correlation() {
        // When the same frame ID appears in all three maps, it's correlated.
        // Simulates: CaptureStart(id=5), CaptureEnd(id=5), PipelineEnd(id=5)
        let mut logger = LatencyLogger::new();
        let t0 = Instant::now() + std::time::Duration::from_millis(2);

        // Manually insert same frame ID across all stages (simulating shared frame tracking)
        logger.capture_start.insert(100, t0);
        logger.capture_end.insert(100, t0 + std::time::Duration::from_millis(5));
        logger.pipeline_end.insert(100, t0 + std::time::Duration::from_millis(8));

        let report = logger.compute_report();
        assert_eq!(report.sample_count, 1);
        assert!((report.capture_ms - 5.0).abs() < 0.01);
        assert!((report.pipeline_ms - 3.0).abs() < 0.01);
        assert!((report.total_ms - 8.0).abs() < 0.01);
    }

    #[test]
    fn test_frame_id_based_alignment_with_dropped_frames() {
        // Verify that frame-ID alignment correctly handles dropped frames.
        // Frame 1 is missing PipelineEnd — should be excluded from report.
        let mut logger = LatencyLogger::new();
        let base = Instant::now();

        // Frames 0, 2: all stages present (same frame ID for all 3)
        logger.capture_start.insert(0, base);
        logger.capture_end.insert(0, base + std::time::Duration::from_millis(5));
        logger.pipeline_end.insert(0, base + std::time::Duration::from_millis(8));

        // Frame 1: only CaptureStart + CaptureEnd (dropped in pipeline)
        logger.capture_start.insert(1, base + std::time::Duration::from_millis(16));
        logger.capture_end.insert(1, base + std::time::Duration::from_millis(22));

        // Frame 2: all stages
        logger.capture_start.insert(2, base + std::time::Duration::from_millis(32));
        logger.capture_end.insert(2, base + std::time::Duration::from_millis(39));
        logger.pipeline_end.insert(2, base + std::time::Duration::from_millis(43));

        let report = logger.compute_report();
        assert_eq!(report.sample_count, 2, "Only frames 0 and 2 should be included");

        // Frame 0: capture=5ms, pipeline=3ms, total=8ms
        // Frame 2: capture=7ms, pipeline=4ms, total=11ms
        // Average capture = (5+7)/2 = 6.0, pipeline = (3+4)/2 = 3.5, total = (8+11)/2 = 9.5
        assert!((report.capture_ms - 6.0).abs() < 0.01);
        assert!((report.pipeline_ms - 3.5).abs() < 0.01);
        assert!((report.total_ms - 9.5).abs() < 0.01);
    }

    #[test]
    fn test_compute_report_empty() {
        let logger = LatencyLogger::new();
        let report = logger.compute_report();
        assert_eq!(report.sample_count, 0);
        assert_eq!(report.total_ms, 0.0);
    }

    #[test]
    fn test_stage_display() {
        assert_eq!(format!("{}", Stage::CaptureStart), "capture_start");
        assert_eq!(format!("{}", Stage::CaptureEnd), "capture_end");
        assert_eq!(format!("{}", Stage::PipelineEnd), "pipeline_end");
    }

    #[test]
    fn test_report_json_output() {
        let mut logger = LatencyLogger::new();
        // Use same frame ID across stages (simulating shared frame tracking)
        let t0 = Instant::now() + std::time::Duration::from_millis(2);
        logger.capture_start.insert(1, t0);
        logger.capture_end.insert(1, t0 + std::time::Duration::from_millis(5));
        logger.pipeline_end.insert(1, t0 + std::time::Duration::from_millis(8));

        let report = logger.compute_report();
        let json = report.to_json();
        assert!(json.contains("total_ms"));
        assert!(json.contains("capture_ms"));
        assert!(json.contains("pipeline_ms"));
        assert!(json.contains("sample_count"));
    }

    #[test]
    fn test_summary_format() {
        let mut logger = LatencyLogger::new();
        // Insert a matching set of frames
        let t0 = Instant::now() + std::time::Duration::from_millis(5);
        logger.capture_start.insert(1, t0);
        logger.capture_end.insert(1, t0 + std::time::Duration::from_millis(3));
        logger.pipeline_end.insert(1, t0 + std::time::Duration::from_millis(8));

        let summary = logger.summary();
        assert!(summary.contains("latency_frames=1"));
        assert!(summary.contains("total_ms="));
    }

    #[test]
    fn test_file_flush_creates_and_appends() {
        use std::fs;
        let mut logger = LatencyLogger::new();
        // Insert a matching set of frames
        let t0 = Instant::now() + std::time::Duration::from_millis(5);
        logger.capture_start.insert(1, t0);
        logger.capture_end.insert(1, t0 + std::time::Duration::from_millis(3));
        logger.pipeline_end.insert(1, t0 + std::time::Duration::from_millis(8));

        let test_path = "/tmp/test_telemetry_11-4.jsonl";
        // Remove if exists
        let _ = fs::remove_file(test_path);

        // First flush creates the file
        assert!(logger.flush_to_file(test_path).is_ok());
        let content = fs::read_to_string(test_path).unwrap();
        assert!(!content.is_empty());

        // Second flush appends
        logger.capture_start.insert(2, t0);
        logger.capture_end.insert(2, t0 + std::time::Duration::from_millis(3));
        logger.pipeline_end.insert(2, t0 + std::time::Duration::from_millis(8));
        assert!(logger.flush_to_file(test_path).is_ok());

        let content = fs::read_to_string(test_path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2, "Should have two JSONL entries");

        // Clean up
        let _ = fs::remove_file(test_path);
    }

    #[test]
    fn test_format_utc_timestamp_known_values() {
        fn at(millis: i64) -> std::time::SystemTime {
            if millis >= 0 {
                std::time::UNIX_EPOCH + std::time::Duration::from_millis(millis as u64)
            } else {
                std::time::UNIX_EPOCH - std::time::Duration::from_millis(-millis as u64)
            }
        }
        // Epoch itself.
        assert_eq!(format_utc_timestamp_millis(at(0)), "1970-01-01T00:00:00.000Z");
        // A leap day.
        assert_eq!(
            format_utc_timestamp_millis(at(1_835_440_496_789)),
            "2028-02-29T12:34:56.789Z"
        );
        // 2100 is not a leap year: 28 Feb is followed by 1 Mar.
        assert_eq!(
            format_utc_timestamp_millis(at(4_107_542_399_999)),
            "2100-02-28T23:59:59.999Z"
        );
        assert_eq!(
            format_utc_timestamp_millis(at(4_107_542_400_000)),
            "2100-03-01T00:00:00.000Z"
        );
        // The last millisecond of a year.
        assert_eq!(
            format_utc_timestamp_millis(at(1_830_297_599_999)),
            "2027-12-31T23:59:59.999Z"
        );
    }

    #[test]
    fn test_format_utc_timestamp_before_epoch_does_not_panic() {
        // 500 ms before the epoch: the date rolls back, no panic.
        assert_eq!(
            format_utc_timestamp_millis(
                std::time::UNIX_EPOCH - std::time::Duration::from_millis(500)
            ),
            "1969-12-31T23:59:59.500Z"
        );
        // Two full days before the epoch.
        assert_eq!(
            format_utc_timestamp_millis(
                std::time::UNIX_EPOCH - std::time::Duration::from_millis(172_800_000)
            ),
            "1969-12-30T00:00:00.000Z"
        );
    }

    #[test]
    fn test_sample_counts() {
        let mut logger = LatencyLogger::new();
        assert_eq!(logger.sample_counts(), (0, 0, 0));

        logger.capture_start.insert(1, Instant::now());
        logger.capture_end.insert(1, Instant::now());
        assert_eq!(logger.sample_counts(), (1, 1, 0));

        logger.pipeline_end.insert(1, Instant::now());
        assert_eq!(logger.sample_counts(), (1, 1, 1));

        // Add more frames
        logger.capture_start.insert(2, Instant::now());
        logger.capture_end.insert(2, Instant::now());
        logger.pipeline_end.insert(2, Instant::now());
        assert_eq!(logger.sample_counts(), (2, 2, 2));
    }
}
