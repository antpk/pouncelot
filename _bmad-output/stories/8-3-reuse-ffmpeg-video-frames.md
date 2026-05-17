# Story 8.3: Reuse FFmpeg Video Frames

## Story
**ID:** 8.3
**Key:** 8-3-reuse-ffmpeg-video-frames
**Title:** Reuse FFmpeg Video frames — pre-allocate src/dst frames, eliminate per-call alloc churn
**Status:** todo

**Description:**
Every call to `convert_yuv420_to_rgb24()` and `convert_yuyv422_to_yuv420p()` does:
```rust
let mut src_frame = Video::empty();  // alloc
unsafe { src_frame.alloc(...); }      // alloc + fill
// ... copy data ...
let mut dst_frame = Video::empty();  // alloc
unsafe { dst_frame.alloc(...); }     // alloc + zero-fill
// ... convert ...
// drop at end of scope
```

That's 4 allocations + 4 deallocations per frame conversion. At 30-60fps, that's 120-240 heap operations per second per converter. Reusing pre-allocated frames eliminates all of this.

This story modifies `VideoConverter` (from Story 8.1) to hold reusable source and destination frames. Frames are reallocated only when dimensions or format changes.

**Estimated Impact:** ~30-80 µs/frame saved (~0.9-2.4 ms/s at 30fps).
**Complexity:** Low-Medium. Move frame fields to struct, add `ensure_allocated()` helper.
**Risk:** Low. Zero/clear buffers before reuse.

## Acceptance Criteria
- [ ] **AC-1:** `VideoConverter` holds reusable `src_frame: Option<Video>` and `dst_frame: Option<Video>`
  - Allocated once during first conversion call
  - Reallocated only when dimensions or pixel format changes
- [ ] **AC-2:** `ensure_frames(&mut self, src_fmt, src_w, src_h, dst_fmt, dst_w, dst_h)` method
  - Creates frames on first call with correct dimensions/formats
  - Reallocates if any parameter changed since last allocation
- [ ] **AC-3:** Frame data copy uses `fill()` or direct buffer write instead of per-row loops
  - If FFmpeg provides a fill/clone method, use it
  - Otherwise, optimize the existing row-by-row copy (it's just memcpy, low risk)
- [ ] **AC-4:** All conversion methods (`convert_yuv420_to_rgb24`, `convert_yuyv422_to_yuv420p`) use reusable frames
- [ ] **AC-5:** Thread safety: `VideoConverter` is either single-threaded (confined to capture thread) or wrapped in `Mutex`
- [ ] **AC-6:** All existing tests pass (`cargo test`)

## Tasks/Subtasks

### 1. Add frame fields to VideoConverter
- [ ] Add `src_frame: Option<Video>` and `dst_frame: Option<Video>` fields
- [ ] Add `src_format: Pixel`, `dst_format: Pixel`, `src_size: (u32, u32)`, `dst_size: (u32, u32)` for change detection

### 2. Implement ensure_frames()
- [ ] Check if frames exist and dimensions match
- [ ] Create new frames if first call or dimensions changed
- [ ] Reuse existing frames otherwise

### 3. Refactor convert_yuv420_to_rgb24 to use reusable frames
- [ ] Call `self.ensure_frames()` before data copy
- [ ] Write source data into pre-allocated frame buffer
- [ ] Run sws_scale into pre-allocated dst_frame
- [ ] Extract result from dst_frame

### 4. Refactor convert_yuyv422_to_yuv420p similarly
- [ ] Same pattern: ensure_frames → copy → convert → extract

### 5. Thread safety consideration
- [ ] If VideoConverter is only used on the capture thread, no additional synchronization needed
- [ ] Document this assumption in the struct's doc comment

### 6. Verify correctness
- [ ] Run existing tests: `cargo test`
- [ ] Visual verification: video output identical before/after

## Files Modified
- `core_pipeline/src/frame_converter.rs` — add frame reuse to `VideoConverter`
- `cli_interface/src/main.rs` — ensure `VideoConverter` is created at appropriate scope
