# Story 12.3: Fix FrameConverter Panic Leak (Recover .take()/.replace() Pattern)

## Story
**ID:** 12.3
**Key:** 12-3-fix-frameconverter-panic-leak
**Title:** Fix FrameConverter panic leak — .take()/.replace() pattern loses frames permanently on any panic
**Status:** ready-for-dev
**Priority:** P1 — Frames unrecoverably lost on any panic between `.take()` and `.replace()`
**Estimated Effort:** Low (1–2h)
**Dependencies:** None

## Acceptance Criteria
- [ ] Panic during frame conversion does not leak FFmpeg frame allocations permanently
- [ ] After a panic, the converter allocates fresh frames on the next successful convert call (self-heals)
- [ ] All three convert functions use the same safety pattern (consistent approach)
- [ ] No performance regression — `catch_unwind` overhead should be negligible for non-panicked paths (<1 µs)
- [ ] Leak detected over sustained 3-hour operation: zero frame leaks

## Description
Three convert functions in `core_pipeline/src/frame_converter.rs` use a `.take()` → process → `.replace()` pattern:

```rust
let mut src = self.src_frame.take().expect("src_frame should be allocated");
let mut dst = self.dst_frame.take()...;
self.src_frame.replace(src);
self.dst_frame.replace(dst);
```

If any operation between `.take()` and `.replace()` panics (bounds check, FFmpeg error, index out of range), both source and destination frames are lost — never freed, never returned to the converter cache. At 60fps, this means ~120 FFmpeg frame objects leaking per second. Over a 3-hour monitoring session, this compounds to thousands of leaked frames.

**Locations:** `convert_to_rgba8()` (line ~213-214), `convert_yuyv422_to_rgb24()` (line ~384), `convert_yuv420_to_rgba8()` (line ~557)

### Implementation Guidance
#### Option A: catch_unwind around convert body (simplest, recommended for alpha)
```rust
let result = std::panic::catch_unwind(|| {
    let mut src = self.src_frame.take().expect("src_frame should be allocated");
    let mut dst = self.dst_frame.take()...;
    // ... processing ...
    Ok(frame)
});
match result {
    Ok(Ok(frame)) => frame,
    Err(_) => {
        error!("Frame conversion panicked — frames will be re-allocated on next call");
        None
    }
}
```

#### Option B: RAII guard struct (more complex, more robust)
Create a `FrameGuard` that returns both frames in its Drop impl if they weren't consumed by the convert body. This is self-healing even without explicit catch_unwind.

### Recommendation
Start with Option A for alpha. The converter self-heals on the next successful call because `.take()` leaves `None`, and subsequent calls allocate new frames. Option B is a nice-to-have for beta but adds complexity.

### Note: Relationship to Story 11.8
Story 11.8 ("Fix FrameConverter Panic Leak") was created as a P0 blocker during Epic 11 and marked done (with `FrameGuard` implementation). This story exists as a **verification/follow-up** — the 11.8 fix targeted panic="abort" mode specifically, while this story ensures the `.take()`/`.replace()` pattern is fully safe across all code paths including the three convert functions in `frame_converter.rs`. The developer should review Story 11.8's implementation and ensure it covers these locations adequately.

### Files to Touch
- `core_pipeline/src/frame_converter.rs` — wrap all three convert functions with panic guards
