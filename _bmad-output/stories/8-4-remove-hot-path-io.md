# Story 8.4: Remove Hot-Path I/O

## Story
**ID:** 8.4
**Key:** 8-4-remove-hot-path-io
**Title:** Remove hot-path eprintln statements — eliminate synchronous stdio flush overhead
**Status:** todo

**Description:**
There are multiple `eprintln!` calls in the rendering and capture hot paths that execute every frame or every 60 frames:

1. **`windowing/src/window.rs` render()** (~line 420):
   ```rust
   if frame_num % 60 == 0 {
       eprintln!("RenderCycle #{:3}: {:.2}ms (dirty={})", ...);
   }
   if !self.frame_dirty {
       eprintln!("RenderSkip: frame #{frame_num}, skipping GPU work");
   }
   ```

2. **`core_pipeline/src/frame_converter.rs` split_yuyv422_to_planes()**:
   ```rust
   static SPLIT_COUNTER: std::sync::atomic::AtomicU64 = ...;
   if count % 60 == 0 {
       eprintln!("SplitYUYV: {}x{} took {}ms ...", ...);
   }
   ```

3. **`cli_interface/src/main.rs` capture thread**:
   ```rust
   eprintln!("CaptureThread: frame {} ({}x{} Y={} bytes UV={} bytes)", ...);
   eprintln!("CaptureThread: frame {} took {}ms ...", ...);
   ```

`eprintln!` is line-buffered by default, which means each call triggers a synchronous `write()` + `fsync()` to the terminal. In a tight loop running at 30-60fps, this creates:
- Synchronous I/O blocking on the render thread
- Context switches to the kernel for each flush
- Potential lock contention if multiple threads write to stderr

This story removes all hot-path `eprintln!` calls and replaces them with either:
- `log::debug!()` for development-time diagnostics (gated behind feature flags)
- Complete removal for production code
- Optional: a lightweight ring buffer or async logger for runtime telemetry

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
- [ ] Remove `eprintln!("RenderCycle ...")` from render() — replace with `log::debug!` gated by feature
- [ ] Remove `eprintln!("RenderSkip ...")` from render() — this is noise, not useful in production

### 2. Clean up core_pipeline/src/frame_converter.rs
- [ ] Remove SPLIT_COUNTER static and its eprintln block
- [ ] Keep the timing measurement (`t0.elapsed()`) if useful for Story 8.0 instrumentation, but log via `log::debug!`

### 3. Clean up cli_interface/src/main.rs
- [ ] Remove capture thread eprintln statements
- [ ] Replace with `log::debug!()` gated by appropriate features

### 4. Verify application still works
- [ ] `cargo build --release` succeeds
- [ ] Application runs and displays video correctly
- [ ] No regression in functionality

## Files Modified
- `windowing/src/window.rs` — remove render loop eprintln
- `core_pipeline/src/frame_converter.rs` — remove SPLIT_COUNTER eprintln
- `cli_interface/src/main.rs` — remove capture thread eprintln
