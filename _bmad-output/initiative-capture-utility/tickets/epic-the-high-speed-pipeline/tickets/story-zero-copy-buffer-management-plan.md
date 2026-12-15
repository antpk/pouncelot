---
title: "Zero-Copy Buffer Management"
type: feature
ticket: "2"
created: "2026-04-26"
status: done
---

# Story 2.2: Zero-Copy Buffer Management

## Story
**ID:** 2.2
**Key:** 2-2-zero-copy-buffer-management
**Title:** Zero-Copy Buffer Management
**Status:** done

**Description:**
Implement the pre-allocated buffer pool and move-semantics to prevent allocation jitter in the hot path. The `core_pipeline` crate must use a fixed-size buffer pool so that no heap allocations occur during the main video loop.

## Acceptance Criteria
- [x] The `core_pipeline` crate uses a fixed-size buffer pool.
- [x] No heap allocations occur during the main video loop.

## Tasks/Subtasks

### 1. Design Buffer Pool Architecture
- [x] Design a `BufferPool` struct that pre-allocates N frames (configurable, default based on pipeline depth).
- [x] Define the pool's ownership model — who owns buffers, who borrows them, how they are returned.
- [x] Decide on the frame type: `Vec<u8>` pre-allocated, `Box<[u8]>`, or raw pointer + capacity struct.

### 2. Implement Buffer Pool
- [x] Implement `BufferPool::new(capacity: usize) -> Self` — pre-allocates all buffers upfront.
- [x] Implement `BufferPool::acquire() -> PoolBuffer` — returns a pooled buffer (no allocation).
- [x] Implement `BufferPool::try_acquire() -> Option<PoolBuffer>` — non-blocking variant for the hot path.
- [x] Handle pool exhaustion: decide on behavior (block, return latest, drop frame) and document it.

### 3. Integrate into Video Pipeline
- [ ] Wire `BufferPool` into the capture loop in `core_pipeline`.
- [x] Wire `BufferPool` into the capture loop in `core_pipeline`.
- [x] Replace any existing `Vec::new()` or `vec![]` allocations in the capture path with pool acquire/release.
- [x
### 4. Verify No Allocations in Hot Path
- [x] Write a benchmark / stress test that runs the capture loop and verifies zero heap allocations (use `#[global_allocator]` tracking or `jemalloc` stats).
- [x] Document the pool capacity and expected behavior under different frame rates (e.g., 30fps, 60fps).

### 5. Tests
- [x] Unit test: `BufferPool::new(4)` allocates exactly 4 buffers and no more (verify with allocation tracking).
- [x] Unit test: `acquire()` / `release()` cycles work correctly for all buffers.
- [x] Unit test: `try_acquire()` returns `None` when pool is exhausted.
- [x] Integration test: Capture loop runs for N seconds with pool-backed buffers and no panics.

## Dev Notes

### Architecture Compliance
- **Crate:** `core_pipeline`
- **Goal:** Eliminate per-frame heap allocation to guarantee deterministic latency.
- **Relationship to 2.1:** Builds on the capture logic from story 2.1 — replace the frame buffer allocation pattern.

### Technical Specifications
- **Default Pool Size:** Sufficient for pipeline depth (recommend starting with 8-16 buffers for a producer-consumer pipeline).
- **Frame Type:** Each buffer holds one complete frame. Consider alignment requirements for FFmpeg/V4L2.
- **Thread Safety:** Pool must be `Send + Sync` if shared across threads (producer thread acquires, consumer thread releases).
- **Pool Exhaustion Strategy:** Default to returning the **latest** buffer (overwriting oldest unconsumed frame) — this is lowest latency for live video. Document as configurable.

### Key Design Decisions to Document
1. **Pool capacity:** What value makes sense as default? Based on pipeline stages and frame rate?
2. **Exhaustion policy:** Latest-wins vs. wait-for-slot vs. drop-frame — which is best for "zero-logic" live preview?
3. **Frame format:** Raw pixels? FFmpeg `AVFrame` wrapper? What alignment constraints apply?

### Previous Learnings
- Story 2.1 uses `ffmpeg-next` for capture. The current implementation likely allocates new `Vec<u8>` per frame in the capture loop — this is the jitter source.
- FFmpeg's `AVFrame` already has internal buffer management; need to evaluate if we can reuse `AVFrame` buffers or need a custom pool.

## Dev Agent Record

## Acceptance criteria (from epics.md)

### Story 2.2: Zero-Copy Buffer Management
**Description:** Implement the pre-allocated buffer pool and move-semantics to prevent allocation jitter in the hot path.
**Acceptance Criteria:**
- The `core_pipeline` crate uses a fixed-size buffer pool.
- No heap allocations occur during the main video loop.
