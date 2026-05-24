# Story 11.8: Fix FrameConverter Panic Leak — .take()/.replace() Pattern Loses Frames on Panic

## Story
**ID:** 11.8
**Key:** 11-8-fix-frameconverter-panic-leak
**Title:** Fix FrameConverter panic leak — .take()/.replace() loses pre-allocated frames on panic
**Status:** backlog
**Priority:** P1 — Memory leak under sustained operation, especially with hardware failure
**Estimated Effort:** Low–Medium (2–4h)
**Dependencies:** None

## Acceptance Criteria
- [ ] FrameConverter does not leak pre-allocated `Video` frames if any step panics between `.take()` and re-insertion
- [ ] All code paths that mutate `self.src_frame` or `self.dst_frame` are protected by panic guards
- [ ] Under sustained operation (continuous capture for hours), no frame leak occurs even when hardware errors happen
- [ ] No regression in the working (non-panic) path — performance unchanged
- [ ] All existing tests pass

## Description
The `VideoConverter` in `core_pipeline/src/frame_converter.rs` uses `.take()` to move frames out of `Option<Video>` fields for processing:

```rust
let mut src = self.src_frame.take().expect("src_frame should be allocated");
let mut dst = self.dst_frame.take().expect("dst_frame should be allocated");

// ... extensive processing here (copy YUV data, swscale conversion) ...
// This includes error paths that return None early:
//   - "YUV data too small" → returns None WITHOUT restoring frames
//   - "Invalid frame dimensions" → returns None WITHOUT restoring frames

self.src_frame = Some(src);  // ← Only reached on success path
self.dst_frame = Some(dst);  // ← Only reached on success path
```

**The Problem:** If any early `return None` is hit (e.g., invalid YUV data from a corrupted frame, or dimension mismatch), the pre-allocated frames are dropped and never restored. After just one bad frame, the converter loses both its source and destination buffers permanently — subsequent conversions will fail with "should be allocated" panics or allocate fresh frames (defeating the entire performance optimization).

This is particularly dangerous because:
1. MJPEG decode failures produce corrupted frames → triggers early return → frame leak
2. V4L2 driver errors can produce zero-length frames → triggers early return → frame leak
3. After a hardware disconnect/reconnect cycle, stale device state produces bad data → triggers leak
4. The leak is silent — no error about lost frames, just silent allocation churn from that point

### Affected Code Paths (all in `convert_yuv420_to_rgb24` and `convert_yuv420_to_rgba8`)

**Path 1: Data size mismatch**
```rust
if yuv_data.len() < expected_size {
    error!("YUV data too small...");
    return None; // ← src/dst frames leaked!
}
```

**Path 2: Invalid dimensions**
```rust
if width == 0 || height == 0 {
    error!("Invalid frame dimensions...");
    return None; // ← src/dst frames leaked!
}
```

**Path 3: Panic in swscale (unlikely but possible with bad data)**
- If `context.run(&src, &mut dst)` somehow panics → frames leaked.

**Path 4: Copy loop panic (e.g., index out of bounds due to corrupted stride)**
- The Y/U/V plane copy loops use raw indexing — if stride values are wrong, an index could go out of bounds → panic → frames leaked.

### Key Question from Epic 11 Refinement
> **catch_unwind vs RAII guard — which approach is more maintainable?**

**Recommendation: RAII guard pattern.** It's zero-overhead on the success path and doesn't require `std::panic::catch_unwind` (which has platform restrictions and is considered less idiomatic Rust). Use a simple wrapper struct that restores frames in `Drop`.

## Implementation Guidance

### Approach: RAII Frame Guard (Recommended)

Create a guard struct that holds frames temporarily and restores them on scope exit:

```rust
struct FrameGuard {
    src: Option<Video>,
    dst: Option<Video>,
}

impl FrameGuard {
    fn new(converter: &mut VideoConverter) -> Self {
        let src = converter.src_frame.take();
        let dst = converter.dst_frame.take();
        Self { src, dst }
    }

    /// Commit: put frames back into the converter. Call on success path.
    fn commit(mut self) {
        // Drop drops the guard, but we want to keep the guard alive until here.
        // Actually, just let Drop handle it — it restores automatically.
    }
}

impl Drop for FrameGuard {
    fn drop(&mut self) {
        // Always restore frames — even if this is called due to panic.
        // The Option<T> destructor drops None silently, so no-op when already restored.
        let _ = std::mem::replace(&mut self.src, None);  // actually need to put back
        // Better approach: use a different pattern...
    }
}
```

**Simpler RAII pattern using `std::cell::Cell` or manual Drop:**

```rust
struct FrameGuard<'a> {
    src: Option<Video>,
    dst: Option<Video>,
    converter: &'a mut VideoConverter,
    restored: bool,  // prevent double-restore
}

impl<'a> FrameGuard<'a> {
    fn new(converter: &'a mut VideoConverter) -> Self {
        Self {
            src: converter.src_frame.take(),
            dst: converter.dst_frame.take(),
            converter,
            restored: false,
        }
    }

    /// Mark as committed — frames will be restored by Drop.
    fn commit(mut self) {
        self.restored = true; // still let Drop run, it's idempotent
    }
}

impl<'a> Drop for FrameGuard<'a> {
    fn drop(&mut self) {
        if !self.restored {
            self.converter.src_frame = self.src.take();
            self.converter.dst_frame = self.dst.take();
        }
    }
}
```

### Usage in convert_yuv420_to_rgb24:

```rust
pub fn convert_yuv420_to_rgb24(&mut self, yuv_data: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    // Early checks BEFORE taking frames — these don't need protection.
    let y_size = (width * height) as usize;
    let uv_width = width / 2;
    let uv_height = height / 2;
    let expected_size = y_size + uv_width * uv_height * 2;

    if yuv_data.len() < expected_size {
        error!("YUV data too small: expected {} bytes, got {} bytes", expected_size, yuv_data.len());
        return None; // ← SAFE: frames not yet taken
    }
    if width == 0 || height == 0 {
        error!("Invalid frame dimensions: {}x{}", width, height);
        return None; // ← SAFE: frames not yet taken
    }

    self.ensure_frames(...)?;

    // NOW take frames under guard — any early return from here on is safe.
    let mut _guard = FrameGuard::new(self);

    // ... all processing code stays the same ...
    
    // On success, explicitly commit (optional but clear):
    _guard.commit();
    
    Some(result)  // Guard's Drop will also restore frames — harmless double-restore
}
```

### Alternative: catch_unwind (Not Recommended but Mentioned for Completeness)

```rust
use std::panic::{catch_unwind, AssertUnwindSafe};

let result = catch_unwind(AssertUnwindSafe(|| {
    // ... all processing code ...
    Some(result_vec)
}));

match result {
    Ok(rgb) => rgb,
    Err(_) => {
        error!("FrameConverter panicked — restoring frames");
        self.src_frame = src_backup;  // need to save before take()
        self.dst_frame = dst_backup;
        return None;
    }
}
```

**Why not recommended:**
- `catch_unwind` doesn't catch panics from signal handlers or `abort()` calls
- Platform restrictions on some targets (e.g., bare-metal)
- Adds runtime overhead even when no panic occurs
- Obscures the control flow — success vs. recovery path is hidden

## Files to Touch
- `core_pipeline/src/frame_converter.rs` — Add `FrameGuard` RAII struct, refactor all conversion methods to use it

## Known Context
- The PRD's FR1 requires 24/7 unattended operation reliability — frame leaks directly undermine this.
- MJPEG frames from MacroSilicon cards can be malformed → triggers corrupted-frame early returns.
- The existing `VideoConverter` was optimized for performance (Story 8.x) but the `.take()` pattern introduced a correctness vulnerability.
- The `convert_yuv420_to_rgba8()` method has the same issue — apply the same fix there.
