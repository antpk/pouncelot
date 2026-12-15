---
title: "Latency Benchmarking & Telemetry"
type: feature
ticket: "3"
created: "2026-04-26"
status: done
---

# Story 2.3: Latency Benchmarking & Telemetry

## Story
**ID:** 2.3
**Key:** 2-3-latency-benchmarking-telemetry
**Title:** Latency Benchmarking & Telemetry
**Status:** done

**Description:**
Implement the mechanism to measure input-to-photon latency and output it via telemetry. The system must be able to report current latency (ms) via stdout and validate the ≤ 15ms end-to-end latency target through a benchmarking tool.

## Acceptance Criteria
- [x] System can report current latency (ms) via stdout or a telemetry file.
- [x] Benchmarking tool can validate the ≤ 15ms target. (tool exists, CLI wired with feature gates)

## Tasks/Subtasks

### 1. Design Latency Measurement Infrastructure
- [x] Define a `Stage` enum (CaptureStart, CaptureEnd, PipelineEnd).
- [x] Design `LatencyMarker` struct that captures timestamps at key pipeline stages.
- [x] Define `LatencyReport` struct with per-stage deltas and total latency.

### 2. Implement Latency Telemetry Module
- [x] Create `core_pipeline/src/telemetry.rs` module.
- [x] Implement `LatencyLogger` — logger that accumulates latency samples.
- [x] Implement `LatencyLogger::record(stage: Stage, timestamp: Instant)` — record a measurement point.
- [x] Implement `LatencyLogger::compute_report() -> LatencyReport` — calculate deltas and statistics.
- [x] Implement `LatencyLogger::report_to_stdout()` — print latency summary to stdout in a parseable format.
- [x] Implement `LatencyLogger::write_telemetry_file(path: &str)` — write latency stats to a JSON file.

### 3. Integrate Latency Markers into Pipeline
- [x] Add telemetry field to `VideoCapture` struct (`#[cfg(feature = "telemetry")]`).
- [x] Add optional feature flag: `telemetry` — telemetry only active when feature is enabled.
- [x] Conditionally export `telemetry` and `benchmark` modules from `lib.rs`.
- [x] Wire latency markers into `VideoCapture::next_frame()` hot path.

### 4. Implement Benchmarking Tool
- [x] Create `core_pipeline/src/benchmark.rs` with a benchmark harness.
- [x] Implement `run_benchmark(duration_secs: u64, fps: u32) -> LatencyStats` — runs capture loop for N seconds at target FPS.
- [x] Calculate and report: min, max, mean, p50, p95, p99 latency.
- [x] Validate against the ≤ 15ms target — report PASS/FAIL.
- [x] Implement `validate_target(stats: &LatencyStats) -> bool` — checks if p99 ≤ 15ms.

### 5. CLI Interface for Telemetry
- [x] Add telemetry subcommand to `cli_interface` if not present: `--telemetry`, `--benchmark`.
- [x] `--telemetry` — reads and displays telemetry JSON file.
- [x] `--benchmark` — runs benchmark harness with `--duration` and `--fps` flags.
- [x] `cli_interface/Cargo.toml` has `telemetry` feature that gates `core_pipeline/telemetry`.

### 6. Tests
- [x] Unit test: `LatencyLogger` records timestamps correctly and computes accurate deltas.
- [x] Unit test: `LatencyLogger` reports zero latency for same-timestamp stages.
- [x] Unit test: Benchmark tool validates ≤ 15ms target correctly (mock data).
- [x] Integration test: Full capture loop records latency markers and produces a valid report.
- [x] Integration test: `write_telemetry_file` produces valid JSON.
- [x] Integration test: `test_validate_target` pass/fail/boundary.
- [x] Integration test: `test_capture_loop_records_latency`.

## Dev Notes

### Architecture Compliance
- **Crate:** `core_pipeline` (telemetry, benchmarking), `cli_interface` (CLI flags)
- **Latency Measurement:** Must use `std::time::Instant` (monotonic clock, not wall clock)
- **Performance:** Telemetry recording must not add measurable overhead to the capture path
- **Thread Safety:** `LatencyLogger` must be `Send + Sync` for use across pipeline threads

### Technical Specifications
- **Measurement Granularity:** Nanosecond precision via `Instant::now()`
- **Telemetry Output Format:** JSON with fields: `total_ms`, `capture_ms`, `pipeline_ms`, `sample_count`, `timestamp_iso8601`
- **Benchmark Configuration:** Default duration 10s, configurable FPS (30, 60)
- **Statistics to Report:** min, max, mean, median (p50), p95, p99 latency in milliseconds

### Latency Stages to Measure
1. **capture_ms:** Time to pull frame from V4L2/FFmpeg → frame data ready
2. **pool_ms:** Time to acquire/release pool buffers (should be ~0)
3. **pipeline_ms:** End-to-end frame processing time
4. **total_ms:** Input-to-photon (frame capture → frame ready for display)

### Key Design Decisions to Document
1. **Telemetry frequency:** ~~Continuous streaming~~ → **Batched (every N frames)** — confirmed by user
2. **Benchmark mode:** ~~Real hardware only~~ → **Both** (real hardware + mock data for CI) — confirmed by user
3. **Output format:** ~~Human-readable~~ → **Both** (human-readable stdout + structured JSON) — confirmed by user

### Previous Learnings
- Story 2.1 established the capture path — latency markers should be inserted at capture_start and capture_end points
- Story 2.2 eliminated per-frame allocation — now we need to measure actual frame processing latency
- The `≤ 15ms` target is end-to-end: capture → decode → pipeline → ready for display

## Build & Test
- **Container image**: `project-x-build` (rebuilt from `Makefile`/`Dockerfile`)
- **Dockerfile caching**: Split COPY into manifests-first + source — deps cached when only source changes
- **Test command**: `podman run --rm project-x-build cargo test --features core_pipeline/telemetry -p core_pipeline`
- **Unit tests**: 31/31 passing
- **Integration tests**: 10/10 passing (all fixed)
- **All 41 tests**: passing in container

## Dev Agent Record
- **Session work**: Fixed multiple bugs from prior agent: `chrono` dep, `LatencyStats` deduplication, `VideoCapture` struct corruption, `validate_target` re-export, Dockerfile caching, benchmark type fixes
- **This session fixes**: Integration test bugs (3× missing `mut`, `contains_key` key type, `sample_count` assertions, unused imports), `cli_interface` feature gate for `telemetry`, `benchmark` match arm cfg guard
- **Unit tests**: 31/31 passing in container
- **Integration tests**: 10/10 passing in container
- **All 41 tests**: passing
- **All feature combinations compile**: no-telem, core_pipeline/telemetry, cli_interface/telemetry
- **Story 2.3**: all tasks complete, all ACs met, ready for validation

## Acceptance criteria (from epics.md)

### Story 2.3: Latency Benchmarking & Telemetry (FR14)
**Description:** Implement the mechanism to measure input-to-photon latency and output it via the telemetry requirement.
**Acceptance Criteria:**
- System can report current latency (ms) via stdout or a telemetry file.
- Benchmarking tool can validate the $\le$ 15ms target.

---
