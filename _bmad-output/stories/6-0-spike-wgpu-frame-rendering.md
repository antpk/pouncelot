# Story 6.0: Spike — wgpu Frame Rendering Path

## Story
**ID:** 6.0
**Key:** 6-0-spike-wgpu-frame-rendering
**Title:** Spike: wgpu Frame Rendering Path
**Status:** pending
**Type:** spike

**Description:**
Spike to validate the wgpu-based frame rendering path for GTK4. This spike determines whether wgpu can be used to display video frames at 60fps in a GTK4 window, and whether egui's wgpu backend can coexist with the video rendering surface.

**Goals:**
1. Create a minimal GTK4 + wgpu application that renders a colored rectangle (proves the stack works)
2. Render an actual YUV420P frame from FFmpeg via swscale → wgpu texture → display (proves the video path works)
3. Test egui overlay compositing on top of the wgpu surface (proves the overlay path works)
4. Benchmark per-frame latency at target resolution (1080p) and FPS (60)

**Output:** A spike report with go/no-go decision for Story 6.2, plus estimated story points.

## Acceptance Criteria
- [ ] **AC-1:** Minimal GTK4 + wgpu app renders a solid color rectangle in a window
- [ ] **AC-2:** FFmpeg YUV420P frame → swscale RGB24 → wgpu texture → displayed in window
- [ ] **AC-3:** egui overlay renders on top of the wgpu surface (text + shapes)
- [ ] **AC-4:** Per-frame benchmark: swscale + texture upload + display < 8ms at 1080p
- [ ] **AC-5:** 60fps sustained for 10 seconds without frame drops or memory leaks
- [ ] **AC-6:** Spike report written with: (a) rendering approach decision, (b) egui integration approach, (c) estimated story points for 6.2, (d) risk assessment

## Tasks/Subtasks

### 1. Minimal GTK4 + wgpu Proof of Concept
- [ ] Create temporary spike project in `spike-wgpu/` (or inline in windowing crate as a feature-gated example)
- [ ] Initialize wgpu instance with Vulkan backend (or default adapter)
- [ ] Create wgpu surface from GTK4 window (use `wgpu::Surface` with native platform handle)
- [ ] Render a solid color rectangle each frame
- [ ] Verify window appears and renders at 60fps

### 2. Video Frame Rendering Path
- [ ] Open a test video file or V4L2 device via FFmpeg
- [ ] Decode one frame, extract YUV420P data
- [ ] Convert YUV420P → RGB24 using ffmpeg swscale (`sws_getContext`, `sws_scale`)
- [ ] Create wgpu texture from RGB24 bytes (`wgpu::Texture` + `queue.write_texture`)
- [ ] Render texture to screen via wgpu render pass (full-screen quad with texture sampling)
- [ ] Verify frame appears correctly (no color distortion, correct aspect ratio)

### 3. egui Overlay Compositing
- [ ] Initialize egui with wgpu backend (`egui_wgpu::Renderer`, `egui_wgpu::ScreenDescriptor`)
- [ ] Render egui UI (text, shapes) on top of the wgpu video surface
- [ ] Verify overlay appears correctly and doesn't interfere with video rendering
- [ ] Test overlay at 60fps — measure egui render time

### 4. Benchmarking
- [ ] Measure swscale YUV→RGB conversion time (per frame)
- [ ] Measure wgpu texture upload time (per frame)
- [ ] Measure total frame render time (video + overlay)
- [ ] Run for 10 seconds, report min/avg/max/frame drop count
- [ ] Compare against < 8ms per-frame budget

### 5. Spike Report
- [ ] Document rendering approach: (a) wgpu surface from GTK4 window, (b) texture upload strategy, (c) render pass structure
- [ ] Document egui integration: (a) egui_wgpu setup, (b) compositing order, (c) any conflicts with video rendering
- [ ] Provide story point estimate for Story 6.2
- [ ] Flag any blockers or risks for 6.2
- [ ] Go/no-go recommendation

## Dev Notes

### Technical Constraints
- **GTK4 + wgpu surface:** GTK4 windows can be used as wgpu surfaces via native platform handles. On Linux/Wayland, this uses `wl_surface`. On X11, this uses `xcb_connection_t`.
- **egui + wgpu:** `egui_wgpu` crate provides wgpu backend for egui. Requires `egui`, `wgpu`, and `egui_wgpu` dependencies.
- **swscale:** Already available via `ffmpeg-sys-next` (libswscale). The Dockerfile already installs `libswscale-dev`.
- **Crossbeam:** Already a dependency in windowing crate. Can be used for channel-based frame transfer.

### Key Questions This Spike Answers
1. Can GTK4 windows be used as wgpu surfaces on the target platform (Linux, Wayland/X11)?
2. Can egui's wgpu backend coexist with custom wgpu render passes (video frames)?
3. Is the per-frame budget (< 8ms) achievable with this approach?
4. Do we need a separate wgpu device per surface, or can one device serve both video and egui?

### Potential Approaches
| Approach | Pros | Cons |
|----------|------|------|
| Single wgpu device, multiple render passes | Simple, one device | Must manage render pass sequencing carefully |
| Separate wgpu device for video, egui on main | Isolated concerns | More complex, two devices |
| egui as the only render target, video as egui texture | Unified rendering | egui may not be optimized for full-screen video |

### References
- [wgpu surface creation from native window](https://docs.rs/wgpu/latest/wgpu/struct.Surface.html)
- [egui_wgpu integration](https://docs.rs/egui_wgpu/latest/egui_wgpu/)
- [ffmpeg swscale documentation](https://ffmpeg.org/doxygen/trunk/group__swscale.html)
