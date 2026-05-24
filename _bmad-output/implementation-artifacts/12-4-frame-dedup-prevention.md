# Story 12.4: Implement Frame Dedup Prevention

## Story
**ID:** 12.4
**Key:** 12-4-frame-dedup-prevention
**Title:** Implement frame dedup prevention — skip duplicate frames from FFmpeg decoder
**Status:** ready-for-dev
**Priority:** P2 — Wasted CPU cycles and visual stutter from identical frames
**Estimated Effort:** Low (2–3h)
**Dependencies:** 11.6 (Benchmark infrastructure recommended for measuring impact)

## Acceptance Criteria
- [ ] Frame counter added to V4L2 capture provider (monotonically increasing `u64`)
- [ ] Duplicate frames are detected and dropped before entering the pipeline
- [ ] Dedup logic is configurable or has sensible defaults (e.g., don't dedup if resolution changed)
- [ ] Debug logs for dropped duplicates at debug level only
- [ ] No regression in frame throughput — valid frames still flow through
- [ ] No performance regression — comparison overhead <0.1 µs per frame

## Description
If FFmpeg's MJPEG or NV12 decoder returns an identical frame (due to packet loss, retransmission, or decoder behavior), both frames pass through the pipeline and are rendered as distinct frames. This wastes CPU cycles and can cause visual stuttering — the image appears "stuttered" on-screen because the same frame is displayed twice before the next new frame arrives.

The deferred work items list this as a known gap: "No duplicate frame prevention."

### Implementation Guidance
1. **Add frame identification** in `V4l2CaptureProvider`:
   ```rust
   struct V4l2CaptureProvider {
       frame_id: u64,        // monotonically increasing counter
       last_frame_hash: Option<u32>,  // hash of last rendered frame for dedup
   }
   ```

2. **Compute a lightweight frame identifier** — Don't do full pixel comparison (too expensive). Options:
   - Simple: Compare a checksum/hash of a subset of pixels (e.g., center 16x16 block)
   - Better: Use FFmpeg's own frame timestamp/duration to detect duplicates (if PTS values repeat)
   - Recommended: Check if `AVFrame->pts` is the same as the previous frame's pts

3. **Skip duplicate frames** in `next_frame()`:
   ```rust
   let current_id = self.frame_id;
   // ... after capture/decode ...
   if Some(current_id) == self.last_frame_id {
       debug!("Dropping duplicate frame (id={})", current_id);
       return continue; // or return None from this call
   }
   self.last_frame_id = Some(current_id);
   self.frame_id += 1;
   ```

4. **Reset on resolution/format change** — If a format renegotiation occurs (e.g., after device reconnection), clear the dedup state.

### Known Context
- This is most relevant for MJPEG decoding (where packet loss can cause repeated frames) and NV12 capture with unstable USB connections
- YUYV captures are generally more stable but can still produce duplicates under heavy system load
- The pipeline already has frame IDs from Story 11.4 telemetry — consider reusing that infrastructure

### Files to Touch
- `core_pipeline/src/v4l2_capture.rs` — V4L2CaptureProvider struct and next_frame method
- Potentially: `core_pipeline/src/lib.rs` — shared capture module if applicable
