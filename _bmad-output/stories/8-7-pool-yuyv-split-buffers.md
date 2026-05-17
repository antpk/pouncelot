# Story 8.7: Pool YUYV Split Buffers

## Story
**ID:** 8.7
**Key:** 8-7-pool-yuyv-split-buffers
**Title:** Pool YUYV split buffers — pre-allocate y_plane/uv_plane in split_yuyv422_to_planes
**Status:** todo

**Description:**
`split_yuyv422_to_planes()` in `core_pipeline/src/frame_converter.rs` allocates two new `Vec<u8>` buffers on every call:

```rust
let mut y_plane = vec![0u8; y_size];      // ~2.1MB at 1080p
let mut uv_plane = vec![0u8; uv_size];     // ~1.0MB at 1080p
```

That's ~3.1MB of heap allocation per frame at 1080p. At 60fps, that's ~186MB/second of allocation + deallocation churn. While the indexed write loop is already optimized (no push() bounds checking), the allocator pressure is real.

This story introduces a `YuvPlanePool` struct that pre-allocates Y and UV buffers at maximum expected dimensions and reuses them via `clear()` or direct slice overwrite.

**Estimated Impact:** ~10-20 µs/frame saved (~0.3-1.2 ms/s at 30fps).
**Complexity:** Low. Pre-allocate Vec, fill via indexed writes.
**Risk:** Low. Simple buffer reuse; no concurrent access expected.

## Acceptance Criteria
- [ ] **AC-1:** `YuvPlanePool` struct created in `core_pipeline/src/frame_converter.rs`
  - Fields: `y_plane: Vec<u8>`, `uv_plane: Vec<u8>`
  - Pre-allocated to maximum expected dimensions (e.g., 4K: Y=8.3MB, UV=2.1MB)
  - Grown automatically if larger dimensions encountered
- [ ] **AC-2:** `split_yuyv422_to_planes(&mut self, ...)` becomes a method on `&mut YuvPlanePool`
  - Fills pre-allocated buffers in-place (no new allocations)
  - Returns `(&[u8], &[u8])` slices into the internal buffers
- [ ] **AC-3:** All callers updated to use `YuvPlanePool`
  - Update call sites in `cli_interface/src/main.rs` and elsewhere
  - Pass `&mut YuvPlanePool` through the capture pipeline
- [ ] **AC-4:** Thread safety: pool is confined to a single thread (documented)
  - The capture thread is the sole owner of the pool
- [ ] **AC-5:** Output correctness verified — split planes match previous behavior
- [ ] **AC-6:** All existing tests pass (`cargo test`)

## Tasks/Subtasks

### 1. Create YuvPlanePool struct
- [ ] Define with `y_plane: Vec<u8>` and `uv_plane: Vec<u8>` fields
- [ ] Pre-allocate to a reasonable max size (document the trade-off: memory vs allocation churn)
- [ ] Auto-grow if larger dimensions encountered

### 2. Refactor split_yuyv422_to_planes
- [ ] Change from standalone function to method on `&mut YuvPlanePool`
- [ ] Fill pre-allocated buffers via indexed writes (keep existing loop — it's already optimized)
- [ ] Return slices instead of owned Vecs

### 3. Update callers
- [ ] Find all call sites of `split_yuyv422_to_planes()`
- [ ] Create `YuvPlanePool` at appropriate scope (capture thread)
- [ ] Pass `&mut YuvPlanePool` through the call chain

### 4. Verify correctness
- [ ] Run existing tests: `cargo test`
- [ ] Visual verification: video output identical before/after

## Files Modified
- `core_pipeline/src/frame_converter.rs` — add `YuvPlanePool` struct, refactor `split_yuyv422_to_planes()`
- `cli_interface/src/main.rs` — update call sites to use `YuvPlanePool` instance
