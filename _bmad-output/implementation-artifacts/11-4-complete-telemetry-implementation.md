# Story 11.4: Complete Telemetry Implementation — Wire PipelineEnd + Periodic Flush (PRD FR14)

## Story
**ID:** 11.4
**Key:** 11-4-complete-telemetry-implementation
**Title:** Complete telemetry implementation — wire PipelineEnd timestamps + periodic flush to stdout and file
**Status:** backlog
**Priority:** P1 — Required for production baseline
**Estimated Effort:** Low–Medium (3–5h)
**Dependencies:** None

## Acceptance Criteria
- [ ] `LatencyLogger::record(Stage::CaptureEnd, ...)` is called at the end of each frame capture in the pipeline
- [ ] `LatencyLogger::record(Stage::PipelineEnd, ...)` is called just before frames are presented for display
- [ ] Frame IDs (sequence numbers) are used to correlate samples — not index alignment alone
- [ ] Telemetry flushes periodically every ~10 seconds to stdout in parseable format
- [ ] Optional: telemetry data written to `~/.config/project-x/telemetry.json` for post-hoc analysis
- [ ] The telemetry module is gated behind a `features = ["telemetry"]` cargo feature (not compiled by default)
- [ ] No performance regression — telemetry measurement overhead < 10µs per frame when active
- [ ] All existing tests pass

## Description
The telemetry infrastructure (`core_pipeline/src/telemetry.rs`) is partially implemented: the `LatencyLogger` can record timestamps at three stages (CaptureStart, CaptureEnd, PipelineEnd) and compute reports. However, only CaptureStart timestamps are being recorded — CaptureEnd and PipelineEnd are never wired into the actual capture/render pipeline. This means no real latency data flows through the system.

The PRD (FR14) requires: "System can report current latency (ms) via stdout or a telemetry file" and "Benchmarking tool can validate the ≤ 15ms target." Currently, there is no live reporting — only a manual `run_benchmark()` function that simulates work with `sleep()`.

Additionally, the `LatencyLogger` currently aligns samples by array index (i-th CaptureStart ↔ i-th CaptureEnd), which breaks if any stage records more or fewer timestamps than another. This story should switch to frame-ID-based alignment for correctness.

### Key Questions for Refinement (from Epic 11)
- **Should telemetry write to a persistent file?** Yes — optional, gated by feature flag. Path: `~/.config/project-x/telemetry.jsonl` (JSON Lines, one report per line).
- **Should the flush interval be hardcoded or config-driven?** Hardcoded at 10 seconds for now (FR14 says "periodic"). Configurable in a future story if needed.
- **Frame IDs vs index alignment?** Must use frame IDs (monotonically increasing counter) — index alignment is unreliable under dropped frames.

### Implementation Guidance

#### Part A: Wire CaptureEnd Recording
In the capture loop (likely `core_pipeline/src/v4l2_capture.rs` or wherever frames are consumed from FFmpeg/V4L2), after a frame is fully captured but before conversion begins:

```rust
// After frame capture complete, before swscale conversion:
if telemetry_logger.is_some() {
    telemetry_logger.as_mut().unwrap().record(Stage::CaptureEnd, Instant::now());
}
```

The `LatencyLogger` should be passed through the pipeline. Options:
- Add as a field on the capture loop state struct
- Use an `Option<Arc<Mutex<LatencyLogger>>>` shared with the main thread for reporting

#### Part B: Wire PipelineEnd Recording
Just before frames are submitted for display (in `windowing/src/window.rs` or wherever the final frame is presented):

```rust
// After wgpu render pass, before swap_chain.present():
if telemetry_logger.is_some() {
    telemetry_logger.as_mut().unwrap().record(Stage::PipelineEnd, Instant::now());
}
```

#### Part C: Frame-ID-Based Alignment
Replace the current `Vec<Instant>` index alignment with a map keyed by frame ID:

```rust
pub struct LatencyLogger {
    /// Frame ID → timestamp mapping per stage.
    capture_start: HashMap<u64, Instant>,
    capture_end: HashMap<u64, Instant>,
    pipeline_end: HashMap<u64, Instant>,
    next_frame_id: u64,
}

impl LatencyLogger {
    /// Record a measurement with auto-incrementing frame ID.
    pub fn record(&mut self, stage: Stage, timestamp: Instant) -> u64 {
        let frame_id = self.next_frame_id;
        self.next_frame_id += 1;
        match stage {
            Stage::CaptureStart => { self.capture_start.insert(frame_id, timestamp); }
            Stage::CaptureEnd => { self.capture_end.insert(frame_id, timestamp); }
            Stage::PipelineEnd => { self.pipeline_end.insert(frame_id, timestamp); }
        }
        frame_id
    }

    /// Compute report using frame-ID intersection (not index alignment).
    pub fn compute_report(&self) -> LatencyReport {
        // Find frame IDs present in ALL three maps
        let common_ids: Vec<u64> = self.capture_start.keys()
            .filter(|id| self.capture_end.contains_key(id) && self.pipeline_end.contains_key(id))
            .copied()
            .collect();
        
        // ... compute deltas using frame IDs for correct alignment
    }
}
```

#### Part D: Periodic Flush to stdout and File
Add a periodic flush mechanism. Use a separate reporting thread or an event-driven approach:

Option 1 — Main-thread periodic check (simpler, low overhead):
```rust
// In the main loop or render loop:
static LAST_REPORT: AtomicU64 = AtomicU64::new(0);
let now_ms = Instant::now().duration_since(UNIX_EPOCH).as_millis();
if now_ms - LAST_REPORT.load(Ordering::Relaxed) > 10_000 {
    if LAST_REPORT.compare_exchange(
        now_ms.saturating_sub(10_000), now_ms, Ordering::Relaxed, Ordering::Relaxed
    ).is_ok() {
        telemetry_logger.report_to_stdout();
        if let Some(path) = &telemetry_file_path {
            let report = telemetry_logger.compute_report();
            // Append to JSON Lines file
            fs::OpenOptions::new().create(true).append(true).open(path)?;
        }
    }
}
```

Option 2 — Dedicated reporting thread (better separation):
- Spawn a thread that sleeps for 10 seconds, wakes up, reports, loops.
- Use `Arc<Mutex<LatencyLogger>>` shared with the capture/render threads.

#### Part E: Feature Gate
Wrap telemetry in the `telemetry` cargo feature:
```rust
// Cargo.toml (core_pipeline):
[features]
default = []
telemetry = ["chrono"]  // chrono for ISO timestamps if not already a dep

// source code:
#[cfg(feature = "telemetry")]
mod telemetry;
```

### Files to Touch
- `core_pipeline/src/telemetry.rs` — Frame-ID alignment, file output, report method
- `core_pipeline/src/v4l2_capture.rs` — Wire CaptureEnd recording
- `windowing/src/window.rs` — Wire PipelineEnd recording (before present)
- `core_pipeline/Cargo.toml` — Add `chrono` feature dep if needed
- `cli_interface/src/main.rs` — Initialize telemetry logger, pass to pipeline
- Potentially: `Makefile` — Add `make benchmark` target

### Known Context
- The `LatencyLogger` already exists in `core_pipeline/src/telemetry.rs` with record() and compute_report().
- Only CaptureStart is currently being recorded (if at all).
- The pipeline flow is: V4L2 capture → FFmpeg decode → YUV420P→RGBA8 conversion → wgpu texture upload → render pass → swap chain present.
- Feature flags use `#[cfg(feature = "...")]`. The project already has a telemetry feature for tests.
- Telemetry overhead must be < 10µs — use `AtomicU64` for frame IDs, avoid heap allocs in the hot path.
