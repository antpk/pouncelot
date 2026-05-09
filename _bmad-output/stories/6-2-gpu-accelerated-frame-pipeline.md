# Story 6.2: GPU-Accelerated Frame Pipeline

## Story
**ID:** 6.2
**Key:** 6-2-gpu-accelerated-frame-pipeline
**Title:** GPU-Accelerated Frame Pipeline (capture → wgpu → display)
**Status:** pending

**Description:**
Implement the real-time frame pipeline that captures video from the configured device, converts frames to a GPU-renderable format, and displays them in the WindowManager's GTK4 window. The pipeline uses wgpu for GPU-accelerated rendering, achieving < 8ms per-frame overhead at 1080p@60fps.

The capture runs on a worker thread (pulling frames from `VideoCapture::next_frame()`), and frames are transferred to the GTK thread via a bounded `crossbeam::channel`. The GTK thread creates a wgpu texture from each frame and renders it to the window.

This story depends on the spike (6.0) validating the wgpu + GTK4 rendering path.

**PRD Requirements:**
- FR1: Real-time video capture and display
- UX Spec: "Zero-Logic" interface — video is the primary content, overlays are secondary
- UX Spec: "Latency Budget: UI rendering and overlay logic must consume < 2ms of the total frame time"

## Acceptance Criteria
- [ ] **AC-1:** Capture thread calls `VideoCapture::next_frame()` in a loop at configured FPS
- [ ] **AC-2:** Frames transferred via `crossbeam::channel::sync_channel(2)` (bounded, drops old frames if GTK thread is slow)
- [ ] **AC-3:** GTK thread creates wgpu texture from each frame (YUV→RGB via swscale, then wgpu texture upload)
- [ ] **AC-4:** wgpu renders texture to GTK4 window via wgpu surface — no tearing, no duplicate frames
- [ ] **AC-5:** Frame rate matches configured FPS (no frame duplication, no skipping under normal conditions)
- [ ] **AC-6:** Per-frame benchmark: swscale YUV→RGB + wgpu texture upload + render < 8ms at 1080p
- [ ] **AC-7:** 60fps sustained for 60 seconds without memory leaks (verified via container resource monitoring)
- [ ] **AC-8:** When capture returns None (EOF/device disconnected), window shows error overlay (wired in 6.3)
- [ ] **AC-9:** WindowManager adds `draw_frame(&mut self, texture: wgpu::Texture)` public method
- [ ] **AC-10:** `cargo build --bin project-x` succeeds in containerized environment
- [ ] **AC-11:** Application displays live video from configured V4L2 device (or mock capture for testing)

## Tasks/Subtasks

### 1. wgpu Surface Integration (post-spike)
- [ ] Add `wgpu` and `egui_wgpu` dependencies to `windowing/Cargo.toml`
- [ ] Create `windowing/src/renderer.rs` — wgpu renderer module
- [ ] Implement `Renderer` struct: owns `wgpu::Device`, `wgpu::Queue`, `wgpu::Surface`, `wgpu::SurfaceTexture`
- [ ] Create wgpu surface from GTK4 window (native platform handle)
- [ ] Implement `Renderer::create_texture(&mut self, width: u32, height: u32, bytes: &[u8]) -> wgpu::Texture`
- [ ] Implement `Renderer::render_texture(&mut self, texture: &wgpu::Texture)` — full-screen quad render pass
- [ ] Implement `Renderer::present(&mut self)` — present surface texture to GTK4 window

### 2. Frame Conversion (YUV→RGB)
- [ ] Add `ffmpeg-sys-next` swscale feature to `core_pipeline/Cargo.toml` (verify already available)
- [ ] Create `core_pipeline/src/frame_converter.rs` — YUV420P→RGB24 converter
- [ ] Implement `convert_yuv420_to_rgb24(yuv_data: &[u8], width: u32, height: u32) -> Vec<u8>`
- [ ] Use ffmpeg swscale: `sws_getContext()` → `sws_scale()` → RGB24 output
- [ ] Add unit tests for conversion (verify color accuracy, no artifacts)
- [ ] Benchmark: swscale conversion time at 1080p (< 5ms target)

### 3. Capture Thread + Channel
- [ ] In `main.rs`, spawn capture thread: `std::thread::spawn(|| { loop { ... } })`
- [ ] Capture thread: `VideoCapture::from_config(path, &config)` → `next_frame()` → `frame_converter::convert_yuv420_to_rgb24()` → `channel.send(rgb_bytes)`
- [ ] Use `crossbeam::channel::sync_channel(2)` for bounded channel (capacity 2 = double buffering)
- [ ] If channel is full (GTK thread busy), drop the frame (don't block capture thread)
- [ ] Capture thread exits when `VideoCapture::next_frame()` returns `Err` or `None`

### 4. GTK Thread Rendering Loop
- [ ] In GTK thread, receive frames: `while let Ok(rgb_bytes) = receiver.try_recv() { renderer.render_texture(&texture); renderer.present(); }`
- [ ] Use `glib::idle_add` or GTK4 `timeout_add` to drive the render loop at target FPS
- [ ] Create wgpu texture from RGB bytes: `renderer.create_texture(width, height, &rgb_bytes)`
- [ ] Render texture to wgpu surface: `renderer.render_texture(&texture)`
- [ ] Present: `renderer.present()` — swaps surface buffer to GTK4 window

### 5. WindowManager Integration
- [ ] Add `Renderer` field to `WindowManager` struct
- [ ] Add `draw_frame(&mut self, texture: &wgpu::Texture)` — calls renderer's render + present
- [ ] Add `setup_renderer(&mut self, width: u32, height: u32)` — initializes wgpu surface and device
- [ ] Add `resize_renderer(&mut self, width: u32, height: u32)` — handles window resize
- [ ] WindowManager constructor calls `setup_renderer()` with configured window size

### 6. Error Handling and Edge Cases
- [ ] Device disconnected → capture thread exits → channel closes → GTK thread shows error overlay
- [ ] wgpu surface creation fails → log error, fall back to showing error overlay
- [ ] Frame conversion fails → log error, skip frame (don't crash)
- [ ] Window resized → recreate wgpu surface with new dimensions
- [ ] GTK thread falls behind (too many frames queued) → drop oldest frames (bounded channel handles this)

### 7. Testing
- [ ] Unit tests: frame_converter conversion accuracy
- [ ] Integration test: mock capture → channel → renderer → verify texture created
- [ ] Benchmark test: measure per-frame latency at 1080p@60fps
- [ ] Memory test: run for 60 seconds, verify no memory growth
- [ ] All existing tests still pass

## Dev Notes

### Architecture
```
┌─────────────────────────────────────────────────────────────────┐
│                     GTK Thread (main)                           │
│                                                                 │
│  ┌──────────┐    ┌──────────┐    ┌──────────┐    ┌──────────┐  │
│  │Receiver  │───→│wgpu      │───→│Renderer  │───→│GTK4      │  │
│  │(crossbeam)│   │Texture   │    │(render+  │    │Window    │  │
│  └──────────┘    └──────────┘    │present)  │    └──────────┘  │
│                                  └──────────┘                   │
└─────────────────────────────────────────────────────────────────┘
         ▲
         │ channel.send(rgb_bytes)
         │
┌─────────────────────────────────────────────────────────────────┐
│                     Capture Thread                              │
│                                                                 │
│  ┌──────────────┐    ┌──────────────┐    ┌──────────────────┐  │
│  │VideoCapture  │───→│frame_        │───→│channel.send()    │  │
│  │::next_frame()│    │converter     │    │                  │  │
│  └──────────────┘    │::convert()   │    └──────────────────┘  │
│                     └──────────────┘                            │
└─────────────────────────────────────────────────────────────────┘
```

### wgpu Surface from GTK4 Window
On Linux, wgpu can create a surface from a GTK4 window using the native platform handle:
- **Wayland:** `wgpu::Surface` via `wl_surface` (use `wgpu::Instance::create_surface_wl()`)
- **X11:** `wgpu::Surface` via `xcb_connection_t` (use `wgpu::Instance::create_surface_xcb()`)
- GTK4 provides access to the underlying display via `gtk4::Display::default()` and `gtk4::Window::surface()`

### Frame Format
- FFmpeg decodes to YUV420P (planar: Y, U, V planes)
- swscale converts to RGB24 (interleaved: R, G, B bytes)
- wgpu texture created from RGB24 bytes (`wgpu::TextureFormat::Rgba8Unorm`)
- Render pass: full-screen quad with texture sampling (bilinear filtering)

### Dependencies to Add
- `windowing/Cargo.toml`: `wgpu = "25"`, `egui_wgpu = "0.33"` (match egui version)
- `core_pipeline/Cargo.toml`: verify `ffmpeg-sys-next` includes swscale (should be available via `libswscale-dev` in Dockerfile)
- `crossbeam` already in `windowing/Cargo.toml`

### Performance Budget (1080p@60fps = 16.6ms/frame)
| Operation | Target | Notes |
|-----------|--------|-------|
| swscale YUV→RGB | < 5ms | SIMD-optimized, should be ~2-3ms on modern CPU |
| wgpu texture upload | < 2ms | PCIe bus, should be fast |
| wgpu render pass | < 1ms | Full-screen quad, minimal fragment work |
| wgpu present | < 1ms | Compositor handles this |
| egui overlay | < 2ms | Text-only rendering |
| **Total** | **< 8ms** | **Budget: 16.6ms - 8ms = 8ms headroom** |

### References
- [wgpu surface creation](https://docs.rs/wgpu/latest/wgpu/struct.Instance.html#method.create_surface)
- [egui_wgpu integration](https://docs.rs/egui_wgpu/latest/egui_wgpu/)
- [ffmpeg swscale](https://ffmpeg.org/doxygen/trunk/group__swscale.html)
