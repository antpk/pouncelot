# Story 8.1: Cache FFmpeg swscale Context

## Story
**ID:** 8.1
**Key:** 8-1-cache-swscale-context
**Title:** Cache FFmpeg swscale context — eliminate per-frame Context::get() allocation
**Status:** todo

**Description:**
Every call to `convert_yuv420_to_rgb24()` and `convert_yuyv422_to_yuv420p()` creates a new swscale context via `Context::get()`. This internally allocates pixel format tables, scaling coefficients, color conversion matrices, and performs CPU feature detection. At 30-60fps, this is 30-60 expensive allocations per second per converter — the single largest CPU win identified in our analysis (~150-300 µs/frame saved).

This story introduces a `VideoConverter` struct that caches the swscale context and reuses it across frames. The context is only recreated when dimensions or pixel format changes.

**Estimated Impact:** ~150-300 µs/frame saved (~4.5-9.0 ms/s at 30fps). Highest ROI optimization.
**Complexity:** Low. Add struct with cached context + conditional re-init guard.
**Risk:** Low. Safe to cache when dimensions/format match.

## Acceptance Criteria
- [ ] **AC-1:** `VideoConverter` struct created in `core_pipeline/src/frame_converter.rs`
  - Fields: `sws_ctx: Option<Context>`, `src_width: u32`, `src_height: u32`, `dst_width: u32`, `dst_height: u32`, `src_format: Pixel`, `dst_format: Pixel`
  - Constructor: `VideoConverter::new()` initializes empty state
- [ ] **AC-2:** `get_context(&mut self)` method implements cache logic
  - Returns `&Context` if cached and dimensions/format match
  - Creates new context via `Context::get()` only when dimensions or format changed
  - Updates cached dimensions on successful creation
- [ ] **AC-3:** `convert_yuv420_to_rgb24()` refactored to use `VideoConverter`
  - No longer calls `Context::get()` directly
  - Uses `self.get_context()` for the swscale operation
  - Signature change: from standalone function to method on `&mut VideoConverter`
- [ ] **AC-4:** `convert_yuyv422_to_yuv420p()` similarly refactored
  - Uses cached context when dimensions/format match
- [ ] **AC-5:** `split_yuyv422_to_planes()` does NOT use VideoConverter (it's a byte-stride copy, no swscale)
- [ ] **AC-6:** All existing tests pass (`cargo test`)
- [ ] **AC-7:** Conversion correctness verified — output matches previous behavior for same input dimensions

## Tasks/Subtasks

### 1. Create VideoConverter struct
- [ ] Define `VideoConverter` with cached context and dimension fields
- [ ] Implement `new()`, `get_context()` with conditional re-init logic
- [ ] Handle format changes (YUV420P→RGB24 vs YUYV422→YUV420P)

### 2. Refactor convert_yuv420_to_rgb24
- [ ] Change from standalone function to method on `&mut VideoConverter`
- [ ] Replace `Context::get()` with `self.get_context()`
- [ ] Update all call sites in `cli_interface/src/main.rs` and elsewhere

### 3. Refactor convert_yuyv422_to_yuv420p
- [ ] Same pattern: method on `&mut VideoConverter`
- [ ] Use cached context for YUYV→YUV420P conversion

### 4. Update call sites
- [ ] Find all callers of `convert_yuv420_to_rgb24()` and `convert_yuyv422_to_yuv420p()`
- [ ] Create `VideoConverter` instance(s) at appropriate scope (likely in the capture thread or WindowManager)
- [ ] Pass `&mut VideoConverter` through the call chain

### 5. Verify correctness
- [ ] Run existing tests: `cargo test`
- [ ] Visual verification: video output looks identical before/after

## Files Modified
- `core_pipeline/src/frame_converter.rs` — add `VideoConverter` struct, refactor conversion functions
- `cli_interface/src/main.rs` — update call sites to use `VideoConverter` instance
