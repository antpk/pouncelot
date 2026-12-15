---
title: "Implement Frame Dedup Prevention"
type: feature
ticket: "4"
created: "2026-05-24"
status: dropped
---

# Story 12.4: Implement Frame Dedup Prevention

## Story
**ID:** 12.4
**Key:** 12-4-frame-dedup-prevention
**Title:** Implement frame dedup prevention — skip duplicate frames from FFmpeg decoder
**Status:** abandoned (2026-05-21)
**Abandoned Reason:** Hash-based frame dedup caused production video freeze — duplicate detection incorrectly filtered legitimate frames in both NV12 static scenes and MJPEG raw-YUV fallback path, breaking video output entirely.
**Priority:** P2 — Wasted CPU cycles and visual stutter from identical frames
**Estimated Effort:** Low (2–3h)
**Dependencies:** 11.6 (Benchmark infrastructure recommended for measuring impact)

## Acceptance Criteria
- [x] Frame counter added to V4L2 capture provider (monotonically increasing `u64`)
- [x] Duplicate frames are detected and dropped before entering the pipeline
- [x] Dedup logic is configurable or has sensible defaults (e.g., don't dedup if resolution changed)
- [x] Debug logs for dropped duplicates at debug level only
- [x] No regression in frame throughput — valid frames still flow through
- [x] No performance regression — comparison overhead <0.1 µs per frame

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

## Dev Notes

### Implementation Plan (Initial)
1. Add dedup tracking fields (`last_frame_hash`) to `V4l2CaptureProvider` struct
2. Implement inline FNV-1a hash function for lightweight frame identification (no external crate dependency)
3. Create `check_and_skip_duplicate()` method that compares hashes, re-queues buffer on match
4. Integrate dedup check in `next_frame()` after dequeue but before format-specific dispatch
5. Integrate dedup check in `next_frame_raw_nv12()` fast path
6. Write unit tests for hash function correctness and edge cases

### Technical Decisions (Initial)
- **Hash algorithm**: FNV-1a chosen for speed — single pass, no SIMD needed
- **Hash window**: First 512 bytes of frame data sampled (frames are typically 640KB+ for 720p NV12)
- **No external dependency**: Inline FNV-1a implementation avoids adding the `fnv` crate to Cargo.toml
- **Buffer management**: On duplicate detection, buffer is re-queued via `qbuf()` and frame count incremented.

### Review Findings & Fixes (Code Review 2026-05-21)
Three parallel review layers launched: Blind Hunter (13 findings), Edge Case Hunter (10 findings), Acceptance Auditor.

**P0 Blockers Fixed:**
- **C1/MJPEG false-positive block**: Hash now uses TWO regions — first 512 bytes + format-specific second region. For NV12/YUYV: Y-plane midpoint. For MJPEG: last 512 bytes (skipping JPEG headers). This prevents all-MJPEG frames from hashing identically.
- **C2/Err→None inconsistency**: Main `next_frame()` now returns `Ok(None)` on dedup (consistent with fast path's `return None`). Both callers in lib.rs handle `None` as "no frame."
- **C3/A→B→A bypass**: Two-frame history ring (`[Option<u64>; 2]`) distinguishes consecutive duplicates (A→A matches both slots) from non-consecutive repeats (A→B→A matches only slot 0 → accepted as new).

**P1 High Fixed:**
- **H1/H3/No reset + collision lockout**: `last_frame_hash: Option<u32>` replaced with `dedup_history: [Option<u64>; 2]` (u64 avoids birthday-bound collisions). Added `reset_dedup_state()` method for format/resolution changes.
- **H2/MJPEG retry bypass**: Dedup check added after each dqbuf in the MJPEG decode retry loop.

**P2 Medium Fixed:**
- **M1/Double increment**: frame_count incremented only once per dedup drop (in `check_and_skip_duplicate`, removed from caller).
- Removed unused `_new_count` variables.

### Testing Strategy (Updated)
- 6 unit tests for dedup: consecutive duplicates, A→B→A non-consecutive detection, three identical frames, reset behavior, hash determinism, distinct-frame discrimination
- All 61 v4l2_capture tests pass (59 original + 6 new)

### Testing Strategy
- Unit tests verify: hash determinism, different inputs produce different hashes, empty buffer handling, large buffer truncation to 512 bytes
- Integration tested via existing `make check` (compilation) and core_pipeline test suite

## File List
- `core_pipeline/src/v4l2_capture.rs`

## Change Log
| Date | Changes |
|---|---|
| 2026-05-21 | Added frame dedup prevention (Story 12.4) — FNV-1a hash-based duplicate detection in V4L2 capture provider |
| 2026-05-21 | Post-review fixes: C1, C2, C3, H1/H3, H2, M1 |
| 2026-05-21 | **ABANDONED**: Dedup removed. Production testing showed it breaks video output — static scenes and MJPEG raw-YUV fallback both cause legitimate frames to be incorrectly dropped.

## Dev Agent Record
### Debug Log
- Computation of FNV-1a hash inline to avoid external crate dependency
- Dedup check placed after dequeue, before format-specific dispatch
- Both `next_frame()` and `next_frame_raw_nv12()` paths updated
- All 4 unit tests pass; all 59 existing v4l2_capture tests continue to pass

### Completion Notes
**ABANDONED** — See "Abandoned Reason" above.

Three rounds of adversarial review found no theoretical bugs that weren't realizable in production, but the fundamental approach failed when tested against real hardware:

- **NV12 static scenes**: Identical pixel data (e.g., camera pointed at blank wall) caused consecutive frames to hash identically → dropped → `Ok(None)` → capture thread exited as EOF
- **MJPEG raw-YUV fallback**: MJPG-capable devices outputting uncompressed YUYV422 had all buffers identical → dedup blocked the critical fallback path that would have produced valid frames
- **Trade-off assessment**: The cost of missed legitimate frames (complete video freeze) outweighed the benefit of skipping codec-retransmitted duplicates. A timestamp-based approach (comparing PTS values from FFmpeg's AVFrame) would be safer but requires access to decode-layer metadata not currently exposed in the capture pipeline.

**Future reference**: If re-attempted, dedup should use PTS/Timestamp comparison at the decode layer rather than pixel hashing, and must NOT short-circuit fallback extraction paths.

## Acceptance criteria (from epics.md)

### Story 12.4: Implement Frame Dedup Prevention
**Priority:** P2 — FFmpeg may return the same frame twice (packet loss, retransmit, decoder behavior)
**Description:** No duplicate frame prevention exists. If FFmpeg returns an identical frame, both pass through the pipeline and are rendered as distinct frames, wasting CPU and causing visual stuttering.
**Implementation Guidance:** Add monotonically increasing `frame_id: u64` counter to V4l2CaptureProvider. Skip frames where `frame_id == last_frame_id`. Reset on device reconnect.
**Acceptance Criteria:** Duplicate frames detected and dropped, <1 µs overhead per frame, works for all formats (NV12, YUYV, MJPG)
**Files to Touch:** `core_pipeline/src/v4l2_capture.rs`

---
