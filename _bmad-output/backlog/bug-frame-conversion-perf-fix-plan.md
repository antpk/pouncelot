---
title: "Move YUV→RGB conversion to GPU fragment shader (two-plane upload)"
type: feature
ticket: "bug-frame-conversion-perf-fix"
created: "2026-05-16"
status: done
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** The capture pipeline converts YUYV→RGBA on CPU (via swscale) then uploads 8 MB of RGBA per frame to the GPU at 1080p. This kills CPU and causes "channel full, dropping frame" — the renderer starves for frames. The conversion is work the GPU should be doing.

**Approach:** Split YUYV into Y and UV planes on CPU (cheap byte-stride copy), upload two smaller textures (`R8Unorm` + `Rg8Unorm`, ~3 MB total), and perform YUV→RGB conversion in the fragment shader using BT.709 matrix math. Eliminates all CPU-side color conversion entirely.

## Boundaries & Constraints

**Always:**
- The existing RGBA code paths (`capture_and_convert_rgb()`, `update_frame_texture()`) must remain functional for non-YUYV sources (mock capture, ffmpeg-decoded streams).
- The egui overlay rendering pipeline must continue working unchanged — the composite render pass is shared.
- All changes must compile in release mode with existing features (`telemetry`).
- Color conversion must use BT.709 matrix (standard for HD video from capture devices).

**Ask First:**
- If visual testing reveals perceptible color shift vs the current swscale path (e.g., skin tones look off).
- If `R8Unorm` or `Rg8Unorm` texture formats are not supported on the target GPU/driver.
- If sustained capture at 1080p@60fps still shows frame drops after this change (means bottleneck is elsewhere).

**Never:**
- Do not change the V4L2 ioctl capture logic, buffer pool architecture, or device monitor.
- Do not modify config loading, shutdown handling, or input management.
- Do not remove existing swscale conversion functions from `frame_converter.rs` (they serve other paths).

## I/O & Edge-Case Matrix

| Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----------|--------------|---------------------------|----------------|
| YUYV capture at 1080p@60fps | Elgato HD60 X producing YUYV422 frames | Frames rendered correctly via two-plane GPU path; no "channel full" drops after warmup | N/A |
| Non-YUYV source (mock/ffmpeg) | Mock provider or ffmpeg-decoded frame | Falls back to existing RGBA upload path; visual output unchanged | N/A |
| First frame / texture init | No prior textures allocated | Y and UV textures allocated on first frame, reused for subsequent frames | Error logged if allocation fails |
| Dimension change | Capture device changes resolution | Textures reallocated at new dimensions | Graceful realloc with debug log |

</frozen-after-approval>

## Code Map

- `core_pipeline/src/frame_converter.rs` -- add YUYV plane-split function (cheap byte unpack, no swscale)
- `core_pipeline/src/lib.rs` -- add `capture_and_split_planes()` that returns Y+UV buffers; keep existing functions
- `windowing/src/window.rs` -- `IncomingFrame` struct and `last_frame` field must carry two planes instead of one RGBA buffer
- `windowing/src/renderer.rs` -- add dual-texture upload method (`update_frame_yuv`), new fragment shader with YUV→RGB conversion, new bind group layout for two textures + samplers
- `cli_interface/src/main.rs` -- capture thread sends split-plane frames; remove CPU-side RGBA conversion

## Tasks & Acceptance

**Execution:**
- [x] `core_pipeline/src/frame_converter.rs` -- Add `split_yuyv422_to_planes(yuyv_data, width, height) -> (Vec<u8>, Vec<u8>)` that unpacks packed YUYV into a full-resolution Y plane (width×height bytes) and half-width UV plane ((width/2)×height bytes). Simple stride-based byte copy: every 4-byte group `Y0 U Y1 V` → Y gets `Y0, Y1`; UV gets `U, V`. No swscale needed. -- removes all CPU color math from hot path
- [x] `core_pipeline/src/lib.rs` -- Add `capture_and_split_planes(capture) -> Result<Option<(u32, u32, Vec<u8>, Vec<u8>)>, String>` that calls `next_frame()`, detects YUYV422 format, extracts raw plane data and calls split function; for non-YUYV sources falls back to existing `capture_and_convert_rgb()` returning RGBA in the Y-slot with UV as empty. Re-export from crate API. -- unified capture entry point for both paths
- [x] `windowing/src/window.rs` -- Change `IncomingFrame` struct: replace `data: Vec<u8>` with `y_plane: Vec<u8>, uv_plane: Vec<u8>`. Update `last_frame` field type from `Option<(u32, u32, Vec<u8>)>` to `Option<(u32, u32, Vec<u8>, Vec<u8>)>`. Update `handle_frame()` accordingly. -- carries two-plane data through channel
- [x] `windowing/src/renderer.rs` -- Add `update_frame_yuv(width, height, y_data, uv_data)` method: creates/reuses two persistent textures (`R8Unorm` for Y at full res, `Rg8Unorm` for UV at half width), uploads via `queue.write_texture()`. Add `frame_texture_view_yuv()` returning both texture views. -- dual-texture upload replacing single RGBA upload
- [x] `windowing/src/renderer.rs` -- Write new fragment shader (WGSL) that samples Y and UV textures separately, applies BT.709 YUV→RGB matrix, outputs `vec4<f32>`. Add new bind group layout with 4 entries (Y texture, UV texture, Y sampler, UV sampler). Add `render_frame_yuv()` method using the new shader + bind group. Keep existing single-texture pipeline for RGBA fallback path. -- GPU-side color conversion
- [x] `windowing/src/window.rs` -- In `render()` method: if `last_frame` has UV data (non-empty), call `render_frame_yuv()` path; otherwise fall back to existing `update_frame_texture()` + video render path. Wire the new render method into the composite pass alongside egui overlay. -- conditional path selection in main render loop
- [x] `cli_interface/src/main.rs` -- In `spawn_capture_thread`, replace `capture_and_convert_rgb()` with `capture_and_split_planes()`. Remove the manual `chunks_exact(3).flat_map()` RGB→RGBA conversion entirely. Construct `IncomingFrame` with Y and UV plane data. -- capture thread sends planes not RGBA

**Acceptance Criteria:**
- Given a YUYV422 capture source (V4L2 Elgato), when frames are captured and rendered, then the YUV→RGB conversion happens on GPU (fragment shader) with zero swscale calls in the capture thread
- Given a non-YUYV source (mock or ffmpeg YUV420P), when frames are captured, then the existing RGBA upload path still works and visual output is unchanged
- Given sustained capture at 1080p@60fps for 60 seconds, when running the release binary, then "channel full, dropping frame" messages are zero after initial warmup (≤2 in first 5 seconds acceptable for texture allocation)
- Given `cargo test --all`, when tests run, then all existing tests pass
- Given `cargo build --release`, when compiled, then the binary builds without warnings in modified files
- Given a live video source with known content (e.g., colored test pattern), when rendered, then colors are visually accurate (no green tint, no inverted channels, skin tones look correct)

## Spec Change Log

| Iteration | Finding | Amendment | Known-Bad State Avoided | KEEP |
|-----------|---------|-----------|------------------------|------|
| 1 | BH-002: BT.709 Y input range mismatch — shader treated raw R8Unorm values as full-range [0,1] but capture devices output limited-range Y (black=16/255, white=235/255) | Updated golden reference shader to normalize Y: `y = y_raw * (235.0/255.0) + (16.0/255.0)`. Fixed fallback path in capture_and_split_planes to avoid double next_frame() call | Without normalization, all frames would have washed-out brightness and clipped highlights. Double next_frame() would skip every other frame on non-YUYV sources | Two-plane architecture, plane split function, render path selection by uv_plane emptiness, all existing swscale functions preserved |

## Design Notes

**Why two textures instead of one packed upload?** wgpu has no native YUYV texture format. Uploading raw YUYV as `Rgba8Unorm` at half-width (Winston's suggestion) works but requires parity-aware fragment shader logic to determine which sub-pixel each fragment represents — fragile and hard to debug. The two-plane approach (Y at full res on `R8Unorm`, UV at half width on `Rg8Unorm`) is the pattern used by OBS, mpv, and hardware video decoders. Bilinear sampling on the UV texture naturally handles the 4:2:2 chroma interpolation.

**Bandwidth comparison per frame at 1080p:**
- Current: 8 MB RGBA upload (1920×1080×4)
- New: 2.1 MB Y plane (1920×1080×1) + 1.0 MB UV plane (960×1080×2) = **3.1 MB total** — 61% reduction

**BT.709 shader math (golden reference):**
```wgsl
// Y from R8Unorm: limited range [16..235] → normalize to full [0..1]
let y_raw = textureSample(y_tex, y_sampler, uv).r;
let y = y_raw * (235.0 / 255.0) + (16.0 / 255.0);

// UV from Rg8Unorm: center around 0 for limited-range chroma
let uv_sampled = textureSample(uv_tex, uv_sampler, uv);
let u = uv_sampled.r - 0.5;
let v = uv_sampled.g - 0.5;

// BT.709 YUV → RGB
let r = y + 1.5748 * v;
let g = y - 0.1873 * u - 0.4681 * v;
let b = y + 1.8556 * u;
```

**Path selection:** The `uv_plane` being non-empty is the signal that this frame came from the YUYV split path. Empty UV means RGBA fallback (mock/ffmpeg). This avoids adding a separate enum tag.

## Verification

**Commands:**
- `cargo build --release` -- expected: compiles without errors or warnings in modified files
- `cargo test --all` -- expected: all tests pass
- `PROJECT_X_DEDUP=0 ./target/release/project-x` -- expected: live video renders with correct colors, no "channel full" drops after first 5 frames, frame counter progresses smoothly at 60fps

**Manual checks:**
- Observe rendered output: colors should match what swscale produced (no green tint, no channel swap)
- Watch console for "channel full" messages — should disappear after initial texture allocation
- CPU usage should drop noticeably (top/htop) compared to before this change

## Suggested Review Order

**Entry point — capture thread (what changed for the user)**

- Capture thread now calls split_planes instead of convert_rgb, removed manual RGBA conversion
  [`main.rs:160`](../../cli_interface/src/main.rs#L160)

**Frame type contract — how planes flow through the system**

- IncomingFrame struct: data → y_plane + uv_plane (empty UV signals RGBA fallback)
  [`window.rs:43`](../../windowing/src/window.rs#L43)

**GPU shader — YUV→RGB conversion on GPU with limited-range normalization**

- BT.709 fragment shader with proper Y range mapping (16..235 → full range)
  [`renderer.rs:44`](../../windowing/src/renderer.rs#L44)

**GPU pipeline — dual texture upload and render path selection**

- update_frame_yuv: R8Unorm + Rg8Unorm textures, allocated once reused per frame
  [`renderer.rs:738`](../../windowing/src/renderer.rs#L738)
- Render loop: selects YUV or RGBA path based on uv_plane emptiness
  [`window.rs:328`](../../windowing/src/window.rs#L328)

**CPU plane split — zero-cost YUYV unpack (no swscale)**

- split_yuyv422_to_planes: stride-based byte copy, every [Y0,U,Y1,V] → separate planes
  [`frame_converter.rs:378`](../../core_pipeline/src/frame_converter.rs#L378)

**Capture entry — YUYV detection + RGBA fallback (fixed: no double next_frame)**

- capture_and_split_planes: detects pixel format, routes to correct path
  [`lib.rs:419`](../../core_pipeline/src/lib.rs#L419)

## v6 record frontmatter

```yaml
title: 'Move YUV→RGB conversion to GPU fragment shader (two-plane upload)'
type: 'refactor'
created: '2026-05-11'
status: 'done'
baseline_commit: '5c5448251ba6a529369dc3b353e800c856827a33'
context: []
```
