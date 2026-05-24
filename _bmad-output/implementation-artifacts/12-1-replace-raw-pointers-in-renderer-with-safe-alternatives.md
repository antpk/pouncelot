# Story 12.1: Replace Raw Pointers in Renderer with Safe Alternatives

## Story
**ID:** 12.1
**Key:** 12-1-replace-raw-pointers-in-renderer-with-safe-alternatives
**Title:** Replace raw pointers (*mut wgpu::Texture) in Renderer — UB elimination on Wayland display switching
**Status:** ready-for-dev
**Priority:** P1 — Undefined behavior on Wayland compositor display switching
**Estimated Effort:** Medium-High (4–8h)
**Dependencies:** None

## Acceptance Criteria
- [ ] No raw pointer (`*mut wgpu::Texture`) exists in Renderer struct
- [ ] Device lost + recreated scenario (common on Wayland) works without UB or crash
- [ ] Texture lifecycle is correctly tracked between render passes
- [ ] `cargo miri` runs clean (no undefined behavior detected, if feasible)
- [ ] No performance regression vs raw pointer baseline (<1 µs overhead for tracking)
- [ ] All existing tests pass

## Description
`Renderer::frame_texture` is stored as `*mut wgpu::Texture` (raw pointer) to break the borrow-checker chain during render. The Drop impl recreates the allocator via `Box::from_raw()`:

```rust
frame_texture: *mut wgpu::Texture,  // raw pointer
unsafe { drop(Box::from_raw(self.frame_texture)); }  // recreating allocator
```

If a `wgpu::Texture` is dropped elsewhere while the raw pointer still references it — which happens on Wayland compositors switching displays or when the device is lost and recreated — `Box::from_raw()` on a dangling pointer is **undefined behavior**. This is a latent crash waiting to happen.

### Implementation Guidance
Replace the raw pointer with one of these safer patterns (in order of preference):

#### Option A: Use `ManuallyDrop` (simplest, recommended starting point)
```rust
use std::mem::ManuallyDrop;

frame_texture: ManuallyDrop<wgpu::Texture>,

fn drop(&mut self) {
    // Don't deallocate — let ManuallyDrop prevent double-free
}
```

#### Option B: Use `Option<wgpu::Texture>` with explicit ownership tracking
Track which thread owns the texture at any time. The render thread borrows via `&mut` during the render pass, and the device manager owns it between renders. This is more complex but gives the borrow checker full visibility.

#### Option C: Box the texture behind Arc<Mutex<>> 
This adds runtime overhead but eliminates all UB. Recommended only if Options A/B are too complex for the borrow checker.

### Recommendation
Start with Option A (`ManuallyDrop`). It's the smallest change and preserves the existing ownership semantics while eliminating UB. If the borrow checker complains, escalate to Option B. Option C is a fallback.

### Additional Investigation
Before implementing, audit `renderer.rs` and related files for other raw pointer patterns:
- Look for `*const`, `*mut` anywhere in the windowing crate
- Check if any callbacks (input handlers, device monitor) store raw pointers to Renderer internals
- Ensure no raw pointers are passed across FFI boundaries

### Files to Touch
- `windowing/src/renderer.rs` — `frame_texture` field type and Drop impl
- Potentially: check all other files in `windowing/src/` for raw pointer usage
