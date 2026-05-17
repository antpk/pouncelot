# Story 8.5: Pre-alloc RGB→RGBA Buffer

## Story
**ID:** 8.5
**Key:** 8-5-pre-alloc-rgb-to-rgba-buffer
**Title:** Pre-allocate RGB→RGBA conversion buffer — eliminate per-frame Vec allocation
**Status:** todo

**Description:**
Even after Story 8.2 (direct RGBA via swscale), there may be code paths that still do RGB→RGBA conversion in Rust:

1. `renderer.rs::update_texture()` does:
   ```rust
   let rgba_bytes: Vec<u8> = rgb_bytes
       .chunks(3)
       .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
       .collect();
   ```
   This allocates a new `Vec<u8>` on every call — ~6.2MB allocation at 1080p.

2. Any remaining Rust-side format conversion in the pipeline.

This story introduces a reusable buffer in `VideoConverter` (or a new `FrameBufferPool`) that pre-allocates to the maximum expected size and fills in-place. The buffer is grown only if a larger frame dimension is encountered.

**Estimated Impact:** ~10-30 µs/frame saved (~0.3-0.9 ms/s at 30fps).
**Complexity:** Low. Pre-allocate Vec, fill in-place.
**Risk:** Low. Simple buffer reuse pattern.

## Acceptance Criteria
- [ ] **AC-1:** `VideoConverter` (or a new `FrameBufferPool`) holds a reusable `rgba_buffer: Vec<u8>`
  - Pre-allocated to max expected size (e.g., 4K: 3840×2160×4 = 33MB)
  - Grown automatically if a larger dimension is encountered
- [ ] **AC-2:** `convert_rgb_to_rgba(&mut self, rgb: &[u8]) -> &[u8]` method
  - Fills `rgba_buffer` in-place from RGB input
  - Returns a slice of the buffer (caller must not hold reference across frames)
  - No per-frame allocation
- [ ] **AC-3:** All callers updated to use the reusable buffer
  - `renderer.rs::update_texture()` if it still does RGB→RGBA conversion
  - Any other Rust-side format conversions
- [ ] **AC-4:** Thread safety: buffer is only used on a single thread (documented)
- [ ] **AC-5:** All existing tests pass (`cargo test`)

## Tasks/Subtasks

### 1. Add reusable buffer to VideoConverter or create FrameBufferPool
- [ ] Option A: Add `rgba_buffer: Vec<u8>` field to `VideoConverter`
- [ ] Option B: Create separate `FrameBufferPool` struct for shared buffer management
- [ ] Pre-allocate to a reasonable max size (e.g., 4K resolution)

### 2. Implement convert_rgb_to_rgba()
- [ ] In-place conversion from RGB to RGBA
- [ ] Use indexed writes instead of flat_map/collect for better performance
- [ ] Return `&[u8]` slice into the buffer

### 3. Update callers
- [ ] Find all places that do RGB→RGBA conversion in Rust
- [ ] Replace with reusable buffer calls
- [ ] If `update_texture()` is removed (Story 8.2), this may not be needed

### 4. Verify correctness
- [ ] Run existing tests: `cargo test`
- [ ] Visual verification: video output identical before/after

## Files Modified
- `core_pipeline/src/frame_converter.rs` — add reusable buffer to `VideoConverter` or create `FrameBufferPool`
- `windowing/src/renderer.rs` — update any remaining RGB→RGBA conversion paths
