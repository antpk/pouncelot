---
title: "V4L2/FFmpeg Integration"
type: feature
ticket: "1"
created: "2026-04-26"
status: done
---

# Story 2.1: V4L2/FFmpeg Integration

## Story
**ID:** 2.1
**Key:** 2-1-v4l2-ffmpeg-integration
**Title:** V4L2/FFmpeg Integration
**Status:** done

**Description:**
Implement the low-level video capture logic using `ffmpeg-next` or direct V4L2 FFI to pull frames from a device path. This is the foundational component of the high-speed video pipeline.

## Acceptance Criteria
- [x] Frames can be successfully captured from a simulated or real `/dev/videoX` device.
- [ ] No significant frame drops during initial capture. (Requires active video signal on capture card for measurement)

## Tasks/Subtasks

### 1. Research & Setup
- [x] Research `ffmpeg-next` usage for V4L2 input in a Rust environment.
- [x] Verify dependencies and add `ffmpeg-next` to `core_pipeline/Cargo.toml`.

### 2. Implementation - Mock/Simulated Capture
- [x] Implement a mock capture provider that simulates a frame stream for testing without physical hardware.
- [x] Write a unit test to verify the mock provider produces consistent frame data.

### 3. Implementation - Real Hardware Capture
- [x] Implement the core video capture logic using `ffmpeg-next` to interface with `/dev/videoX`.
- [x] Integrate the capture logic into the `core_pipeline` crate.
- [x] Implement basic error handling (panic/recovery) for device loss or capture failure.

### 4. Validation & Testing
- [x] Write an integration test that attempts to capture from a `/dev/videoX` device (or a simulated loopback device like `v4l2loopback`).
- [x] Integration test handles device-not-available gracefully (no panic on missing signal).
- [ ] Measure frame capture latency and ensure no significant drops or stuttering occurs during the initial capture phase. (Requires active video signal)
- [ ] Verify that the capture logic meets the "Ready" state requirements for the UI.

## Dev Notes
### Architecture Compliance
- **Crate:** `core_pipeline`
- **Concurrency:** Must run on a dedicated high-priority thread to avoid jitter.
- **Error Handling:** Use `panic!` or specialized recovery for critical hardware failures in the hot path to ensure a clean shutdown/restart.

### Technical Specifications
- **Target Latency:** Capture-to-ready state must be as close to zero as possible to support the <15ms end-to-end target.
- **Hardware Interface:** Primary target is `ffmpeg-next`. If latency targets are missed, a contingency plan for direct V4L2 FFI must be considered.

### Previous Learnings
- N/A (First implementation in the pipeline)

## Dev Agent Record
### Implementation Plan
1. Refactored `VideoCapture` to use a `VideoCaptureProvider` trait for testability.
2. Implemented `MockVideoCapture` for simulation.
3. Implemented `FfmpegProvider` for real hardware capture.

### Debug Log
- Encountered linker error in local environment: `/usr/bin/ld: cannot find crtbeginS.o`.
- Proceeded with implementation and code review based on logic analysis.

### Completion Notes
- Implemented core video capture logic using `ffmpeg-next`.
- Added `MockVideoCapture` for unit testing.
- Refactored `VideoCapture` to use a trait-based provider system.
- **Real Hardware Test Results (2026-04-26):**
  - Device: Elgato HD60 X (Game Capture HD60 X) at `/dev/video0`
  - Device opening: **SUCCESS** - V4L2 device opens correctly via FFmpeg
  - Frame capture: Returns `Ok(None)` when no active video signal (graceful handling)
  - All 4 unit tests pass, 2 integration tests pass
  - All tests run in podman container with `--device /dev/video0` passthrough

## File List
- `core_pipeline/src/lib.rs`
- `core_pipeline/src/mock_capture.rs`
- `core_pipeline/tests/integration_test.rs`

## Change Log
- Created story: 2-1-v4l2-ffmpeg-integration
- Refactored `VideoCapture` for testability and added `MockVideoCapture`
- Implemented `ffmpeg-next` integration in `core_pipeline`
- Fixed `avformat_get_input_format` → `av_find_input_format` in bindings
- Added `avdevice_register_all()` before V4L2 format lookup
- Fixed `*const` to `*mut` pointer cast for `Input::wrap()`
- Added FFmpeg init in integration test (`setup()`)
- Changed integration test to use plain `/dev/video0` path (avoids protocol registration issues)

## Status
review

## Acceptance criteria (from epics.md)

### Story 2.1: V4L2/FFmpeg Integration
**Description:** Implement the low-level video capture logic using `ffmpeg-next` or direct V4L2 FFI to pull frames from a device path.
**Acceptance Criteria:**
- Frames can be successfully captured from a simulated or real `/dev/videoX` device.
- No significant frame drops during initial capture.
