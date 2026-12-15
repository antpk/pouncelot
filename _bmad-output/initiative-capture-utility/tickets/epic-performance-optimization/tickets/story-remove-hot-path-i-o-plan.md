---
title: "Remove Hot-Path I/O"
type: refactor
ticket: "4"
created: "2026-05-17"
status: done
---

# Story 8.4: Remove Hot-Path I/O

## Story
**ID:** 8.4
**Key:** 8-4-remove-hot-path-io
**Title:** Remove hot-path eprintln statements — eliminate synchronous stdio flush overhead
**Status:** done

**Description:**
There are multiple `eprintln!` calls in the rendering and capture hot paths that execute every frame or every 60 frames.

Most have already been cleaned up in prior stories (8.1–8.3). The **only remaining hot-path eprintln** is:

1. **`core_pipeline/src/v4l2_capture.rs` dqbuf path** (~line 408):
   ```rust
   if count < 5 || count % 60 == 0 {
       eprintln!("V4L2 frame {}: captured {} bytes buf_idx={} ({}x{})", count, data.len(), buf_idx, self.width, self.height);
   }
   ```
   This fires every 60 frames during the capture loop — a hot path running at 30-60fps.

`eprintln!` is line-buffered by default, which means each call triggers a synchronous `write()` + `fsync()` to the terminal. In a tight loop running at 30-60fps, this creates:
- Synchronous I/O blocking on the capture thread
- Context switches to the kernel for each flush
- Potential lock contention if multiple threads write to stderr

This story replaces the remaining hot-path `eprintln!` with `log::debug!()`.

**Estimated Impact:** ~5-15% CPU reduction (varies by terminal/OS). Stabilizes frame times by removing I/O spikes.
**Complexity:** Trivial. Delete or gate existing statements.
**Risk:** None. Pure cleanup.

## Acceptance Criteria
- [ ] **AC-1:** All `eprintln!` in `windowing/src/window.rs` render path removed
  - The cycle timing and dirty flag logging are replaced with `log::debug!()`
  - If the timing info is needed, it should go through the instrumentation from Story 8.0
- [ ] **AC-2:** All `eprintln!` in `core_pipeline/src/frame_converter.rs` removed
  - The SPLIT_COUNTER debug output is replaced with `log::debug!()` or removed entirely
- [ ] **AC-3:** All `eprintln!` in `cli_interface/src/main.rs` capture thread removed
  - Capture frame logging replaced with `log::debug!()`
- [ ] **AC-4:** Remaining `eprintln!` calls are only in:
  - Error paths (non-hot-path)
  - Benchmark functions (`benchmark_yuv420_to_rgb24()`)
  - Test code
- [ ] **AC-5:** Application still compiles and runs correctly after removal
- [ ] **AC-6:** `cargo test` passes

## Tasks/Subtasks

### 1. Clean up windowing/src/window.rs
- [x] Remove `eprintln!("RenderCycle ...")` from render() — replace with `log::debug!` gated by feature
- [x] Remove `eprintln!("RenderSkip ...")` from render() — this is noise, not useful in production

### 2. Clean up core_pipeline/src/frame_converter.rs
- [x] Remove SPLIT_COUNTER static and its eprintln block
- [x] Keep the timing measurement (`t0.elapsed()`) if useful for Story 8.0 instrumentation, but log via `log::debug!`

### 3. Clean up cli_interface/src/main.rs
- [x] Remove capture thread eprintln statements
- [x] Replace with `log::debug!()` gated by appropriate features

### 4. Verify application still works
- [x] `cargo build --release` succeeds
- [x] Application runs and displays video correctly
- [x] No regression in functionality

## Files Modified
- `core_pipeline/src/v4l2_capture.rs` — replaced hot-path eprintln with debug! (line 408)

## Notes
Most hot-path eprintln calls were already cleaned up in prior stories (8.1–8.3). This story completed the remaining one in v4l2_capture.rs.

## Acceptance criteria (from epics.md)

### Story 8.4: Remove Hot-Path I/O
**Description:** Remove all `eprintln!` statements from the render loop, capture thread, and frame converter. Replace with `log::debug!()` gated by feature flags. Eliminates synchronous stdio flush overhead.
