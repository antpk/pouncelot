# Story 8.2: Direct RGBA Output via swscale

## Story
**ID:** 8.2
**Key:** 8-2-direct-rgba-output-via-swscale
**Title:** Direct RGBA output via swscale — eliminate double RGB→RGBA conversion
**Status:** todo

**Description:**
`convert_yuv420_to_rgba8()` currently does two full passes:
1. Calls `convert_yuv420_to_rgb24()` via swscale (YUV→RGB24)
2. Does `.chunks(3).flat_map(|rgb| [r,g,b,255]).collect()` in Rust (RGB→RGBA)

This wastes both CPU time and heap allocation. FFmpeg's swscale natively supports `AV_PIX_FMT_RGBA` as a destination format — we should use it directly for a single-pass YUV→RGBA conversion.

Additionally, `renderer.rs::update_texture()` does the same RGB→RGBA conversion on every frame. If the pipeline uses RGBA natively (which it does — wgpu expects RGBA for textures), this conversion is entirely redundant.

**Estimated Impact:** ~50-150 µs/frame saved (~1.5-4.5 ms/s at 30fps).
**Complexity:** Medium. Add swscale RGBA format support, update renderer expectations.
**Risk:** Low-Medium. Verify stride/padding for non-multiples-of-16 resolutions.

## Acceptance Criteria
- [ ] **AC-1:** `convert_yuv420_to_rgba8()` refactored to use swscale `AV_PIX_FMT_RGBA` output
  - Single swscale call produces RGBA8 directly
  - No Rust-side RGB→RGBA conversion
  - Uses the same `VideoConverter` from Story 8.1 (cached context)
- [ ] **AC-2:** `renderer.rs::update_texture()` removed or deprecated
  - If callers need RGBA, they should use `convert_yuv420_to_rgba8()` directly
  - The RGB→RGBA `.chunks(3).flat_map()` conversion is eliminated entirely
- [ ] **AC-3:** All existing RGBA consumers updated to expect RGBA8 output from swscale
  - Verify texture format compatibility (`Rgba8UnormSrgb`)
- [ ] **AC-4:** Output correctness verified — RGBA bytes match expected values
- [ ] **AC-5:** Non-standard resolutions tested (e.g., 1920x1080, 1280x720, odd widths)
  - swscale stride padding must be handled correctly

## Tasks/Subtasks

### 1. Refactor convert_yuv420_to_rgba8
- [ ] Change destination pixel format from RGB24 → RGBA in swscale call
- [ ] Use `VideoConverter` for context caching (from Story 8.1)
- [ ] Extract RGBA data directly from dst_frame (handle stride padding)
- [ ] Single allocation, single conversion pass

### 2. Remove update_texture() RGB→RGBA conversion
- [ ] Option A: Remove `update_texture()` entirely if no callers need it
- [ ] Option B: Keep as a thin wrapper that calls `convert_yuv420_to_rgba8()` directly
- [ ] Ensure no per-frame `.chunks(3).flat_map().collect()` in renderer

### 3. Verify stride/padding handling
- [ ] Test with standard resolutions (1920x1080, 1280x720)
- [ ] Test with non-standard widths (e.g., 1280, 960) where swscale may add padding
- [ ] Ensure `extend_from_slice` uses correct stride-based slicing

### 4. Verify correctness
- [ ] Run existing tests: `cargo test`
- [ ] Visual verification: video output looks identical before/after

## Files Modified
- `core_pipeline/src/frame_converter.rs` — refactor `convert_yuv420_to_rgba8()` for direct RGBA output
- `windowing/src/renderer.rs` — remove/deprioritize RGB→RGBA conversion in `update_texture()`
