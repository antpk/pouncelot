/// Minimal telemetry types for cross-crates pipeline-end recording.
///
/// This module provides the Stage enum used by WindowManager to record
/// PipelineEnd timestamps. The actual logger is shared from main.rs via callbacks.

use std::time::Instant;

/// Pipeline stages where latency is measured — mirrors core_pipeline::telemetry::Stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// When the frame is read from V4L2/FFmpeg (capture start).
    CaptureStart,
    /// When the frame data is fully available after capture completes.
    CaptureEnd,
    /// When the frame exits the pipeline (ready for display).
    PipelineEnd,
}

/// Callback signature for recording telemetry measurements from WindowManager.
///
/// The `frame_id` parameter is a monotonically increasing identifier allocated
/// once per video frame in the capture thread. Passing it through to all three
/// stage recordings (CaptureStart, CaptureEnd, PipelineEnd) ensures correct
/// cross-thread correlation in `compute_report()`.
pub type TelemetryRecorder = Box<dyn Fn(Stage, u64, Instant) + Send>;
