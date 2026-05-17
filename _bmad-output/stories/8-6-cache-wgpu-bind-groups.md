# Story 8.6: Cache wgpu Bind Groups

## Story
**ID:** 8.6
**Key:** 8-6-cache-wgpu-bind-groups
**Title:** Cache wgpu bind groups — create once, update only when textures change
**Status:** todo

**Description:**
In `windowing/src/renderer.rs`, bind groups are created on every render pass:

1. **`render_texture()`** creates a new bind group each call:
   ```rust
   let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor { ... });
   ```

2. **`render_frame()`** does the same for the persistent frame texture path.

3. The existing `update_video_bind_group()` and `update_yuv_bind_group()` methods exist but are called after every texture upload, meaning bind groups are recreated even when only the texture data changed (not the resources).

wgpu bind group creation involves:
- Validating all bound resources
- Building descriptor table entries
- Driver-level setup for the GPU pipeline

While wgpu is designed to be efficient with bind groups, recreating them every frame still adds CPU overhead. The `Renderer` already has `video_bind_group: Option<BindGroup>` and `yuv_bind_group: Option<BindGroup>` fields — these should be reused.

This story ensures bind groups are created once during initialization and only recreated when the underlying resources (textures) actually change.

**Estimated Impact:** ~5-15 µs/frame saved (~0.15-0.45 ms/s at 30fps). Smallest win but worth doing for completeness.
**Complexity:** Medium-High. Requires refactoring render loop to separate binding from draw calls.
**Risk:** Medium. Pipeline state management is strict; test all rendering paths.

## Acceptance Criteria
- [ ] **AC-1:** `Renderer::render_frame()` reuses `self.video_bind_group` instead of creating new bind groups
  - Bind group is created once during first frame upload (in `update_frame_texture()`)
  - Subsequent renders reuse the cached bind group
- [ ] **AC-2:** `Renderer::render_frame_yuv()` (YUV path) reuses `self.yuv_bind_group`
  - Same pattern: create once, reuse
- [ ] **AC-3:** Bind groups are recreated only when textures actually change
  - Dimensions change → recreate bind group
  - Texture data changes → reuse existing bind group (texture views are valid across uploads)
- [ ] **AC-4:** `update_video_bind_group()` and `update_yuv_bind_group()` update descriptors rather than recreating
  - If wgpu supports `BindGroup::set_binding_resource`, use it
  - Otherwise, recreate only on resource change
- [ ] **AC-5:** All rendering paths tested:
  - RGBA persistent texture path (`render_frame()`)
  - YUV two-plane path (`update_frame_yuv()` + `render_frame()`)
  - Legacy single-texture path (`render_texture()`, `create_texture()`)
- [ ] **AC-6:** All existing tests pass (`cargo test`)
- [ ] **AC-7:** Visual verification: video output identical before/after

## Tasks/Subtasks

### 1. Analyze current bind group lifecycle
- [ ] Trace when `update_video_bind_group()` is called vs when `render_frame()` is called
- [ ] Determine if texture views can be reused across frames (they can — wgpu texture views are valid as long as the texture exists)

### 2. Refactor render_frame() to use cached bind groups
- [ ] Create bind group in `update_frame_texture()` after texture upload
- [ ] Store in `self.video_bind_group`
- [ ] Reuse in subsequent `render_frame()` calls
- [ ] Recreate only if texture dimensions changed

### 3. Refactor YUV path similarly
- [ ] Create `yuv_bind_group` in `update_frame_yuv()` after texture upload
- [ ] Store and reuse in `render_frame()`
- [ ] Recreate only on dimension change

### 4. Handle legacy paths
- [ ] `render_texture()` and `create_texture()` are legacy methods
- [ ] Either update them to use cached bind groups or deprecate them

### 5. Test all rendering paths
- [ ] RGBA persistent texture rendering
- [ ] YUV two-plane rendering
- [ ] Legacy single-texture rendering (if still used)

### 6. Verify correctness
- [ ] Run existing tests: `cargo test`
- [ ] Visual verification: video output identical before/after

## Files Modified
- `windowing/src/renderer.rs` — cache bind groups, reuse across frames
