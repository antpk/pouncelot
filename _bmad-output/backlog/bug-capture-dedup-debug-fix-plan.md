---
title: "Fix frame dedup, add RGB debug dump, fix frame_count logging"
type: bugfix
ticket: "bug-capture-dedup-debug-fix"
created: "2026-05-10"
status: done
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** The capture thread in `cli_interface/src/main.rs` drops almost every frame because the deduplication heuristic hashes only the first 64 bytes of RGB24 data — insufficient to distinguish real video frames (only 2 unique hashes appear across dozens of frames). Additionally, the `frame_count` counter only increments on successful channel sends but is printed before increment in the dedup log, so skipped frames display stale frame numbers (e.g., "dedup skip frame 1" repeated for V4L2 frame 50+). There is no debug dump of raw RGB bytes to verify whether the YUV→RGB conversion pipeline produces real video data or all-zeros/black.

**Approach:** (A) Weaken dedup by hashing a larger sample (512 bytes instead of 64) and add an environment-variable toggle (`PROJECT_X_DEDUP=0`) to disable it entirely. (B) Add a debug dump of the first 12 RGB pixels (36 bytes) per frame for the first 5 frames, logging R,G,B values to verify conversion output. (C) Decouple the V4L2 capture frame counter from the send-success counter so all log lines reflect actual frames captured from the device.

## Boundaries & Constraints

**Always:**
- Changes must compile with existing features (telemetry feature flag must still work)
- Debug logging must use `eprintln!` (matching existing pattern) and be gated to first 5 frames or periodic intervals to avoid log spam
- The dedup toggle default must be enabled (backward compatible — only weaker, not removed)
- Do not modify the V4L2 capture provider's own frame counter in `v4l2_capture.rs` — it already works correctly

**Ask First:**
- If investigation reveals the conversion pipeline itself is producing all-zeros data (not just dedup being too aggressive)

**Never:**
- Do not change the channel capacity, shutdown logic, or winit event loop integration
- Do not modify the renderer in `windowing/` — the render fix from last session is already applied and working
- Do not add new dependencies or crates

## I/O & Edge-Case Matrix

| Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----------|--------------|---------------------------|----------------|
| Dedup disabled | `PROJECT_X_DEDUP=0` set | All frames pass through, none skipped by dedup | N/A |
| Dedup enabled (default) | Real video input varying frames | Frames with different content pass; truly identical frames still skipped | N/A |
| Dedup enabled (default) | Static/black video input | Frames may still be skipped (expected — video is static), but RGB dump reveals the data | N/A |
| Frame count logging | Any frame N captured | Log lines show "frame N" matching V4L2 capture count, not send-attempt count | N/A |

</frozen-after-approval>

## Code Map

- `cli_interface/src/main.rs` -- Capture thread: dedup logic, frame_count counter, channel send, debug logging
- `core_pipeline/src/frame_converter.rs` -- YUV→RGB conversion (reference only, no changes expected here)
- `core_pipeline/src/v4l2_capture.rs` -- V4L2 provider with its own correct frame counter (reference only)
- `core_pipeline/src/lib.rs` -- `capture_and_convert_rgb()` pipeline function (reference only)

## Tasks & Acceptance

**Execution:**
- [x] `cli_interface/src/main.rs` -- Weaken dedup: increase hash sample from 64 bytes to 512 bytes; add `PROJECT_X_DEDUP=0` env var toggle to disable dedup entirely -- 64-byte sample is insufficient for 1920x1080 RGB24 frames where top-left region may be static even during video playback
- [x] `cli_interface/src/main.rs` -- Add RGB debug dump: for first 5 frames, log the first 12 pixels (36 bytes) as R,G,B tuples to verify conversion produces non-zero data -- confirms whether pipeline outputs real video or all-black
- [x] `cli_interface/src/main.rs` -- Fix frame_count logging: rename existing counter to `send_count`, introduce new `capture_count` that increments on every successful capture+conversion (before dedup check), use `capture_count` in all log lines -- ensures log numbers match V4L2 frame sequence

**Acceptance Criteria:**
- Given `PROJECT_X_DEDUP=0` is set, when the capture thread runs, then no frames are skipped by dedup logic
- Given default settings (dedup enabled), when real varying video frames arrive, then frames with different content pass through (hash sample of 512 bytes distinguishes them)
- Given the binary is run with a capture device, when frames are captured, then the first 5 frames log their RGB pixel dump showing non-zero R,G,B values (if video signal is present)
- Given any frame N is captured from V4L2, when it is logged (converted, dedup skip, or channel full), then the log line shows "frame N" where N matches the actual capture sequence number
- Given the code compiles in release mode, when `cargo build --release` runs, then it completes without errors

## Spec Change Log

## Design Notes

**Dedup rationale:** The original 64-byte hash covers only ~21 pixels at the top-left corner of a 1920x1080 frame. Many video sources (black bars, static overlays, letterboxing) produce identical data in that region across frames. Increasing to 512 bytes (~85 pixels) provides a much better sample while remaining cheap (hashing 512 bytes is negligible). The env toggle allows complete disable for debugging without code changes.

**Counter fix rationale:** The current `frame_count` serves dual purpose: logging AND send-count tracking. Decoupling these into `capture_count` (increments on every successful frame capture+conversion) and `send_count` (increments only on successful channel sends) eliminates the stale-number bug while preserving both metrics.

## Verification

**Commands:**
- `cargo build --release` -- expected: compiles without errors
- `PROJECT_X_DEDUP=0 ./target/release/project-x` -- expected: no dedup skip logs appear, all frames pass through
- `./target/release/project-x 2>&1 | head -50` -- expected: RGB pixel dump visible for first 5 frames, frame numbers match V4L2 capture sequence

## v6 record frontmatter

```yaml
title: 'Fix frame dedup, add RGB debug dump, fix frame_count logging'
type: 'bugfix'
created: '2026-05-11'
status: 'done'
baseline_commit: '1357dcfa55ceaec8774837feb1affae8007e3b8a'
context: []
```
