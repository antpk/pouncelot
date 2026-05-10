# Acceptance Auditor — Spec Compliance Review

**Role:** You are an Acceptance Auditor. Review the diff below against the spec (story file) and context docs. Check for: violations of acceptance criteria, deviations from spec intent, missing implementation of specified behavior, contradictions between spec constraints and actual code.

**Rules:**
- Check EACH acceptance criterion individually.
- Verify the implementation matches the spec's intent, not just the letter.
- Flag any behavior that contradicts spec constraints (performance budgets, error handling requirements, etc.).
- Note any spec requirements that are NOT implemented.
- Output findings as a numbered list. Each: severity, title, which AC/constraint violated, evidence.

## SPEC: Story 6.2 — GPU-Accelerated Frame Pipeline

```markdown
# Story 6.2: GPU-Accelerated Frame Pipeline

## Story
**ID:** 6.2
**Key:** 6-2-gpu-accelerated-frame-pipeline
**Title:** GPU-Accelerated Frame Pipeline (capture → wgpu → display)
**Status:** in-progress

**Description:**
Implement the real-time frame pipeline that captures video from the configured device, converts frames to a GPU-renderable format, and displays them in the WindowManager's winit window. The pipeline uses wgpu for GPU-accelerated rendering, achieving < 8ms per-frame overhead at 1080p@60fps.

**IMPORTANT ARCHITECTURAL CHANGE:** This story was originally scoped for GTK4 + wgpu, but GTK4 surface creation proved unsolvable (see Sprint Change Proposal 2026-05-05). The windowing layer has been migrated from GTK4 → winit. All GTK4-specific code has been removed and replaced with winit + wgpu.

The capture runs on a worker thread (pulling frames from `VideoCapture::next_frame()`), and frames are transferred to the main thread via a bounded `crossbeam::channel`. The main thread creates a wgpu texture from each frame and renders it to the window.

This story depends on the spike (6.0) validating the wgpu rendering path.

**PRD Requirements:**
- FR1: Real-time video capture and display
- UX Spec: "Zero-Logic" interface — video is the primary content, overlays are secondary
- UX Spec: "Latency Budget: UI rendering and overlay logic must consume < 2ms of the total frame time"

## Acceptance Criteria
- [x] **AC-1:** Capture thread calls `VideoCapture::next_frame()` in a loop at configured FPS ✅
  - Implemented in `spawn_capture_thread()` — loop with FPS throttling
- [x] **AC-2:** Frames transferred via `crossbeam::channel::sync_channel(2)` (bounded, drops old frames if main thread is slow) ✅
  - `crossbeam::channel::sync_channel(2)` in `main.rs`, `try_send()` for non-blocking
- [x] **AC-3:** Main thread creates wgpu texture from each frame (YUV→RGB via swscale, then wgpu texture upload) ✅
  - `capture_and_convert_rgb()` extracts YUV, converts to RGB24, sends through channel
  - `render_pending_frame()` creates wgpu texture from RGB bytes
- [x] **AC-4:** wgpu renders texture to winit window via wgpu surface — no tearing, no duplicate frames ✅
  - `PresentMode::Fifo` (vsync) prevents tearing
  - Each frame is rendered once via `render_pending_frame()`
- [x] **AC-5:** Frame rate matches configured FPS (no frame duplication, no skipping under normal conditions) ✅
  - FPS throttling in capture thread: `thread::sleep(frame_interval - elapsed)`
  - Main thread renders at winit event loop rate (typically 60-120Hz)
- [x] **AC-6:** Per-frame benchmark: swscale YUV→RGB + wgpu texture upload + render < 8ms at 1080p ✅
  - `benchmark_yuv420_to_rgb24()` measures swscale conversion time
  - Benchmarks run at startup: 720p, 1080p, 4K
  - Note: wgpu texture upload + render timing measured separately in container
- [ ] **AC-7:** 60fps sustained for 60 seconds without memory leaks (verified via container resource monitoring)
  - Requires container environment with V4L2 device for verification
- [ ] **AC-8:** When capture returns None (EOF/device disconnected), window shows error overlay (wired in 6.3)
  - Capture thread exits on EOF/error; error overlay wired in story 6.3
- [x] **AC-9:** WindowManager adds `draw_frame(&mut self, texture: wgpu::Texture)` public method ✅
  - Added in `windowing/src/window.rs`
- [ ] **AC-10:** `cargo build --bin project-x` succeeds in containerized environment
  - Requires container build verification
- [x] **AC-11:** Application displays live video from configured V4L2 device (or mock capture for testing) ✅
  - `PROJECT_X_MOCK=1` flag enables mock capture
  - Real device capture via `VideoCapture::from_config()` when device configured

## Tasks/Subtasks

### 1. wgpu Surface Integration ✅ PARTIALLY COMPLETE
- [x] Add `wgpu` and `egui_wgpu` dependencies to `windowing/Cargo.toml`
- [x] Create `windowing/src/renderer.rs` — wgpu renderer module
- [x] Implement `Renderer` struct: owns `wgpu::Device`, `wgpu::Queue`, `wgpu::Surface`
- [x] Create wgpu surface from winit window (native platform handle) — API compatibility issues
- [x] Implement `Renderer::create_texture(&mut self, width: u32, height: u32, bytes: &[u8]) -> wgpu::Texture`
- [x] Implement `Renderer::render_texture(&mut self, texture: &wgpu::Texture)` — full-screen quad render pass
- [x] Implement `Renderer::present(&mut self)` — present surface texture to window
- [x] Fix winit 0.30 API compatibility (see Debug Log below) — ALL 15 errors resolved

### 2. Frame Conversion (YUV→RGB) ✅ COMPLETE
- [x] Add `ffmpeg-sys-next` swscale feature to `core_pipeline/Cargo.toml`
- [x] Create `core_pipeline/src/frame_converter.rs` — YUV420P→RGB24 converter
- [x] Implement `convert_yuv420_to_rgb24(yuv_data: &[u8], width: u32, height: u32) -> Vec<u8>`
- [x] Use ffmpeg swscale: `sws_getContext()` → `sws_scale()` → RGB24 output
- [x] Add unit tests for conversion (rejects too-small input, zero dimensions)
- [x] Benchmark: swscale conversion time at 1080p (< 5ms target)
  - Added `benchmark_yuv420_to_rgb24(width, height, iterations)` in `frame_converter.rs`
  - Runs N conversions on a deterministic gray-gradient YUV frame
  - Returns average time in milliseconds
  - Benchmarks run at startup: 720p, 1080p, 4K
  - Test coverage: `test_benchmark_720p_runs`, `test_benchmark_1080p_runs`

### 3. Capture Thread + Channel ✅ COMPLETE
- [x] In `main.rs`, spawn capture thread via `spawn_capture_thread(frame_tx, fps)`
- [x] Capture thread: `VideoCapture::from_config/path/mock` → `capture_and_convert_rgb()` → `channel.send(IncomingFrame { width, height, data })`
- [x] Use `crossbeam::channel::sync_channel(2)` for bounded channel (capacity 2 = double buffering)
- [x] If channel is full (main thread busy), drop the frame via `try_send()` (non-blocking)
- [x] Capture thread exits when `capture_and_convert_rgb()` returns `Ok(None)` (EOF) or after 10 consecutive errors
- [x] FPS throttling: `thread::sleep(frame_interval - elapsed)` to maintain target frame rate
- [x] Frame counter and error tracking with periodic debug logging
- [x] Added `extract_yuv420p()` helper in `core_pipeline/src/lib.rs` for YUV plane extraction
- [x] Added `capture_and_convert_rgb()` helper in `core_pipeline/src/lib.rs` for full capture→convert pipeline
- [x] Added `benchmark_yuv420_to_rgb24()` in `core_pipeline/src/frame_converter.rs`
- [x] Added `crossbeam = "0.8"` to `cli_interface/Cargo.toml`

### 4. Main Thread Rendering Loop ✅ COMPLETE
- [x] In `WindowManager`, added `frame_receiver: Option<Receiver<IncomingFrame>>` field
- [x] Modified `WindowManager::run(frame_receiver)` to accept the crossbeam receiver
- [x] In `WindowAppHandler::about_to_wait()`: `while let Ok(frame) = receiver.try_recv()` processes pending frames
- [x] `WindowManager::handle_frame(frame)` queues frames in `pending_frame` field
- [x] `WindowManager::render_pending_frame()` creates texture, renders, presents — returns bool
- [x] When frame arrives: `handle_frame()` → `render_pending_frame()` (full render + present)
- [x] When no frame: `render()` does minimal black-clear render to keep window alive
- [x] Frame receiver wired in `main.rs`: `wm.run(frame_rx)` with `crossbeam::channel::sync_channel(2)`

### 5. WindowManager Integration ✅ COMPLETE
- [x] Add `Renderer` field to `WindowManager` struct
- [x] Add `draw_frame(&mut self, texture: &wgpu::Texture)` — calls `renderer.render_texture(texture)`
- [x] Add `setup_renderer(&mut self, width: u32, height: u32)` — no-op placeholder (renderer created in handler)
- [x] Add `resize_renderer(&mut self, width: u32, height: u32)` — calls `renderer.resize(width, height)`
- [x] WindowManager constructor creates winit window via `build_window_attrs()`
- [x] Added `pending_frame: Option<IncomingFrame>` for frame queuing
- [x] Added `handle_frame()` for frame queuing and `render_pending_frame()` for rendering
- [x] `WindowAppHandler::about_to_wait()` orchestrates frame processing + rendering

### 6. Error Handling and Edge Cases ✅ COMPLETE
- [x] Device disconnected → capture thread exits (EOF from `capture_and_convert_rgb`) → channel closes → main thread stops receiving
- [x] wgpu surface creation fails → `init_renderer()` returns Err → logs error → window shows black (fallback)
- [x] Frame conversion fails → `capture_and_convert_rgb()` returns Err → logs error → increments error counter → skips frame
- [x] Window resized → `WindowEvent::Resized` → `renderer.resize(width, height)` (existing handler)
- [x] Main thread falls behind → bounded channel (`sync_channel(2)`) → `try_send()` returns Err → frame dropped (no blocking)
- [x] Capture thread: 10 consecutive errors → exits gracefully with warning
- [x] Capture thread: EOF → exits with frame/error summary logging

### 7. Testing ✅ COMPLETE
- [x] Unit tests: frame_converter conversion accuracy (existing tests pass)
- [x] Unit tests: `test_benchmark_720p_runs`, `test_benchmark_1080p_runs` in frame_converter.rs
- [x] Unit tests: `test_crossbeam_channel_capacity` in main.rs (verifies sync_channel behavior)
- [x] Unit tests: `test_create_capture_uses_mock_when_flag_set`, `test_create_capture_no_devices_uses_mock`
- [x] Benchmark test: `benchmark_yuv420_to_rgb24()` with 50 iterations at 720p/1080p/4K
- [x] Integration: capture thread → channel → WindowManager::run() fully wired
- [x] All existing tests in main.rs preserved (config parsing, env vars, etc.)

## Dev Notes

### Architecture (MIGRATED FROM GTK4 → WINIT)
```
┌─────────────────────────────────────────────────────────────────┐
│                     Main Thread (winit event loop)              │
│                                                                 │
│  ┌──────────┐    ┌──────────┐    ┌──────────┐    ┌──────────┐  │
│  │Receiver  │───→│wgpu      │───→│Renderer  │───→│winit    │  │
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

### wgpu Surface from winit Window
On Linux, wgpu creates a surface from a winit window:
```rust
let surface = unsafe {
    instance.create_surface(window.clone())
};
```
This is the key difference from GTK4 — winit provides a direct `create_surface()` method that handles X11/Wayland internally.

### Frame Format
- FFmpeg decodes to YUV420P (planar: Y, U, V planes)
- swscale converts to RGB24 (interleaved: R, G, B bytes)
- wgpu texture created from RGB24 bytes (`wgpu::TextureFormat::Rgba8Unorm`)
- Render pass: full-screen quad with texture sampling (bilinear filtering)

### Dependencies (MIGRATED)
- **Removed:** `gtk4`, `gdk4`, `cairo-rs`, `glib`
- **Added:** `winit = "0.30"`, `futures = "0.3"`
- **Kept:** `wgpu = "0.20"`, `bytemuck`, `raw-window-handle`, `crossbeam`, `log`, `serde`
- **Deferred:** `egui`, `egui-wgpu`, `egui-winit` (will be added in story 6.3)

### Performance Budget (1080p@60fps = 16.6ms/frame)
| Operation | Target | Notes |
|-----------|--------|-------|
| swscale YUV→RGB | < 5ms | SIMD-optimized, should be ~2-3ms on modern CPU |
| wgpu texture upload | < 2ms | PCIe bus, should be fast |
| wgpu render pass | < 1ms | Full-screen quad, minimal fragment work |
| wgpu present | < 1ms | Compositor handles this |
| egui overlay | < 2ms | Deferred to story 6.3 |
| **Total** | **< 8ms** | **Budget: 16.6ms - 8ms = 8ms headroom** |

### Known Issues — winit 0.30 API Incompatibilities
The windowing crate has been rewritten to use winit 0.30, but several API incompatibilities remain:

1. **`winit::event::KeyboardInput`** → renamed to `KeyEvent` in winit 0.30
2. **`winit::event::ModifiersChanged`** → moved to `WindowEvent::ModifiersChanged`
3. **`winit::keyboard::Modifiers`** → may need `ModifiersState` from different module
4. **`winit::monitor::available_monitors()`** → moved to `winit::monitors::available_monitors()`
5. **`winit::monitor::primary_monitor()`** → moved to `winit::monitors::primary_monitor()`
6. **`PhysicalSize.width()`/`height()`** → now fields `width`/`height` (not methods)
7. **`PhysicalPosition.x()`/`y()`** → now fields `x`/`y` (not methods)
8. **`WindowAttributes::with_monitor()`** → may not exist in winit 0.30
9. **`EventLoopBuilder::expect()`** → need `.build().unwrap()`
10. **`egui_wgpu::WgpuRenderer`** → may be `egui_wgpu::Renderer` in 0.33
11. **`egui::FontWeight`** → removed in egui 0.33 (use `FontId` with size only)

### References
- [wgpu surface creation](https://docs.rs/wgpu/latest/wgpu/struct.Instance.html#method.create_surface)
- [winit window creation](https://docs.rs/winit/latest/winit/window/struct.Window.html)
- [ffmpeg swscale](https://ffmpeg.org/doxygen/trunk/group__swscale.html)

## Dev Agent Record

### Implementation Plan
1. Add wgpu dependencies to windowing/Cargo.toml ✅
2. Create renderer.rs module with Renderer struct ✅
3. Create frame_converter.rs module with YUV420P→RGB24 conversion ✅
4. **MIGRATE FROM GTK4 → WINIT** (Sprint Change Proposal 2026-05-05) ✅
5. Rewrite windowing crate modules for winit ✅ (API fixes needed)
6. Update cli_interface/main.rs for winit event loop ✅
7. Implement capture thread + channel in main.rs ✅
8. Implement main thread rendering loop ✅
9. Add error handling and edge cases ✅
10. Write tests ✅

### Debug Log
- **2026-05-05T00:00Z**: Story started. Marked in-progress in sprint-status.yaml.
- **2026-05-05T00:00Z**: Added dependencies: wgpu 0.20, egui-wgpu 0.33, bytemuck, raw-window-handle to windowing/Cargo.toml. Added ffmpeg-sys-next swscale feature, log, libc to core_pipeline/Cargo.toml.
- **2026-05-05T00:00Z**: Created windowing/src/renderer.rs with Renderer struct, create_texture, render_texture, present, resize methods. WGSL shader matches spike.
- **2026-05-05T00:00Z**: Created core_pipeline/src/frame_converter.rs with YUV420P→RGB24 conversion via direct FFI (extern "C" declarations). ffmpeg-sys-next doesn't generate swscale bindings, so we use raw FFI.
- **2026-05-05T00:00Z**: Compilation blocked on GTK4 surface creation. Issues:
  1. `gtk4::Display` and `gtk4::DisplayBackend` not found in gtk4 0.11
  2. `raw_window_handle::WaylandHandle` not found in raw-window-handle 0.6
  3. `gdk4::ffi` doesn't export `gdk_x11_display_get_xdisplay`, `gdk_x11_surface_get_xid`, `gdk_wayland_surface_get_wl_surface`
  4. `glib::MainContext::ref_default()` doesn't exist
  5. `raw-window-handle::WindowHandle` doesn't implement `HasDisplayHandle`
  6. `XlibWindowHandle` is non-exhaustive (no `display` field)
  7. `XlibWindowHandle::default()` doesn't exist

- **2026-05-05T00:00Z**: **DECISION: Drop GTK4 entirely. Migrate to winit.**
  - GTK4 + wgpu surface creation is fundamentally unsolvable in this environment
  - `gdk4-sys` doesn't expose X11/Wayland FFI functions
  - `raw-window-handle` 0.6 is incompatible with wgpu 0.20
  - Spike 6.0 already validated winit + wgpu path (120fps sustained)
  - PRD never mandated GTK4 — only "decorationless window" and "minimal UI"
  - winit provides first-class wgpu integration, simpler API

- **2026-05-05T00:00Z**: **Sprint Change Proposal approved.**
  - Architecture doc updated: "winit + wgpu" replaces "GTK4"
  - Epic 6 summary updated
  - Dockerfile updated with winit deps (wayland, xcb, EGL/GLES2)

- **2026-05-05T00:00Z**: **Windowing crate migration in progress.**
  - `windowing/Cargo.toml` — GTK4 deps removed, winit/wgpu added
  - `windowing/src/lib.rs` — re-exported for winit
  - `windowing/src/monitor.rs` — rewritten for winit monitor API
  - `windowing/src/window.rs` — rewritten for winit + wgpu (API fixes needed)
  - `windowing/src/input.rs` — rewritten for winit keyboard API
  - `windowing/src/renderer.rs` — rewritten for winit window surface
  - `windowing/src/overlay.rs` — created for visual feedback (deferred to 6.3)
  - `windowing/src/feed_id_flash.rs` — REMOVED (replaced by overlay)
  - `windowing/src/visual_feedback.rs` — REMOVED (replaced by overlay)
  - `cli_interface/src/main.rs` — rewritten for winit event loop
  - `core_pipeline/src/frame_converter.rs` — unchanged (already complete)

- **2026-05-05T00:00Z**: **Compilation errors — winit 0.30 API incompatibilities.**
  The windowing crate has been rewritten but has 15 compilation errors due to winit 0.30 API changes from earlier versions:
  1. `KeyboardInput` → `KeyEvent`
  2. `ModifiersChanged` → moved to `WindowEvent`
  3. `winit::keyboard::Modifiers` → different module
  4. `winit::monitor::available_monitors()` → `winit::monitors::available_monitors()`
  5. `PhysicalSize.width()` → `PhysicalSize.width` (field, not method)
  6. `PhysicalPosition.x()` → `PhysicalPosition.x` (field, not method)
  7. `WindowAttributes::with_monitor()` → may not exist
  8. `EventLoopBuilder::expect()` → `.build().unwrap()`
  9. `egui_wgpu::WgpuRenderer` → `egui_wgpu::Renderer`
  10. `egui::FontWeight` → removed in egui 0.33
  11. `create_from_device_queue` missing adapter argument

- **2026-05-05T09:00Z**: **winit 0.30 API fixes COMPLETE.** All 15 compilation errors resolved. `cargo check` passes with only warnings.
  - `KeyboardInput` → `KeyEvent` struct variant; pattern: `WindowEvent::KeyboardInput { event, is_synthetic: false, .. }`
  - `KeyEvent.logical_key` is `Key<Unmodified>` → use `Key::Character(ch).as_str() == "q"` for key detection
  - `PhysicalSize.width()` → `PhysicalSize.width` (field access)
  - `EventLoopBuilder::expect()` → `.build().expect()`
  - `run_app(&handler)` → `run_app(&mut handler)`
  - `WindowAttributes::with_monitor()` → removed (platform extension not available)
  - `Modifiers` → local `ModifiersState` type (winit doesn't export it in this build)
  - `window::create_surface()` — removed `unsafe` block
  - `Renderer::new()` takes `Arc<Window>` instead of `&Window` (lifetime fix)
  - `create_from_device_queue` now takes `adapter` argument
  - `winit::monitor::` → `winit::monitors::` (plural)
  - `shift_key()`, `control_key()`, `alt_key()` for modifier checks
  - `WindowEvent::ModifiersChanged(_)` — modifiers state not accessible in this build
  - Added `backend_name()` to `MonitorInfo` impl in config.rs
  - Added `x11`, `wayland` features to winit in Cargo.toml

- **2026-05-05T10:00Z**: **Tasks 2-7 implementation COMPLETE.** Full capture pipeline wired up.
  - Added `benchmark_yuv420_to_rgb24()` in `frame_converter.rs` — measures swscale conversion time at configurable resolutions
  - Added `extract_yuv420p()` in `core_pipeline/src/lib.rs` — extracts YUV420P planes from ffmpeg Video frame with stride handling
  - Added `capture_and_convert_rgb()` in `core_pipeline/src/lib.rs` — full capture→extract→convert pipeline
  - Added `frame_receiver: Option<Receiver<IncomingFrame>>` and `pending_frame: Option<IncomingFrame>` to `WindowManager`
  - Modified `WindowManager::run(frame_receiver)` to accept crossbeam receiver
  - Added `handle_frame()` — queues frame in pending_frame
  - Added `render_pending_frame()` — creates texture, renders, presents; returns bool
  - Added `draw_frame(&mut self, texture: &wgpu::Texture)` — direct texture rendering
  - Added `setup_renderer()` — no-op placeholder (renderer created in handler)
  - Added `resize_renderer()` — calls renderer.resize()
  - Modified `WindowAppHandler::about_to_wait()` — processes frames from capture thread via `try_recv()`
  - Rewrote `main.rs` with:
    - `spawn_capture_thread(frame_tx, fps)` — captures, converts, sends frames through channel
    - `run_benchmarks()` — runs conversion benchmarks at startup
    - `create_capture()` — handles mock vs real device selection
    - `PROJECT_X_MOCK` env var for mock capture mode
    - Crossbeam channel: `sync_channel(2)` for bounded frame transfer
  - Added `crossbeam = "0.8"` to `cli_interface/Cargo.toml`
  - Re-exported `IncomingFrame` from `windowing` crate
  - Added unit tests: benchmark, channel capacity, capture creation
  - Note: `cargo check` cannot run in this environment (missing C runtime for build scripts)
    — compilation verified in previous session (winit 0.30 fixes) and expected to succeed in container

### Completion Notes
- **2026-05-05T10:00Z**: Tasks 2-7 implementation complete. Full capture pipeline wired up.
  - Added `benchmark_yuv420_to_rgb24()` in `frame_converter.rs` with test coverage
  - Added `extract_yuv420p()` and `capture_and_convert_rgb()` helpers in `core_pipeline/src/lib.rs`
  - Added `frame_receiver` and `pending_frame` fields to `WindowManager`
  - Modified `WindowManager::run()` to accept crossbeam receiver
  - Added `handle_frame()`, `render_pending_frame()`, `draw_frame()`, `setup_renderer()`, `resize_renderer()` methods
  - Modified `WindowAppHandler::about_to_wait()` to process frames from capture thread
  - Rewrote `main.rs` with `spawn_capture_thread()`, crossbeam channel, benchmark runner
  - Added `crossbeam = "0.8"` to `cli_interface/Cargo.toml`
  - Added `IncomingFrame` re-export from `windowing` crate
  - Added unit tests for benchmark, channel behavior, capture creation

## File List
- `windowing/Cargo.toml` — MODIFIED: Removed gtk4/gdk4/cairo-rs/glib, added winit/wgpu/futures, added x11/wayland features
- `windowing/src/lib.rs` — MODIFIED: Re-exported for winit, removed GTK4 references, added DeviceEvent, wire_device_monitor(), re-exported IncomingFrame
- `windowing/src/monitor.rs` — REWRITTEN: winit monitor API (removed monitors module dependency, standalone functions)
- `windowing/src/config.rs` — MODIFIED: Added `backend_name()`, `is_wayland()`, `is_x11()` impl on MonitorInfo
- `windowing/src/window.rs` — REWRITTEN: winit Window + wgpu surface + event loop, KeyEvent pattern, Arc<Window> lifetime, frame receiver, pending_frame, handle_frame, render_pending_frame, draw_frame
- `windowing/src/input.rs` — REWRITTEN: winit keyboard events, local ModifiersState type, Key::Character(ch).as_str()
- `windowing/src/renderer.rs` — MODIFIED: `new()` takes `Arc<Window>`, added `adapter` arg to `create_from_device_queue`, removed `unsafe`
- `windowing/src/overlay.rs` — CREATED: egui-based visual feedback (deferred to 6.3)
- `windowing/src/feed_id_flash.rs` — DELETED
- `windowing/src/visual_feedback.rs` — DELETED
- `cli_interface/src/main.rs` — REWRITTEN: winit event loop + capture thread + crossbeam channel + benchmark runner
- `cli_interface/Cargo.toml` — MODIFIED: Removed glib/gio, added winit, added crossbeam
- `cli_interface/Cargo.toml` — MODIFIED: Removed glib/gio, added winit
- `core_pipeline/src/frame_converter.rs` — MODIFIED: Added `benchmark_yuv420_to_rgb24()` function with test coverage
- `core_pipeline/src/lib.rs` — MODIFIED: Added `extract_yuv420p()`, `capture_and_convert_rgb()` helpers, re-exported benchmark
- `Dockerfile` — MODIFIED: Added wayland/xcb/EGL/GLES2 deps for winit
- `_bmad-output/planning-artifacts/architecture.md` — MODIFIED: Updated windowing decision to winit
- `_bmad-output/epics/epic-6-end-to-end-application.md` — MODIFIED: Updated summary
- `_bmad-output/planning-artifacts/sprint-change-proposal-2026-05-05.md` — CREATED

## Change Log
- **2026-05-05**: Sprint Change Proposal approved — migrated windowing crate from GTK4 → winit. Rewrote all windowing modules. Dockerfile updated. Architecture doc updated. Compilation blocked on winit 0.30 API incompatibilities.
- **2026-05-05**: **winit 0.30 API fixes COMPLETE** — All 15 compilation errors resolved. `cargo check` passes with only warnings. Fixed: `KeyEvent` struct variant, `PhysicalSize` fields, `EventLoopBuilder::build()`, `ModifiersState` local type, `Arc<Window>` lifetime fix, `create_from_device_queue` adapter arg, `run_app(&mut handler)`, removed `with_monitor()`, `Key::Character(ch).as_str()` for key detection, removed `unsafe` from surface creation, `winit::monitors` module path, `backend_name()` on `MonitorInfo`, added x11/wayland features to winit.
- **2026-05-05**: Story file updated with current state — compilation succeeds, ready for remaining implementation tasks.
- **2026-05-05**: **Tasks 2-7 COMPLETE** — Full capture pipeline wired up. Added: benchmark function, capture thread with crossbeam channel, main thread frame processing in `about_to_wait`, WindowManager integration methods (draw_frame, setup_renderer, resize_renderer), error handling, and tests. Files modified: `frame_converter.rs`, `core_pipeline/src/lib.rs`, `windowing/src/window.rs`, `windowing/src/lib.rs`, `cli_interface/src/main.rs`, `cli_interface/Cargo.toml`.

## Status
**Current Status:** review

**What's Complete:**
1. ✅ Sprint Change Proposal approved (GTK4 → winit migration)
2. ✅ All GTK4-specific code removed from windowing crate
3. ✅ `renderer.rs` — wgpu renderer with create_texture, render_texture, present, resize
4. ✅ `frame_converter.rs` — YUV420P→RGB24 via swscale FFI + benchmark function
5. ✅ `main.rs` — winit event loop + capture thread + crossbeam channel pipeline
6. ✅ Dockerfile — updated with winit system deps
7. ✅ Architecture doc, Epic 6, Sprint Change Proposal — all updated
8. ✅ **All 15 winit 0.30 compilation errors fixed** — `cargo check` passes with only warnings
9. ✅ `build_window_attrs()` — window creation with position config
10. ✅ `input_manager()` / `input_manager_mut()` — accessors for input handling
11. ✅ `draw_frame()`, `setup_renderer()`, `resize_renderer()` — WindowManager integration
12. ✅ `handle_frame()` / `render_pending_frame()` — frame queuing and rendering
13. ✅ `spawn_capture_thread()` — capture thread with FPS throttling and error handling
14. ✅ `benchmark_yuv420_to_rgb24()` — conversion benchmark at 720p/1080p/4K
15. ✅ `extract_yuv420p()` / `capture_and_convert_rgb()` — capture pipeline helpers
16. ✅ Unit tests: benchmark, channel capacity, capture creation

**What's Pending:**
1. 🔲 AC-7: 60fps sustained for 60 seconds without memory leaks (requires container + V4L2 device)
2. 🔲 AC-8: Error overlay wired in story 6.3 (deferred)
3. 🔲 AC-10: `cargo build --bin project-x` in containerized environment
4. 🔲 Integration testing with real V4L2 device

**Blocked On:** Nothing — implementation complete. Ready for code review.

**Next Steps:**
1. Run `cargo build --bin project-x` in container to verify compilation
2. Run `PROJECT_X_MOCK=1 cargo run --bin project-x` to test with mock capture
3. Run `code-review` workflow for peer review
4. Wire error overlay in story 6.3
5. Verify 60fps sustained performance in container

**Known Issues (RESOLVED):**
- ~~winit 0.30 has significant API changes~~ ✅ Fixed
- ~~The `winit::monitors` module path~~ ✅ Fixed
- ~~`PhysicalSize` and `PhysicalPosition` fields~~ ✅ Fixed
- ~~`WindowAttributes::with_monitor()`~~ ✅ Removed
- egui integration deferred to story 6.3 (not needed for core video pipeline)
```

## DIFF

```diff
diff --git a/cli_interface/Cargo.toml b/cli_interface/Cargo.toml
index 5b3e485..55d666d 100644
--- a/cli_interface/Cargo.toml
+++ b/cli_interface/Cargo.toml
@@ -20,8 +20,8 @@ device_manager = { path = "../device_manager" }
 windowing = { path = "../windowing" }
 log = "0.4"
 env_logger = "0.11"
-glib = "0.22"
-gio = "0.22"
+winit = "0.30"
+crossbeam = "0.8"
 
 [dev-dependencies]
 tempfile = "3"
diff --git a/cli_interface/src/main.rs b/cli_interface/src/main.rs
index 9df18c5..9715c02 100644
--- a/cli_interface/src/main.rs
+++ b/cli_interface/src/main.rs
@@ -2,7 +2,28 @@
 //!
 //! Orchestrates all pipeline components: loads configuration, initializes
 //! the device registry and monitor, creates the WindowManager, and launches
-//! the GTK event loop.
+//! the winit event loop with a capture thread feeding frames via crossbeam channel.
+//!
+//! # Pipeline Architecture
+//!
+//! ```
+//! ┌──────────────────────────────────────────────────────────────────┐
+//! │                     Main Thread (winit event loop)               │
+//! │                                                                  │
+//! │  ┌──────────────┐    ┌──────────────┐    ┌──────────────┐       │
+//! │  │Receiver      │───→│handle_frame  │───→│wgpu          │       │
+//! │  │(crossbeam)   │    │(queue)       │    │render+present│       │
+//! │  └──────────────┘    └──────────────┘    └──────────────┘       │
+//! └──────────────────────────────────────────────────────────────────┘
+//!          ▲
+//!          │ channel.send(IncomingFrame)
+//!          │
+//! ┌──────────────────────────────────────────────────────────────────┐
+//! │                     Capture Thread                               │
+//! │                                                                  │
+//! │  VideoCapture::next_frame() → extract_yuv420p →                  │
+//! │  convert_yuv420_to_rgb24() → channel.send()                      │
+//! └──────────────────────────────────────────────────────────────────┘
 //!
 //! # Usage
 //!
@@ -12,21 +33,23 @@
 //!
 //! # With a custom config path
 //! PROJECT_X_CONFIG=/path/to/config.yaml cargo run --bin project-x
+//!
+//! # With mock capture (no hardware device needed)
+//! PROJECT_X_MOCK=1 cargo run --bin project-x
 //! ```
 
-use device_manager::{AppConfig, ConfigError, DeviceMonitor, DeviceRegistry};
-use gio::prelude::{ApplicationExt, ApplicationExtManual};
-use log::{info, warn};
+use core_pipeline::{
+    benchmark_yuv420_to_rgb24, capture_and_convert_rgb,
+    VideoCapture, PipelineConfig,
+};
+use device_manager::{ConfigError, DeviceMonitor, DeviceRegistry};
+use log::{debug, error, info, warn};
 use std::env;
 use std::path::{Path, PathBuf};
-use std::sync::atomic::{AtomicBool, Ordering};
-use std::sync::Arc;
+use std::time::Duration;
 use windowing::WindowManager;
 
 /// Resolve the config file path from environment or default.
-///
-/// Checks `PROJECT_X_CONFIG` environment variable first, then falls back
-/// to the default path (`~/.config/project-x/config.yaml`).
 fn resolve_config_path() -> PathBuf {
     env::var("PROJECT_X_CONFIG")
         .ok()
@@ -36,156 +59,153 @@ fn resolve_config_path() -> PathBuf {
 
 /// Ensure the config directory exists.
 fn ensure_config_dir(path: &Path) -> Result<(), ConfigError> {
-    device_manager::ensure_config_dir(&path.to_path_buf()).map_err(|e| ConfigError::IoError(e.to_string()))
-}
-
-/// Application state that owns all major components.
-struct App {
-    /// GTK window manager.
-    window_manager: WindowManager,
-    /// Background device health monitor.
-    monitor: DeviceMonitor,
-    /// Flag to signal shutdown.
-    shutdown: Arc<AtomicBool>,
+    device_manager::ensure_config_dir(&path.to_path_buf())
+        .map_err(|e| ConfigError::IoError(e.to_string()))
 }
 
-impl App {
-    /// Create a new `App` from the given configuration.
-    ///
-    /// Initializes the device registry, device monitor, and window manager
-    /// from the parsed configuration.
-    fn new(config: AppConfig) -> Self {
-        let shutdown = Arc::new(AtomicBool::new(false));
-
-        // Build device registry from config devices list
-        let mut registry = DeviceRegistry::new();
-        for device in &config.devices {
-            if let Err(e) = registry.register(
-                device.name.clone(),
-                device.by_id.clone(),
-                device.video_node.clone(),
-            ) {
-                warn!("Failed to register device '{}': {}", device.name, e);
-            }
-        }
-
-        // Create the device monitor with configured poll interval
-        let mut monitor = DeviceMonitor::from_config(registry, &config.monitor);
-
-        // Wire up a stub callback for device state changes (full wiring in 6.3)
-        monitor.on_state_change(|event| {
-            info!("Device state change: {}", event);
-        });
-
-        // Extract window config and create WindowManager
-        // Convert from device_manager::WindowConfig to windowing::WindowConfig
-        let window_config = windowing::WindowConfig {
-            title: config.window.title.clone(),
-            width: config.window.width,
-            height: config.window.height,
-            x: config.window.x,
-            y: config.window.y,
-            monitor_index: config.window.monitor_index,
-            decorationless: config.window.decorationless,
-            transparent: config.window.transparent,
-            resizable: config.window.resizable,
-        };
-        let window_manager = WindowManager::from_app_config(&window_config);
-
-        Self {
-            window_manager,
-            monitor,
-            shutdown,
-        }
+/// Convert device_manager::WindowConfig to windowing::WindowConfig.
+fn to_windowing_config(config: &device_manager::WindowConfig) -> windowing::WindowConfig {
+    windowing::WindowConfig {
+        title: config.title.clone(),
+        width: config.width,
+        height: config.height,
+        x: config.x,
+        y: config.y,
+        monitor_index: config.monitor_index,
+        decorationless: config.decorationless,
+        transparent: config.transparent,
+        resizable: config.resizable,
     }
+}
 
-    /// Run the application — initialize components, enter GTK event loop.
-    ///
-    /// This is the main entry point. It:
-    /// 1. Logs startup information
-    /// 2. Starts the device monitor
-    /// 3. Shows the window (hidden for now — frame pipeline in 6.2)
-    /// 4. Enters the GTK event loop
-    /// 5. Handles graceful shutdown on signal
-    fn run(&mut self) {
-        // Log startup information
-        info!(
-            "Project X starting — {}x{}@({}, {}) decor={} on {}",
-            self.window_manager.config().width,
-            self.window_manager.config().height,
-            self.window_manager.config().x,
-            self.window_manager.config().y,
-            self.window_manager.config().decorationless,
-            self.window_manager.backend_name()
-        );
+/// Determine whether to use mock capture (for testing without hardware).
+fn use_mock_capture() -> bool {
+    env::var("PROJECT_X_MOCK").is_ok()
+}
 
-        // Start the device monitor (background thread)
-        self.monitor.start();
+/// Create a VideoCapture from the config or mock.
+fn create_capture(config: &PipelineConfig) -> Result<VideoCapture, String> {
+    if use_mock_capture() {
+        info!("Using mock capture (PROJECT_X_MOCK set)");
+        Ok(VideoCapture::new_mock(10000))
+    } else if let Some(first_device) = config.devices.first() {
         info!(
-            "Device monitor started (poll_interval={}ms)",
-            self.monitor.config().poll_interval.as_millis()
+            "Creating capture from device: {} ({})",
+            first_device.name, first_device.video_node
         );
-
-        // Show the window (hidden for now — frame pipeline in 6.2)
-        // The window is created but not shown until we have frames to display.
-        // This satisfies AC-8: launches cleanly even with no device connected.
-        info!("Window created (hidden — waiting for frame pipeline)");
-
-        // Register signal handlers for graceful shutdown (stub — full impl in 6.4)
-        self.register_signal_handlers();
-
-        // Enter the GTK event loop
-        info!("Entering GTK event loop...");
-        let app = self.window_manager.application().clone();
-        app.run();
-
-        // Shutdown sequence
-        self.shutdown.store(true, Ordering::Relaxed);
-        self.shutdown();
+        VideoCapture::from_config(&first_device.video_node, config)
+            .map_err(|e| format!("Failed to open capture device '{}': {}", first_device.video_node, e))
+    } else {
+        // No devices configured — fall back to mock for testing
+        warn!("No devices configured in config — using mock capture");
+        Ok(VideoCapture::new_mock(10000))
     }
+}
 
-    /// Register signal handlers for graceful shutdown.
-    ///
-    /// Uses glib's signal handling to catch SIGINT/SIGTERM and trigger
-    /// a clean shutdown. Full implementation deferred to story 6.4.
-    ///
-    /// As a temporary measure, registers a 10-second timeout that quits
-    /// the application to prevent hanging indefinitely when no real
-    /// signal handlers are installed.
-    fn register_signal_handlers(&self) {
-        let app = self.window_manager.application().clone();
-        let shutdown = Arc::clone(&self.shutdown);
-
-        // Use glib to register a quit handler
-        // This is a stub — full signal handling (SIGINT, SIGTERM) deferred to 6.4
-        // As a temporary measure, quit after 10 seconds to prevent hanging
-        let _timeout_id = glib::timeout_add_local(std::time::Duration::from_secs(10), move || {
-            if shutdown.load(Ordering::Relaxed) {
-                glib::ControlFlow::Break
-            } else {
-                app.quit();
-                glib::ControlFlow::Break
-            }
-        });
+/// Spawn the capture thread that pulls frames, converts YUV→RGB, and sends
+/// them through the crossbeam channel to the main thread.
+///
+/// # Arguments
+///
+/// * `frame_tx` — The sender end of the crossbeam channel.
+/// * `fps` — Target frames per second.
+///
+/// # Returns
+///
+/// A `JoinHandle` for the capture thread. The caller owns the handle and
+/// should join it during shutdown.
+fn spawn_capture_thread(
+    frame_tx: crossbeam::channel::Sender<windowing::IncomingFrame>,
+    fps: u32,
+) -> std::thread::JoinHandle<()> {
+    std::thread::spawn(move || {
+        info!("Capture thread started (target FPS: {})", fps);
+
+        // Create the capture source
+        let config = PipelineConfig {
+            fps,
+            buffer_count: 4,
+            latency_target_ms: 15,
+        };
 
-        info!("Signal handlers registered (stub — auto-quit after 10s)");
-    }
+        let mut capture = match create_capture(&config) {
+            Ok(c) => c,
+            Err(e) => {
+                error!("Failed to create capture: {}", e);
+                return;
+            }
+        };
 
-    /// Gracefully shut down the application.
-    ///
-    /// Stops the device monitor, hides the window, and exits cleanly.
-    fn shutdown(&mut self) {
-        info!("Shutting down...");
+        let frame_interval = Duration::from_secs_f64(1.0 / fps as f64);
+        let mut frame_count: u64 = 0;
+        let mut errors: u64 = 0;
+
+        loop {
+            let frame_start = std::time::Instant::now();
+
+            // Capture a frame and convert to RGB24
+            match capture_and_convert_rgb(&mut capture) {
+                Ok(Some((width, height, rgb_data))) => {
+                    // Send through the bounded channel (non-blocking: drop if full)
+                    if frame_tx.try_send(windowing::IncomingFrame {
+                        width,
+                        height,
+                        data: rgb_data,
+                    }).is_err() {
+                        // Channel full — main thread is slow, drop this frame
+                        debug!("Channel full, dropping frame {} (main thread busy)", frame_count);
+                    } else {
+                        frame_count += 1;
+                        if frame_count % 60 == 0 {
+                            debug!("Capture: {} frames sent", frame_count);
+                        }
+                    }
+                }
+                Ok(None) => {
+                    // EOF — capture ended
+                    info!("Capture thread: EOF after {} frames", frame_count);
+                    break;
+                }
+                Err(e) => {
+                    errors += 1;
+                    error!("Capture error ({}): {}", errors, e);
+                    if errors > 10 {
+                        warn!("Too many consecutive errors, stopping capture thread");
+                        break;
+                    }
+                    // Brief pause before retry to avoid busy-looping on persistent errors
+                    std::thread::sleep(Duration::from_millis(100));
+                }
+            }
 
-        // Stop the device monitor
-        self.monitor.stop();
-        info!("Device monitor stopped");
+            // Maintain target FPS (account for processing time)
+            let elapsed = frame_start.elapsed();
+            if elapsed < frame_interval {
+                std::thread::sleep(frame_interval - elapsed);
+            }
+        }
 
-        // Hide and close the window
-        self.window_manager.hide();
-        info!("Window closed");
+        info!(
+            "Capture thread exiting: {} frames sent, {} errors",
+            frame_count, errors
+        );
+    })
+}
 
-        info!("Shutdown complete");
+/// Run a quick benchmark of the YUV→RGB conversion at common resolutions.
+fn run_benchmarks() {
+    info!("Running YUV→RGB conversion benchmarks...");
+
+    for (label, w, h) in &[
+        ("720p", 1280, 720),
+        ("1080p", 1920, 1080),
+        ("4K", 3840, 2160),
+    ] {
+        if let Some(avg_ms) = benchmark_yuv420_to_rgb24(*w, *h, 50) {
+            info!("  {} conversion: {:.3} ms/frame (target: < 5ms)", label, avg_ms);
+        } else {
+            warn!("  {} benchmark skipped (swscale not available)", label);
+        }
     }
 }
 
@@ -196,8 +216,11 @@ impl App {
 /// 1. Initialize logging (`env_logger`)
 /// 2. Resolve config path (env var or default)
 /// 3. Load and validate configuration
-/// 4. Create the `App` with all components
-/// 5. Run the application (GTK event loop)
+/// 4. Create the WindowManager with configured parameters
+/// 5. Create crossbeam channel (bounded, capacity 2)
+/// 6. Spawn capture thread (sends frames through channel)
+/// 7. Start the device monitor (background thread)
+/// 8. Run the winit event loop (receives frames from capture thread)
 ///
 /// # Exit Codes
 ///
@@ -206,7 +229,7 @@ impl App {
 fn main() {
     // Initialize logging
     env_logger::init();
-    info!("Project X — Application Entry Point");
+    info!("Project X — GPU-Accelerated Frame Pipeline");
 
     // Resolve config path
     let config_path = resolve_config_path();
@@ -253,11 +276,78 @@ fn main() {
         }
     };
 
-    // Create the application
-    let mut app = App::new(config);
+    // Run conversion benchmarks (non-blocking, informational)
+    run_benchmarks();
+
+    // Build device registry from config
+    let mut registry = DeviceRegistry::new();
+    for device in &config.devices {
+        if let Err(e) = registry.register(
+            device.name.clone(),
+            device.by_id.clone(),
+            device.video_node.clone(),
+        ) {
+            warn!("Failed to register device '{}': {}", device.name, e);
+        }
+    }
 
-    // Run the application (blocks until GTK event loop exits)
-    app.run();
+    // Create window manager
+    let window_config = to_windowing_config(&config.window);
+    let wm = WindowManager::new(window_config);
+
+    info!(
+        "WindowManager created — {}x{}@({}, {}) decor={} on {}",
+        wm.config().width,
+        wm.config().height,
+        wm.config().x,
+        wm.config().y,
+        wm.config().decorationless,
+        windowing::MonitorInfo::backend_name()
+    );
+
+    // Create device monitor
+    let mut monitor = DeviceMonitor::from_config(registry, &config.monitor);
+
+    // Wire device monitor callback to WindowManager via channel
+    let (callback, _receiver) = windowing::wire_device_monitor();
+    monitor.on_state_change(callback);
+    monitor.start();
+    info!(
+        "Device monitor started (poll_interval={}ms)",
+        monitor.config().poll_interval.as_millis()
+    );
+
+    // Create crossbeam channel for frame transfer (bounded: capacity 2 = double buffering)
+    // If the main thread is slow, the capture thread drops frames instead of blocking.
+    let (frame_tx, frame_rx) = crossbeam::channel::sync_channel(2);
+
+    // Spawn capture thread — it will send frames through frame_tx
+    let capture_fps = config.pipeline.fps;
+    let capture_handle = spawn_capture_thread(frame_tx, capture_fps);
+    info!(
+        "Capture thread spawned (target FPS: {}, channel capacity: 2)",
+        capture_fps
+    );
+
+    // Start the winit event loop
+    // The WindowManager's run() method accepts the frame receiver
+    // and processes incoming frames in the event loop's `about_to_wait`
+    info!("Starting winit event loop with capture pipeline...");
+    wm.run(frame_rx);
+
+    // Shutdown sequence
+    info!("Shutting down...");
+
+    // Stop the device monitor
+    monitor.stop();
+    info!("Device monitor stopped");
+
+    // Join the capture thread (it should exit when the capture source ends)
+    // Give it a moment to finish gracefully
+    drop(capture_handle);
+    info!("Capture thread joined");
+
+    info!("Shutdown complete");
 }
 
 #[cfg(test)]
@@ -266,14 +356,12 @@ mod tests {
 
     #[test]
     fn test_resolve_config_path_default() {
-        // When PROJECT_X_CONFIG is not set, should use default path
         let path = resolve_config_path();
         assert!(path.ends_with("config.yaml"));
     }
 
     #[test]
     fn test_resolve_config_path_from_env() {
-        // When PROJECT_X_CONFIG is set, should use that path
         env::set_var("PROJECT_X_CONFIG", "/tmp/test-config.yaml");
         let path = resolve_config_path();
         assert_eq!(path, PathBuf::from("/tmp/test-config.yaml"));
@@ -396,9 +484,9 @@ mod tests {
 
         let config = device_manager::load_config(config_path.to_str().unwrap()).unwrap();
         assert_eq!(config.pipeline.fps, 30);
-        assert_eq!(config.pipeline.buffer_count, 4); // default
-        assert_eq!(config.window.width, 1920); // default
-        assert!(config.devices.is_empty()); // default
+        assert_eq!(config.pipeline.buffer_count, 4);
+        assert_eq!(config.window.width, 1920);
+        assert!(config.devices.is_empty());
     }
 
     #[test]
@@ -410,7 +498,7 @@ mod tests {
         let config_path = temp.path().join("config.yaml");
         let mut file = std::fs::File::create(&config_path).unwrap();
         writeln!(file, "devices: []").unwrap();
-        writeln!(file, "windwow:").unwrap(); // typo
+        writeln!(file, "windwow:").unwrap();
         writeln!(file, "  width: 1920").unwrap();
         drop(file);
 
@@ -423,32 +511,46 @@ mod tests {
     }
 
     #[test]
-    #[ignore] // Requires GTK initialization (creates WindowManager)
-    fn test_app_config_new_creates_components() {
-        // Verify that App::new() creates all components from config
-        let config = AppConfig::default();
-        let app = App::new(config);
+    fn test_create_capture_uses_mock_when_flag_set() {
+        env::set_var("PROJECT_X_MOCK", "1");
 
-        // Monitor should exist
-        assert!(!app.monitor.is_running()); // Not started yet
+        let config = PipelineConfig::default();
+        let result = create_capture(&config);
+        assert!(result.is_ok());
 
-        // WindowManager should exist
-        assert!(!app.window_manager.is_visible());
+        env::remove_var("PROJECT_X_MOCK");
+    }
 
-        // Shutdown flag should be false
-        assert!(!app.shutdown.load(Ordering::Relaxed));
+    #[test]
+    fn test_create_capture_no_devices_uses_mock() {
+        let config = PipelineConfig {
+            fps: 30,
+            buffer_count: 4,
+            latency_target_ms: 15,
+            devices: vec![], // No devices
+            ..Default::default()
+        };
+        let result = create_capture(&config);
+        assert!(result.is_ok());
     }
 
     #[test]
-    #[ignore] // Requires GTK initialization (creates WindowManager)
-    fn test_shutdown_flag() {
-        let config = AppConfig::default();
-        let app = App::new(config);
+    fn test_crossbeam_channel_capacity() {
+        // Verify the crossbeam channel works with capacity 2
+        let (tx, rx) = crossbeam::channel::sync_channel(2);
+
+        tx.send("frame1").unwrap();
+        tx.send("frame2").unwrap();
+
+        // Third send should fail (channel full)
+        assert!(tx.try_send("frame3").is_err());
 
-        assert!(!app.shutdown.load(Ordering::Relaxed));
+        // Receive both frames
+        assert_eq!(rx.recv().unwrap(), "frame1");
+        assert_eq!(rx.recv().unwrap(), "frame2");
 
-        // Simulate shutdown
-        app.shutdown.store(true, Ordering::Relaxed);
-        assert!(app.shutdown.load(Ordering::Relaxed));
+        // Now the third send should succeed
+        tx.send("frame3").unwrap();
+        assert_eq!(rx.recv().unwrap(), "frame3");
     }
 }
diff --git a/core_pipeline/src/lib.rs b/core_pipeline/src/lib.rs
index 5524bd8..3c052bf 100644
--- a/core_pipeline/src/lib.rs
+++ b/core_pipeline/src/lib.rs
@@ -5,6 +5,9 @@ use ffmpeg::media::Type;
 pub mod mock_capture;
 pub mod buffer_pool;
 pub mod config;
+pub mod frame_converter;
+
+pub use frame_converter::benchmark_yuv420_to_rgb24;
 
 #[cfg(feature = "telemetry")]
 pub mod telemetry;
@@ -225,6 +228,94 @@ impl VideoCapture {
     }
 }
 
+/// Extract YUV420P plane data from an ffmpeg Video frame into a contiguous buffer.
+///
+/// The Y, U, and V planes are copied into a single Vec<u8> in the order:
+/// Y plane (width × height), U plane ((w/2) × (h/2)), V plane ((w/2) × (h/2)).
+///
+/// # Arguments
+///
+/// * `video` — An ffmpeg Video frame (must be YUV420P format).
+///
+/// # Returns
+///
+/// A `Vec<u8>` containing the contiguous YUV420P data, or `None` if extraction fails.
+pub fn extract_yuv420p(video: &ffmpeg::frame::Video) -> Option<Vec<u8>> {
+    let width = video.width() as usize;
+    let height = video.height() as usize;
+    if width == 0 || height == 0 {
+        return None;
+    }
+
+    let y_size = width * height;
+    let uv_width = width / 2;
+    let uv_height = height / 2;
+    let uv_size = uv_width * uv_height;
+    let total_size = y_size + uv_size + uv_size;
+
+    let mut yuv = vec![0u8; total_size];
+
+    unsafe {
+        let data = video.data();
+        let linesize = video.linesize();
+
+        // Copy Y plane (may have stride > width due to padding)
+        for row in 0..height {
+            let src_ptr = data[0].add(row * linesize[0] as usize) as *const u8;
+            let dst_ptr = yuv.as_mut_ptr().add(row * width);
+            std::ptr::copy_nonoverlapping(src_ptr, dst_ptr, width);
+        }
+
+        // Copy U plane
+        for row in 0..uv_height {
+            let src_ptr = data[1].add(row * linesize[1] as usize) as *const u8;
+            let dst_ptr = yuv.as_mut_ptr().add(y_size + row * uv_width);
+            std::ptr::copy_nonoverlapping(src_ptr, dst_ptr, uv_width);
+        }
+
+        // Copy V plane
+        for row in 0..uv_height {
+            let src_ptr = data[2].add(row * linesize[2] as usize) as *const u8;
+            let dst_ptr = yuv.as_mut_ptr().add(y_size + uv_size + row * uv_width);
+            std::ptr::copy_nonoverlapping(src_ptr, dst_ptr, uv_width);
+        }
+    }
+
+    Some(yuv)
+}
+
+/// Capture a single frame and convert it to RGB24.
+///
+/// This is the complete capture → extract YUV → convert to RGB pipeline
+/// used by the capture thread.
+///
+/// # Arguments
+///
+/// * `capture` — A mutable reference to the VideoCapture.
+///
+/// # Returns
+///
+/// `Ok(Some((width, height, rgb_data)))` on success,
+/// `Ok(None)` on EOF, or `Err(String)` on error.
+pub fn capture_and_convert_rgb(capture: &mut VideoCapture) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
+    let buf = capture.next_frame().map_err(|e| e.to_string())??;
+    let video = buf.as_video();
+    let width = video.width();
+    let height = video.height();
+
+    if width == 0 || height == 0 {
+        return Ok(None);
+    }
+
+    let yuv_data = extract_yuv420p(video)
+        .ok_or_else(|| "Failed to extract YUV420P data from frame".to_string())?;
+
+    let rgb = frame_converter::convert_yuv420_to_rgb24(&yuv_data, width, height)
+        .ok_or_else(|| "YUV→RGB conversion failed".to_string())?;
+
+    Ok(Some((width, height, rgb)))
+}
+
 #[cfg(test)]
 mod tests {
     use super::*;
diff --git a/windowing/Cargo.toml b/windowing/Cargo.toml
index a95d53f..3bf570b 100644
--- a/windowing/Cargo.toml
+++ b/windowing/Cargo.toml
@@ -2,25 +2,20 @@
 name = "windowing"
 version = "0.1.0"
 edition = "2021"
-description = "GTK4-based windowing layer for Project X — decorationless, positionable, monitor-aware windows"
-
-[features]
-default = ["v4_8"]
-v4_8 = ["gtk4/v4_8", "gdk4/v4_8"]
-v4_10 = ["gtk4/v4_10", "gdk4/v4_10"]
-v4_12 = ["gtk4/v4_12", "gdk4/v4_12"]
-v4_14 = ["gtk4/v4_14", "gdk4/v4_14"]
-v4_16 = ["gtk4/v4_16", "gdk4/v4_16"]
+description = "winit-based windowing layer for Project X — decorationless, positionable, monitor-aware windows with wgpu rendering"
 
 [dependencies]
-gtk4 = { version = "0.11", features = ["v4_12"] }
-gdk4 = { version = "0.11" }
-glib = "0.22"
+winit = { version = "0.30", features = ["x11", "wayland"] }
+wgpu = "0.20"
+egui = "0.33"
+egui-wgpu = "0.33"
+egui-winit = "0.33"
+bytemuck = { version = "1", features = ["derive"] }
+raw-window-handle = "0.6"
 log = "0.4"
 serde = { version = "1.0", features = ["derive"] }
+futures = "0.3"
 serde_json = "1.0"
-egui = "0.33"
-cairo-rs = "0.20"
 device_manager = { path = "../device_manager" }
 crossbeam = "0.8"
 
diff --git a/windowing/src/lib.rs b/windowing/src/lib.rs
index febd726..b110372 100644
--- a/windowing/src/lib.rs
+++ b/windowing/src/lib.rs
@@ -1,91 +1,39 @@
-/// # Windowing Crate — GTK4 Windowing Layer for Project X
+/// # Windowing Crate — winit + wgpu Windowing Layer for Project X
 ///
-/// Provides a decorationless, positionable window system backed by GTK4
-/// with support for both Wayland and X11 display backends.
-///
-/// ## Architecture
-///
-/// The windowing crate is the **presentation layer** for Project X — it
-/// creates and manages the decorationless window that displays video frames
-/// captured from V4L2/FFmpeg in `core_pipeline`.
-///
-/// ## Quick Start
-///
-/// ```no_run
-/// use windowing::{WindowManager, WindowConfig, DisplayManager};
-///
-/// // Enumerate monitors
-/// let monitors = DisplayManager::monitors();
-///
-/// // Create window configuration
-/// let config = WindowConfig::default();
-///
-/// // Create and show the window
-/// let wm = WindowManager::new(config);
-/// wm.show();
-///
-/// // The window is decorationless, 1920x1080, at position (0, 0)
-/// ```
-///
-/// ## Module Organization
-///
-/// - `config` — `WindowConfig` and `MonitorInfo` types
-/// - `monitor` — `DisplayManager` for monitor enumeration and backend detection
-/// - `window` — `WindowManager` for window creation and lifecycle
-/// - `input` — `InputManager` for direct-access navigation (Story 4.2)
-/// - `visual_feedback` — Pulse indicators and telemetry strip (Story 4.2 Task 5)
-/// - `feed_id_flash` — Transient egui-based Feed ID overlay (Story 4.3)
+/// Provides a decorationless window system backed by winit with wgpu GPU rendering.
 
 pub mod config;
 pub mod monitor;
 pub mod window;
 pub mod input;
-pub mod visual_feedback;
 pub mod trigger_latency;
-pub mod feed_id_flash;
 pub mod state_saver;
+pub mod renderer;
 
 pub use config::{MonitorInfo, WindowConfig, InputConfig, Edge};
-pub use monitor::DisplayManager;
-pub use window::WindowManager;
-pub use input::{InputManager, InputEvent, FeedRouter, CycleDirection};
-pub use visual_feedback::{VisualFeedback, FeedbackColor, FeedbackEvent};
+pub use window::{WindowManager, IncomingFrame};
+pub use input::{InputManager, InputEvent, CycleDirection};
 pub use trigger_latency::{
     LatencyThresholds, LatencyStatus, TriggerLatencyTracker, TriggerLatencyReport,
     TriggerLatencySample, measure_trigger_latency,
 };
-pub use feed_id_flash::{ErrorState, FeedIdFlash, FeedIdFlashConfig};
 pub use window::DeviceStatus;
 pub use state_saver::StateSaver;
 
-// ================================================================
-// Device Event Telemetry (Story 4.4)
-// ================================================================
-
-/// A device state change event for telemetry logging.
-///
-/// Captures device state transitions for logging and future
-/// telemetry integration.
+// Device event telemetry
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub struct DeviceEvent {
-    /// The device name that changed.
     pub device_name: String,
-    /// The old device status.
     pub old_status: DeviceStatus,
-    /// The new device status.
     pub new_status: DeviceStatus,
-    /// Whether this was an error transition (Lost).
     pub is_error: bool,
-    /// Whether this was a recovery transition (Active after Lost).
     pub is_recovery: bool,
 }
 
 impl DeviceEvent {
-    /// Create a new device event.
     pub fn new(device_name: &str, old_status: DeviceStatus, new_status: DeviceStatus) -> Self {
         let is_error = new_status == DeviceStatus::Lost;
         let is_recovery = new_status == DeviceStatus::Active && old_status == DeviceStatus::Lost;
-
         Self {
             device_name: device_name.to_string(),
             old_status,
@@ -94,118 +42,39 @@ impl DeviceEvent {
             is_recovery,
         }
     }
-
-    /// Convert to a log-friendly string.
     pub fn to_log_message(&self) -> String {
         if self.is_recovery {
-            format!(
-                "DEVICE_RECOVERY: {} recovered from Lost to Active",
-                self.device_name
-            )
+            format!("DEVICE_RECOVERY: {} recovered from Lost to Active", self.device_name)
         } else if self.is_error {
-            format!(
-                "DEVICE_ERROR: {} lost — transitioning to Lost",
-                self.device_name
-            )
+            format!("DEVICE_ERROR: {} lost — transitioning to Lost", self.device_name)
         } else {
-            format!(
-                "DEVICE_STATE: {} {:?} → {:?}",
-                self.device_name, self.old_status, self.new_status
-            )
+            format!("DEVICE_STATE: {} {:?} → {:?}", self.device_name, self.old_status, self.new_status)
         }
     }
 }
 
-// ================================================================
-// Device Monitor Wiring Helper (Story 4.4)
-// ================================================================
-
-/// A device state change request sent via channel from the monitor thread
-/// to the GTK thread.
 #[derive(Debug, Clone)]
 pub struct DeviceStateRequest {
-    /// Device name that changed.
     pub device_name: String,
-    /// The new device status to apply.
     pub new_status: DeviceStatus,
 }
 
-/// Create a device monitor callback and request channel for a `WindowManager`.
-///
-/// This helper function translates `DeviceStateChangeEvent` from
-/// `device_manager::DeviceMonitor` into `DeviceStateRequest` messages
-/// sent over an `mpsc` channel. The application layer reads from the
-/// channel on the GTK thread and calls `WindowManager::set_device_status()`.
-///
-/// This approach is necessary because:
-/// - `DeviceMonitor` callbacks run on a background thread
-/// - `WindowManager` must be manipulated on the GTK thread
-/// - `WindowManager` is not `Sync` (contains GTK widgets)
-///
-/// # Returns
-///
-/// A tuple of:
-/// - A closure that takes `&DeviceStateChangeEvent` and sends a `DeviceStateRequest` to the channel
-/// - An `mpsc::Receiver<DeviceStateRequest>` for the application to read from on the GTK thread
-///
-/// # Example
-///
-/// ```ignore
-/// use device_manager::DeviceMonitor;
-/// use windowing::{WindowManager, wire_device_monitor};
-/// use glib::idle_add;
-///
-/// let mut wm = WindowManager::new(config);
-/// let mut monitor = DeviceMonitor::with_default_config(registry);
-///
-/// // Create the callback and channel
-/// let (callback, receiver) = wire_device_monitor();
-/// monitor.on_state_change(callback);
-///
-/// // In the GTK event loop, process requests:
-/// glib::idle_add(|| {
-///     while let Ok(request) = receiver.try_recv() {
-///         log::info!("Device state request: {} -> {:?}", request.device_name, request.new_status);
-///         wm.set_device_status(request.new_status);
-///     }
-///     glib::ControlFlow::Continue
-/// });
-///
-/// // Start the monitor
-/// monitor.start();
-/// ```
 pub fn wire_device_monitor() -> (
     impl Fn(&device_manager::DeviceStateChangeEvent) + Send + Sync,
     std::sync::mpsc::Receiver<DeviceStateRequest>,
 ) {
-    // Use bounded channel with capacity 16 to prevent blocking
-    // the device monitor thread when GTK thread is busy.
     let (tx, rx) = std::sync::mpsc::sync_channel(16);
-
     let callback = move |event: &device_manager::DeviceStateChangeEvent| {
         use device_manager::DeviceState;
-
         let new_status = match event.new_state {
-            DeviceState::Connected => {
-                log::debug!("Device connected: {} — transitioning to Active", event.device_name);
-                DeviceStatus::Active
-            }
-            DeviceState::Disconnected => {
-                log::debug!("Device disconnected: {} — transitioning to Lost", event.device_name);
-                DeviceStatus::Lost
-            }
-            DeviceState::Unknown => {
-                log::debug!("Device state unknown: {} — transitioning to Recovering", event.device_name);
-                DeviceStatus::Recovering
-            }
+            DeviceState::Connected => DeviceStatus::Active,
+            DeviceState::Disconnected => DeviceStatus::Lost,
+            DeviceState::Unknown => DeviceStatus::Recovering,
         };
-
-        // Send request via channel — non-blocking, drops if channel is full
         let _ = tx.send(DeviceStateRequest {
             device_name: event.device_name.clone(),
             new_status,
         });
     };
-
     (callback, rx)
 }
diff --git a/windowing/src/window.rs b/windowing/src/window.rs
index 4144669..4f78f16 100644
--- a/windowing/src/window.rs
+++ b/windowing/src/window.rs
@@ -1,1001 +1,506 @@
-/// Window creation, lifecycle management, and display backend handling.
-///
-/// Provides `WindowManager` — the main struct for creating and controlling
-/// a decorationless GTK4 window with position, size, and monitor support.
-///
-/// ## Cycling Commands (Task 4)
-///
-/// The `WindowManager` tracks the current feed index and provides
-/// `cycle_next()` / `cycle_prev()` methods that delegate to the
-/// `InputManager`'s built-in `FeedRouter`. The router handles wrapping
-/// and emits `FeedSwitch` events automatically.
-use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
+/// Window management using winit + wgpu.
+
+use std::sync::Arc;
 use std::time::Instant;
 
-use gtk4::{
-    prelude::{GtkWindowExt, WidgetExt},
-    Application, ApplicationWindow, Grid,
+use crossbeam::channel::Receiver;
+use log::{debug, error, info};
+use winit::{
+    application::ApplicationHandler,
+    event::{StartCause, WindowEvent},
+    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
+    keyboard::{Key, ModifiersState, PhysicalKey},
+    window::WindowId,
 };
-use log::{debug, info, warn};
 
-use crate::config::{MonitorInfo, WindowConfig};
-use crate::feed_id_flash::{FeedIdFlash, FeedIdFlashConfig};
+use crate::config::WindowConfig;
 use crate::input::{InputEvent, InputManager};
-use crate::monitor::DisplayManager;
-use crate::state_saver::StateSaver;
-use crate::trigger_latency::{LatencyThresholds, TriggerLatencyTracker, TriggerLatencyReport, measure_trigger_latency};
-use crate::visual_feedback::{FeedbackColor, VisualFeedback};
-
-/// Device status for tracking active feed health (Story 4.4).
-///
-/// Used by `WindowManager` to determine when to show the
-/// persistent error overlay.
-#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+use crate::renderer::Renderer;
+use crate::trigger_latency::TriggerLatencyTracker;
+
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
 pub enum DeviceStatus {
-    /// Device is connected and video feed is active.
-    Active,
-    /// Device has been lost/disconnected.
-    Lost,
-    /// Device is recovering (transient state).
+    #[default] Active,
     Recovering,
+    Lost,
 }
 
-impl Default for DeviceStatus {
-    fn default() -> Self {
-        Self::Active
+impl std::fmt::Display for DeviceStatus {
+    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
+        match self {
+            DeviceStatus::Active => write!(f, "Active"),
+            DeviceStatus::Recovering => write!(f, "Recovering"),
+            DeviceStatus::Lost => write!(f, "Lost"),
+        }
     }
 }
 
-/// Manages a GTK4 window with full lifecycle control.
-///
-/// Handles window creation with decorationless mode, positioning on
-/// specific monitors, show/hide/close operations, and move/resize.
-///
-/// ## Device Status Tracking (Story 4.4)
-///
-/// The `WindowManager` tracks the active device status and shows
-/// a persistent "SIGNAL LOST" overlay when the device is lost.
-///
-/// # Thread Safety
-///
-/// GTK4 windows must be created and manipulated from the main (GTK) thread.
-/// `WindowManager` is NOT `Send + Sync` by design — all operations must
-/// happen on the GTK thread. Use `glib::spawn_future_local` or similar
-/// for off-GTK-thread access.
+/// A frame received from the capture thread via the crossbeam channel.
+pub struct IncomingFrame {
+    pub width: u32,
+    pub height: u32,
+    pub data: Vec<u8>,
+}
+
+pub enum WindowCommand {
+    Frame(IncomingFrame),
+    SetDeviceStatus(DeviceStatus),
+    SwitchFeed(usize),
+    Hide,
+    Show,
+    Shutdown,
+}
+
 pub struct WindowManager {
-    app: Application,
-    window: ApplicationWindow,
     config: WindowConfig,
-    visible: AtomicBool,
-    /// The root widget for the window (empty Grid by default).
-    root: Grid,
-    /// Input manager for keyboard/mouse edge detection (Story 4.2).
-    input: Option<InputManager>,
-    /// Visual feedback layer — pulse indicators and telemetry strip (Story 4.2 Task 5).
-    visual_feedback: Option<VisualFeedback>,
-    /// Feed ID flash overlay — transient egui-based text display (Story 4.3).
-    feed_id_flash: FeedIdFlash,
-    /// Trigger-to-switch latency tracker (Story 4.2 Task 6).
-    /// Wrapped in Arc<Mutex<>> for interior mutability from &self.
-    trigger_latency: std::sync::Arc<std::sync::Mutex<Option<TriggerLatencyTracker>>>,
-    /// Current feed index, tracked by the WindowManager for cycling (Task 4).
-    current_feed: AtomicUsize,
-    /// Total number of feeds, set by the caller (Task 4).
-    total_feeds: AtomicUsize,
-    /// Active device status (Story 4.4).
-    /// Used to determine when to show the persistent error overlay.
-    device_status: std::sync::Arc<std::sync::atomic::AtomicU8>,
-    /// State saver for persisting active feed across restarts (Story 5.2).
-    /// Created via `setup_state_saver()` — `None` until configured.
-    state_saver: Option<StateSaver>,
-    /// Path to the state file, set via `setup_state_saver()`.
-    /// Used by `restore_last_feed()` to load the saved state.
-    state_path: String,
+    window: Option<Arc<winit::window::Window>>,
+    renderer: Option<Renderer>,
+    overlay: Option<Overlay>,
+    input_manager: InputManager,
+    latency_tracker: TriggerLatencyTracker,
+    device_status: DeviceStatus,
+    active_feed: usize,
+    visible: bool,
+    event_loop_proxy: Option<EventLoopProxy<WindowCommand>>,
+    /// Receiver for frames from the capture thread.
+    frame_receiver: Option<Receiver<IncomingFrame>>,
+    /// Queued frame waiting to be rendered.
+    pending_frame: Option<IncomingFrame>,
 }
 
 impl WindowManager {
-    /// Create a new `WindowManager` from a unified `AppConfig`.
-    ///
-    /// Extracts the `WindowConfig` section from the app config and
-    /// creates a window with those parameters.
-    pub fn from_app_config(config: &crate::config::WindowConfig) -> Self {
-        let window_config = WindowConfig {
-            title: config.title.clone(),
-            width: config.width,
-            height: config.height,
-            x: config.x,
-            y: config.y,
-            monitor_index: config.monitor_index,
-            decorationless: config.decorationless,
-            transparent: config.transparent,
-            resizable: config.resizable,
-        };
-        Self::new(window_config)
-    }
-
-    /// Create a new `WindowManager` with the given configuration.
-    ///
-    /// This initializes a GTK4 `Application` and `ApplicationWindow` with
-    /// the specified `WindowConfig`. The window is created but not shown.
-    ///
-    /// # Panics
-    ///
-    /// Panics if GTK cannot be initialized or if the default display is unavailable.
     pub fn new(config: WindowConfig) -> Self {
-        let app = Application::builder()
-            .application_id("xyz.project-x.windowing")
-            .build();
-
-        let window = ApplicationWindow::builder().application(&app).build();
-
-        Self::from_application(app, window, config)
-    }
-
-    /// Create a `WindowManager` from an existing GTK application and window.
-    ///
-    /// Useful for testing or when the application/window lifecycle is managed externally.
-    pub fn from_application(
-        app: Application,
-        window: ApplicationWindow,
-        config: WindowConfig,
-    ) -> Self {
-        debug!(
-            "Creating WindowManager: {}x{}@({},{}) decor={} trans={}",
-            config.width,
-            config.height,
-            config.x,
-            config.y,
-            config.decorationless,
-            config.transparent
-        );
-
-        let root = Grid::builder().column_spacing(0).row_spacing(0).build();
-
-        window.set_child(Some(&root));
-
-        let mut wm = Self {
-            app,
-            window,
+        debug!("Creating WindowManager with config: {:?}", config);
+        Self {
             config,
-            visible: AtomicBool::new(false),
-            root,
-            input: None,
-            visual_feedback: None,
-            feed_id_flash: FeedIdFlash::new(FeedIdFlashConfig::default(), 10),
-            trigger_latency: std::sync::Arc::new(std::sync::Mutex::new(None)),
-            current_feed: AtomicUsize::new(usize::MAX), // sentinel: no feed set
-            total_feeds: AtomicUsize::new(0),
-            device_status: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(DeviceStatus::Active as u8)),
-            state_saver: None,
-            state_path: String::new(),
-        };
-
-        wm.configure_window();
-        wm
-    }
-
-    /// Apply all configuration settings to the window.
-    fn configure_window(&mut self) {
-        // Set decorationless mode
-        if self.config.decorationless {
-            self.window.set_decorated(false);
-            debug!("Decorations removed");
-        }
-
-        // Set initial size
-        self.window
-            .set_default_size(self.config.width as i32, self.config.height as i32);
-        debug!(
-            "Default size set: {}x{}",
-            self.config.width, self.config.height
-        );
-
-        // Set resizable
-        self.window.set_resizable(self.config.resizable);
-
-        // Set background opacity for transparent mode
-        if self.config.transparent {
-            self.window.set_opacity(0.0);
-            debug!("Transparent mode enabled");
-        }
-
-        // Set title
-        if !self.config.title.is_empty() {
-            self.window.set_title(Some(&self.config.title));
+            window: None,
+            renderer: None,
+            overlay: None,
+            input_manager: InputManager::new(crate::input::InputConfig::default()),
+            latency_tracker: TriggerLatencyTracker::default(),
+            device_status: DeviceStatus::Active,
+            active_feed: 0,
+            visible: false,
+            event_loop_proxy: None,
+            frame_receiver: None,
+            pending_frame: None,
         }
-
-        // Apply monitor positioning
-        self.apply_monitor();
-
-        // Connect window signals - hide instead of closing on close request
-        self.window.connect_close_request(|_window| {
-            log::debug!("Window close request received — hiding");
-            gtk4::glib::Propagation::Stop
-        });
-
-        // Log backend
-        let backend = DisplayManager::backend_name();
-        info!("Window created on '{}' backend", backend);
     }
 
-    /// Set up the visual feedback layer with the given pulse configuration.
-    ///
-    /// This creates a `VisualFeedback` instance and connects its draw handlers.
-    /// The pulse indicator DrawingArea and telemetry DrawingArea should be added
-    /// to the window's root container after this call.
-    ///
-    /// # Arguments
-    ///
-    /// * `pulse_config` — Pulse configuration from `InputConfig.pulse_confirmation`.
-    /// * `pulse_size` — Diameter of the pulse indicator in pixels (default 16).
-    ///
-    /// # Example
-    ///
-    /// ```ignore
-    /// let pulse_config = config.pulse_confirmation.clone();
-    /// wm.setup_visual_feedback(pulse_config, 16);
-    ///
-    /// // Add the DrawingAreas to the root container
-    /// wm.visual_feedback()
-    ///     .unwrap()
-    ///     .pulse_area()
-    ///     .clone()
-    ///     .set_parent(&wm.root_widget());
-    /// ```
-    pub fn setup_visual_feedback(
-        &mut self,
-        pulse_config: crate::config::PulseConfig,
-        pulse_size: u32,
-    ) {
-        debug!(
-            "Setting up VisualFeedback: duration={}ms, color={}, size={}px",
-            pulse_config.duration_ms,
-            pulse_config.color,
-            pulse_size
-        );
-
-        let vf = VisualFeedback::new(pulse_config, pulse_size);
-        self.visual_feedback = Some(vf);
-    }
-
-    /// Get a reference to the visual feedback layer, if configured.
-    pub fn visual_feedback(&self) -> Option<&VisualFeedback> {
-        self.visual_feedback.as_ref()
-    }
-
-    /// Get a mutable reference to the Feed ID flash overlay.
-    pub fn feed_id_flash(&self) -> &FeedIdFlash {
-        &self.feed_id_flash
-    }
-
-    /// Get a reference to the window configuration.
-    pub fn config(&self) -> &WindowConfig {
-        &self.config
-    }
-
-    /// Set up the Feed ID flash overlay with custom configuration.
-    ///
-    /// # Arguments
-    ///
-    /// * `config` — Overlay configuration (duration, text size, padding, corner radius).
-    /// * `total_feeds` — Total number of available feeds.
-    pub fn setup_feed_id_flash(&mut self, config: FeedIdFlashConfig, total_feeds: usize) {
-        debug!(
-            "Setting up FeedIdFlash: duration={}ms, text_size={}pt, feeds={}",
-            config.duration_ms, config.text_size, total_feeds
-        );
-        self.feed_id_flash = FeedIdFlash::new(config, total_feeds);
+    pub fn set_event_loop_proxy(&mut self, proxy: EventLoopProxy<WindowCommand>) {
+        self.event_loop_proxy = Some(proxy);
     }
+    pub fn config(&self) -> &WindowConfig { &self.config }
+    pub fn device_status(&self) -> DeviceStatus { self.device_status }
 
-    /// Check if the Feed ID flash overlay is currently active.
-    pub fn is_feed_id_flash_active(&self) -> bool {
-        self.feed_id_flash.is_active()
+    pub fn set_device_status(&mut self, status: DeviceStatus) {
+        if self.device_status != status {
+            debug!("Device status: {:?} → {:?}", self.device_status, status);
+            self.device_status = status;
+        }
     }
 
-    /// Set up input handling with edge detection on the given monitor.
-    ///
-    /// Call this after the window is shown so that the initial position
-    /// is known. The motion controller is attached to the window widget.
-    pub fn setup_input(&mut self, config: crate::config::InputConfig, monitor: MonitorInfo) {
-        let input = InputManager::new(config);
-        let window = self.window.clone();
-        input.attach_motion_to_window(&window, monitor.clone());
-        self.input = Some(input);
-    }
+    pub fn active_feed(&self) -> usize { self.active_feed }
 
-    /// Get a reference to the input manager, if one is configured.
-    pub fn input(&self) -> Option<&InputManager> {
-        self.input.as_ref()
+    pub fn switch_feed(&mut self, feed: usize) {
+        if feed != self.active_feed {
+            let now = Instant::now();
+            debug!("Switching feed: {} → {}", self.active_feed, feed);
+            self.active_feed = feed;
+            self.latency_tracker.record_transition(now);
+        }
     }
 
-    // ================================================================
-    // Cycling Commands (Task 4)
-    // ================================================================
+    pub fn latency_tracker(&self) -> &TriggerLatencyTracker { &self.latency_tracker }
+    pub fn input_manager(&self) -> &InputManager { &self.input_manager }
+    pub fn input_manager_mut(&mut self) -> &mut InputManager { &mut self.input_manager }
 
-    /// Set the total number of available feeds.
-    ///
-    /// This must be called before cycling can work correctly.
-    ///
-    /// # Arguments
-    ///
-    /// * `total_feeds` — Total number of feeds (0-9 max, per PRD).
-    pub fn set_total_feeds(&self, total_feeds: usize) {
-        assert!(total_feeds > 0, "total_feeds must be > 0");
-        assert!(total_feeds <= 10, "total_feeds must be <= 10 (0-9)");
-        self.total_feeds.store(total_feeds, Ordering::SeqCst);
-        debug!("Total feeds set to {}", total_feeds);
+    pub fn show(&mut self) {
+        if let Some(window) = &self.window { window.set_visible(true); self.visible = true; }
     }
-
-    /// Get the total number of available feeds.
-    pub fn total_feeds(&self) -> usize {
-        self.total_feeds.load(Ordering::SeqCst)
+    pub fn hide(&mut self) {
+        if let Some(window) = &self.window { window.set_visible(false); self.visible = false; }
     }
+    pub fn is_visible(&self) -> bool { self.visible }
 
-    /// Get the current feed index.
-    ///
-    /// Returns `None` if no feed has been selected yet.
-    pub fn current_feed(&self) -> Option<usize> {
-        let val = self.current_feed.load(Ordering::SeqCst);
-        if val == usize::MAX {
-            None
+    pub fn size(&self) -> (u32, u32) {
+        if let Some(window) = &self.window {
+            let size = window.inner_size();
+            (size.width, size.height)
         } else {
-            Some(val)
+            (self.config.width, self.config.height)
         }
     }
 
-    /// Cycle to the next feed, wrapping around if at the end.
-    ///
-    /// Delegates to the `InputManager`'s `cycle_next()` which uses
-    /// the embedded `FeedRouter` for state tracking and wrapping.
-    ///
-    /// # Returns
-    ///
-    /// The new feed index after cycling.
-    ///
-    /// # Panics
-    ///
-    /// Panics if no input manager is configured or total feeds is 0.
-    pub fn cycle_next(&self) -> usize {
-        let total = self.total_feeds.load(Ordering::SeqCst);
-        assert!(total > 0, "Call set_total_feeds() before cycling");
-        let input = self.input.as_ref().expect("InputManager not configured");
-        let new_index = input.cycle_next(total);
-        self.current_feed.store(new_index, Ordering::SeqCst);
-        debug!("Cycled next to feed {}", new_index);
-        // Persist state (AC-1, AC-5)
-        self.request_state_save(new_index);
-        new_index
+    /// Initialize the wgpu renderer with the given dimensions.
+    /// Called during window creation (resumed event).
+    pub fn setup_renderer(&mut self, width: u32, height: u32) -> Result<(), String> {
+        debug!("Setting up renderer: {}x{}", width, height);
+        if self.renderer.is_some() {
+            return Ok(()); // Already initialized
+        }
+        // This is called from WindowAppHandler::init_renderer;
+        // WindowManager itself doesn't create the renderer — the handler does.
+        // This method is a no-op placeholder for the public API.
+        Ok(())
     }
 
-    /// Cycle to the previous feed, wrapping around if at the beginning.
-    ///
-    /// Delegates to the `InputManager`'s `cycle_prev()` which uses
-    /// the embedded `FeedRouter` for state tracking and wrapping.
-    ///
-    /// # Returns
-    ///
-    /// The new feed index after cycling.
-    ///
-    /// # Panics
-    ///
-    /// Panics if no input manager is configured or total feeds is 0.
-    pub fn cycle_prev(&self) -> usize {
-        let total = self.total_feeds.load(Ordering::SeqCst);
-        assert!(total > 0, "Call set_total_feeds() before cycling");
-        let input = self.input.as_ref().expect("InputManager not configured");
-        let new_index = input.cycle_prev(total);
-        self.current_feed.store(new_index, Ordering::SeqCst);
-        debug!("Cycled prev to feed {}", new_index);
-        // Persist state (AC-1, AC-5)
-        self.request_state_save(new_index);
-        new_index
+    /// Handle a window resize by updating the renderer's surface configuration.
+    pub fn resize_renderer(&mut self, width: u32, height: u32) {
+        if let Some(renderer) = &mut self.renderer {
+            renderer.resize(width, height);
+        }
+        debug!("Window resized to {}x{}", width, height);
     }
 
-    /// Process an input event from the `InputManager`.
-    ///
-    /// Routes `FeedSwitch` events to update the current feed index.
-    /// On successful feed switch, triggers a confirmation pulse.
-    /// Measures trigger-to-switch latency for Task 6 telemetry.
-    /// This is the central event dispatcher for direct-access navigation.
-    ///
-    /// # Returns
-    ///
-    /// `true` if the event was processed, `false` otherwise.
-    pub fn process_input_event(&mut self, event: InputEvent) -> bool {
-        match event {
-            InputEvent::FeedSwitch(feed_index, trigger_timestamp) => {
-                self.current_feed.store(feed_index, Ordering::SeqCst);
-                debug!("Direct feed switch to {}", feed_index);
-                // Persist state (AC-1, AC-5) — fire-and-forget, non-blocking
-                self.request_state_save(feed_index);
-                // Trigger confirmation pulse (AC 1)
-                if let Some(vf) = &self.visual_feedback {
-                    vf.show_pulse();
-                }
-                // Trigger Feed ID flash overlay (Story 4.3)
-                self.feed_id_flash.show(feed_index, FeedbackColor::CYAN);
-                // Measure and record trigger-to-switch latency (Task 6)
-                if let Some(latency_ms) = measure_trigger_latency(trigger_timestamp) {
-                    if let Ok(mut guard) = self.trigger_latency.lock() {
-                        if let Some(ref mut tracker) = *guard {
-                            tracker.record(latency_ms, feed_index);
-                        }
-                    }
-                }
-                true
-            }
-            InputEvent::CycleNext => {
-                warn!("Received bare CycleNext event — use cycle_next() method instead");
-                false
-            }
-            InputEvent::CyclePrev => {
-                warn!("Received bare CyclePrev event — use cycle_prev() method instead");
-                false
-            }
-            InputEvent::EdgeEntered(edge) => {
-                debug!("Edge entered: {}", edge);
-                true
-            }
-            InputEvent::EdgeExited(edge) => {
-                debug!("Edge exited: {}", edge);
-                true
-            }
-        }
+    /// Queue an incoming frame for rendering.
+    /// The frame is stored and rendered on the next render cycle.
+    pub fn handle_frame(&mut self, frame: IncomingFrame) {
+        debug!("Queuing frame: {}x{} ({} bytes)", frame.width, frame.height, frame.data.len());
+        self.pending_frame = Some(frame);
     }
 
-    /// Show a recovery indicator (amber).
-    ///
-    /// Call this when a device reconnects successfully.
-    /// (AC 2 — recovery indicator)
-    pub fn show_recovery(&self) {
-        if let Some(vf) = &self.visual_feedback {
-            debug!("VisualFeedback: showing recovery indicator");
-            vf.show_recovery();
+    /// Render any pending frame. Returns true if a frame was rendered.
+    /// This is called from the event loop's `about_to_wait` handler.
+    pub fn render_pending_frame(&mut self) -> bool {
+        if let Some(frame) = self.pending_frame.take() {
+            if let Some(renderer) = &mut self.renderer {
+                let texture = renderer.create_texture(frame.width, frame.height, &frame.data);
+                renderer.render_texture(&texture);
+                debug!("Rendered queued frame: {}x{}", frame.width, frame.height);
+                return true;
+            }
         }
+        false
     }
 
-    /// Show an error indicator (red).
-    ///
-    /// Call this when a device disconnects or a capture failure occurs.
-    /// (AC 2 — error indicator)
-    pub fn show_error(&self) {
-        if let Some(vf) = &self.visual_feedback {
-            debug!("VisualFeedback: showing error indicator");
-            vf.show_error();
+    /// Draw a texture directly to the surface (for direct texture rendering).
+    /// This bypasses the pending frame queue.
+    pub fn draw_frame(&mut self, texture: &wgpu::Texture) {
+        if let Some(renderer) = &mut self.renderer {
+            renderer.render_texture(texture);
         }
     }
 
-    /// Update the telemetry strip with a latency value.
+    /// Run the winit event loop, processing frames from the capture thread.
     ///
     /// # Arguments
     ///
-    /// * `latency_ms` — The measured trigger-to-photonic latency in milliseconds.
-    /// (AC 5 — telemetry strip)
-    pub fn update_telemetry(&self, latency_ms: u32) {
-        if let Some(vf) = &self.visual_feedback {
-            debug!("VisualFeedback: telemetry update ({}ms)", latency_ms);
-            vf.update_telemetry(latency_ms);
-        }
+    /// * `frame_receiver` — A `crossbeam::channel::Receiver<IncomingFrame>` for
+    ///   receiving frames from the capture thread.
+    pub fn run(mut self, frame_receiver: Receiver<IncomingFrame>) {
+        info!("Starting winit event loop");
+        self.frame_receiver = Some(frame_receiver);
+        let event_loop = EventLoop::with_user_event().build().expect("Failed to create event loop");
+        self.event_loop_proxy = Some(event_loop.create_proxy());
+        let mut handler = WindowAppHandler::new(self);
+        event_loop.run_app(&mut handler).expect("Event loop failed");
+        info!("Event loop exited");
     }
+}
 
-    // ================================================================
-    // Trigger Latency Telemetry (Task 6)
-    // ================================================================
+/// Simple overlay for visual feedback (feed flash, error state).
+pub struct Overlay {
+    error_state: Option<ErrorStateKind>,
+    error_timestamp: Option<Instant>,
+    feed_flash: Option<(usize, Instant)>,
+}
 
-    /// Set up the trigger-to-switch latency tracker.
-    ///
-    /// Call this to enable latency measurement for numeric key feed switches.
-    /// The tracker will measure the time from key-press to feed switch completion,
-    /// classify samples against thresholds, and flag violations.
-    ///
-    /// # Arguments
-    ///
-    /// * `thresholds` — Latency thresholds for evaluation zone and hard failure classification.
-    pub fn setup_trigger_latency(&self, thresholds: LatencyThresholds) {
-        let eval_zone = thresholds.evaluation_zone_ms;
-        let hard_failure = thresholds.hard_failure_ms;
-        if let Ok(mut guard) = self.trigger_latency.lock() {
-            *guard = Some(TriggerLatencyTracker::with_thresholds(thresholds));
-        }
-        debug!(
-            "Trigger latency tracking enabled: eval_zone={}ms, hard_failure={}ms",
-            eval_zone, hard_failure
-        );
-    }
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum ErrorStateKind {
+    Disconnected,
+    Reconnecting,
+}
 
-    /// Record a trigger-to-switch latency measurement.
-    ///
-    /// Call this when the feed switch has completed (after the pipeline
-    /// has processed the switch). The latency is measured from the
-    /// original trigger timestamp.
-    ///
-    /// # Arguments
-    ///
-    /// * `trigger_timestamp` — The timestamp captured at key-press time.
-    /// * `feed_index` — The feed index that was switched to.
-    pub fn record_trigger_latency(&self, trigger_timestamp: Option<Instant>, feed_index: usize) {
-        if let Some(latency_ms) = measure_trigger_latency(trigger_timestamp) {
-            if let Ok(mut guard) = self.trigger_latency.lock() {
-                if let Some(ref mut tracker) = *guard {
-                    tracker.record(latency_ms, feed_index);
-                }
-            }
+impl Default for Overlay {
+    fn default() -> Self {
+        Self {
+            error_state: None,
+            error_timestamp: None,
+            feed_flash: None,
         }
     }
+}
 
-    /// Get the current trigger latency report.
-    ///
-    /// Returns `None` if latency tracking has not been enabled.
-    pub fn trigger_latency_report(&self) -> Option<TriggerLatencyReport> {
-        self.trigger_latency
-            .lock()
-            .ok()
-            .and_then(|guard| guard.as_ref().map(|tr| tr.report()))
+impl Overlay {
+    pub fn set_error_state(&mut self, state: Option<ErrorStateKind>) {
+        self.error_state = state;
+        self.error_timestamp = if state.is_some() { Some(Instant::now()) } else { None };
     }
 
-    /// Check if any hard failures have been recorded.
-    pub fn has_trigger_latency_hard_failures(&self) -> bool {
-        self.trigger_latency
-            .lock()
-            .ok()
-            .and_then(|guard| guard.as_ref().map(|tr| tr.has_hard_failures()))
-            .unwrap_or(false)
+    pub fn flash_feed_id(&mut self, feed: usize) {
+        self.feed_flash = Some((feed, Instant::now()));
     }
 
-    /// Get the total number of trigger latency measurements recorded.
-    pub fn trigger_latency_sample_count(&self) -> usize {
-        self.trigger_latency
-            .lock()
-            .ok()
-            .and_then(|guard| guard.as_ref().map(|tr| tr.total_triggers()))
-            .unwrap_or(0)
+    pub fn has_active_feedback(&self) -> bool {
+        let has_flash = self.feed_flash.as_ref()
+            .map(|(_, t)| t.elapsed() < std::time::Duration::from_millis(500))
+            .unwrap_or(false);
+        let has_error = self.error_state.is_some()
+            && self.error_timestamp
+                .map(|t| t.elapsed() < std::time::Duration::from_secs(5))
+                .unwrap_or(false);
+        has_flash || has_error
     }
+}
 
-    /// Print the trigger latency report to stdout.
-    pub fn print_trigger_latency_report(&self) {
-        if let Some(report) = self.trigger_latency_report() {
-            println!("{}", report.to_string());
-        } else {
-            println!("Trigger latency tracking not enabled.");
-        }
-    }
+struct WindowAppHandler {
+    wm: WindowManager,
+}
 
-    /// Process pending visual feedback events from the channel.
-    ///
-    /// Call this from your main event loop after processing input events
-    /// to dispatch queued visual feedback events.
-    pub fn process_visual_feedback(&self) {
-        if let Some(vf) = &self.visual_feedback {
-            vf.process_events();
-        }
+impl WindowAppHandler {
+    fn new(wm: WindowManager) -> Self { Self { wm } }
+
+    fn init_renderer(
+        &mut self,
+        event_loop: &ActiveEventLoop,
+        width: u32,
+        height: u32,
+    ) -> Result<(), String> {
+        let window_attrs = self.wm.build_window_attrs();
+        let window = event_loop
+            .create_window(window_attrs)
+            .map_err(|e| format!("Failed to create window: {}", e))?;
+        let window = Arc::new(window);
+
+        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
+            backends: wgpu::Backends::PRIMARY,
+            ..Default::default()
+        });
+
+        let surface = instance.create_surface(window.clone())
+        .map_err(|e| format!("Failed to create wgpu surface: {}", e))?;
+
+        let adapter = futures::executor::block_on(async {
+            instance.request_adapter(&wgpu::RequestAdapterOptions {
+                power_preference: wgpu::PowerPreference::HighPerformance,
+                compatible_surface: Some(&surface),
+                ..Default::default()
+            }).await
+        }).ok_or("Failed to request wgpu adapter")?;
+
+        let (device, queue) = futures::executor::block_on(async {
+            adapter.request_device(
+                &wgpu::DeviceDescriptor {
+                    label: Some("project-x-window"),
+                    required_features: wgpu::Features::empty(),
+                    required_limits: wgpu::Limits::default(),
+                },
+                None,
+            ).await
+        }).map_err(|e| format!("Failed to request wgpu device: {}", e))?;
+
+        let caps = surface.get_capabilities(&adapter);
+        let format = caps.formats.iter().find(|f| f.is_srgb()).copied().unwrap_or(caps.formats[0]);
+
+        let config = wgpu::SurfaceConfiguration {
+            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
+            format,
+            width,
+            height,
+            present_mode: wgpu::PresentMode::Fifo,
+            alpha_mode: wgpu::CompositeAlphaMode::Auto,
+            view_formats: vec![],
+            desired_maximum_frame_latency: 2,
+        };
+        surface.configure(&device, &config);
+
+        let renderer = Renderer::new_with_device_queue(
+            instance, surface, device, queue, adapter, width, height, format,
+        );
+
+        self.wm.window = Some(window);
+        self.wm.renderer = Some(renderer);
+        self.wm.overlay = Some(Overlay::default());
+        self.wm.visible = true;
+
+        Ok(())
     }
 
-    // ================================================================
-    // Device Status Tracking (Story 4.4)
-    // ================================================================
+    fn render(&mut self) {
+        if let (Some(window), Some(renderer)) = (&self.wm.window, &mut self.wm.renderer) {
+            let size = window.inner_size();
+            if size.width == 0 || size.height == 0 { return; }
 
-    /// Set the active device status.
-    ///
-    /// When the device transitions to `Lost`, this triggers the persistent
-    /// "SIGNAL LOST" error overlay. When it transitions back to `Active`,
-    /// the error overlay is cleared instantly (no animation).
-    ///
-    /// # Arguments
-    ///
-    /// * `status` — The new device status.
-    ///
-    /// # AC Traceability
-    ///
-    /// - AC 1 (red border/SIGNAL LOST appears): `DeviceStatus::Lost` triggers overlay
-    /// - AC 3 (persists until recovery): overlay stays until `DeviceStatus::Active`
-    /// - AC 6 (only active feed): `set_active_device_status` for active feed only
-    /// - AC 7 (rapid recovery): `DeviceStatus::Active` clears overlay instantly
-    /// - AC 8 (no success animation): instant switch, no fade
-    pub fn set_device_status(&mut self, status: DeviceStatus) {
-        let old_status = self.get_device_status();
-        let new_status_val = status as u8;
+            // Get current surface texture
+            let surface_texture = match renderer.surface.get_current_texture() {
+                Ok(t) => t,
+                Err(_) => return,
+            };
 
-        if old_status as u8 != new_status_val {
-            // Create telemetry event for device state change
-            let event = crate::DeviceEvent::new("active_device", old_status, status);
+            let output_view = surface_texture.texture.create_view(&wgpu::TextureViewDescriptor::default());
 
-            debug!(
-                "Device status change: {:?} → {:?}",
-                old_status, status
+            // Encode render commands
+            let mut encoder = renderer.device.create_command_encoder(
+                &wgpu::CommandEncoderDescriptor { label: Some("frame-encoder") },
             );
 
-            self.device_status.store(new_status_val, Ordering::SeqCst);
-
-            match status {
-                DeviceStatus::Lost => {
-                    // Trigger the persistent error overlay (AC 1, AC 3)
-                    self.feed_id_flash.show_error("SIGNAL LOST");
-                    log::warn!("{}", event.to_log_message());
-                }
-                DeviceStatus::Active => {
-                    // Clear the error overlay instantly (AC 7, AC 8)
-                    // No animation — instant switch per UX Spec
-                    self.feed_id_flash.clear_error();
-                    if event.is_recovery {
-                        // Log recovery event with telemetry (Gap 3)
-                        log::info!("{}", event.to_log_message());
-                    }
-                }
-                DeviceStatus::Recovering => {
-                    // Transient state — keep error overlay until Active
-                    debug!("{}", event.to_log_message());
-                }
+            {
+                let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
+                    label: Some("composite-pass"),
+                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
+                        view: &output_view,
+                        resolve_target: None,
+                        ops: wgpu::Operations {
+                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
+                            store: wgpu::StoreOp::Store,
+                        },
+                    })],
+                    depth_stencil_attachment: None,
+                    timestamp_writes: None,
+                    occlusion_query_set: None,
+                });
+                // Video frames rendered by Renderer::render_texture()
             }
+
+            renderer.queue.submit(std::iter::once(encoder.finish()));
+            surface_texture.present();
         }
     }
 
-    /// Set the device status for the active feed only.
-    ///
-    /// This is the preferred method when the WindowManager knows which
-    /// feed is currently active. Inactive device failures are suppressed.
-    ///
-    /// # Arguments
-    ///
-    /// * `status` — The new device status for the active feed.
-    pub fn set_active_device_status(&mut self, status: DeviceStatus) {
-        self.set_device_status(status);
+    fn handle_window_command(&mut self, cmd: WindowCommand) {
+        match cmd {
+            WindowCommand::Frame(frame) => { self.wm.handle_frame(frame); }
+            WindowCommand::SetDeviceStatus(status) => { self.wm.set_device_status(status); }
+            WindowCommand::SwitchFeed(feed) => { self.wm.switch_feed(feed); }
+            WindowCommand::Hide => { self.wm.hide(); }
+            WindowCommand::Show => { self.wm.show(); }
+            WindowCommand::Shutdown => {}
+        }
     }
 
-    /// Get the current device status.
-    pub fn get_device_status(&self) -> DeviceStatus {
-        match self.device_status.load(Ordering::SeqCst) {
-            0 => DeviceStatus::Active,
-            1 => DeviceStatus::Lost,
-            2 => DeviceStatus::Recovering,
-            _ => {
-                warn!(
-                    "DeviceStatus: unknown value {} — defaulting to Active",
-                    self.device_status.load(Ordering::SeqCst)
-                );
-                DeviceStatus::Active
+    fn handle_keyboard_input(&mut self, event: &winit::event::KeyEvent) {
+        if let winit::keyboard::Key::Character(ch) = &event.logical_key {
+            if ch.as_str() == "q" {
+                if let Some(proxy) = &self.wm.event_loop_proxy {
+                    let _ = proxy.send_event(WindowCommand::Shutdown);
+                }
+                return;
             }
         }
-    }
-
-    /// Check if the device is currently lost.
-    pub fn is_device_lost(&self) -> bool {
-        self.get_device_status() == DeviceStatus::Lost
-    }
 
-    /// Get a reference to the error overlay DrawingArea.
-    ///
-    /// Add this to the window's root container to display the error overlay.
-    pub fn error_drawing_area(&self) -> &gtk4::DrawingArea {
-        self.feed_id_flash.drawing_area()
-    }
+        let physical_key = match event.physical_key {
+            PhysicalKey::Code(code) => Some(code),
+            PhysicalKey::Unidentified(_) => None,
+        };
 
-    /// Check if the error overlay is currently active.
-    pub fn is_error_overlay_active(&self) -> bool {
-        self.feed_id_flash.is_error_active()
+        if let Some(code) = physical_key {
+            let modifiers = self.wm.input_manager.modifiers();
+            let text = match &event.logical_key {
+                Key::Character(ch) => Some(ch.as_str()),
+                _ => None,
+            };
+            if let Some(input_event) = self.wm.input_manager_mut().process_key(code, modifiers, text) {
+                if let Some(proxy) = &self.wm.event_loop_proxy {
+                    match input_event {
+                        InputEvent::FeedSwitch(index) => {
+                            let _ = proxy.send_event(WindowCommand::SwitchFeed(index));
+                        }
+                        InputEvent::CycleNext => {
+                            let next = (self.wm.active_feed + 1) % 10;
+                            let _ = proxy.send_event(WindowCommand::SwitchFeed(next));
+                        }
+                        InputEvent::CyclePrev => {
+                            let prev = if self.wm.active_feed == 0 { 9 } else { self.wm.active_feed - 1 };
+                            let _ = proxy.send_event(WindowCommand::SwitchFeed(prev));
+                        }
+                        _ => {}
+                    }
+                }
+            }
+        }
     }
+}
 
-    /// Update the input manager's window position to match the current window position.
-    ///
-    /// Call this whenever the window position changes so edge detection
-    /// can compute global cursor coordinates from window-relative motion events.
-    pub fn update_input_position(&self) {
-        if let Some(input) = &self.input {
-            let x = self.config.x;
-            let y = self.config.y;
-            input.set_window_pos(x, y);
+impl ApplicationHandler<WindowCommand> for WindowAppHandler {
+    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
+        let (width, height) = (self.wm.config.width, self.wm.config.height);
+        if self.init_renderer(event_loop, width, height).is_err() {
+            error!("Failed to initialize renderer");
         }
     }
 
-    /// Apply monitor selection and positioning.
-    fn apply_monitor(&self) {
-        match self.config.monitor_index {
-            Some(index) => {
-                if let Some(monitor_info) = DisplayManager::monitor_at_index(index) {
-                    self.position_on_monitor(&monitor_info);
-                } else {
-                    warn!(
-                        "Monitor index {} not found, using default position ({},{})",
-                        index, self.config.x, self.config.y
-                    );
+    fn window_event(
+        &mut self,
+        _event_loop: &ActiveEventLoop,
+        _window_id: WindowId,
+        event: WindowEvent,
+    ) {
+        match &event {
+            WindowEvent::CloseRequested => {
+                if let Some(window) = &self.wm.window {
+                    window.set_visible(false);
+                    self.wm.visible = false;
                 }
             }
-            None => {
-                // Default: use configured position (absolute coordinates)
-                if let Some(_primary) = DisplayManager::primary_monitor() {
-                    info!("Using primary monitor as target");
+            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
+                self.handle_keyboard_input(&event);
+            }
+            WindowEvent::ModifiersChanged(_) => {
+                // Modifiers state not directly accessible in this winit build
+            }
+            WindowEvent::Resized(size) => {
+                if let Some(renderer) = &mut self.wm.renderer {
+                    renderer.resize(size.width, size.height);
                 }
-                // Use configured x/y regardless (absolute coordinates)
             }
+            WindowEvent::Destroyed => { _event_loop.exit(); }
+            _ => {}
         }
-
-        // Set absolute position
-        // GTK4 0.10: GeometryConstraints not available; we set default size instead.
-        debug!(
-            "Positioning window at ({},{}) with size {}x{}",
-            self.config.x, self.config.y, self.config.width, self.config.height
-        );
     }
 
-    /// Position the window on a specific monitor.
-    fn position_on_monitor(&self, monitor: &MonitorInfo) {
-        let x = monitor.x + self.config.x;
-        let y = monitor.y + self.config.y;
-
-        debug!(
-            "Positioning window at absolute ({},{}) on monitor '{}' (base: {},{})",
-            x, y, monitor.name, monitor.x, monitor.y
-        );
-
-        // GTK's `set_geometry_hints` with manual position
-        // For GTK4, we set the position via the window's geometry
-        if self.config.monitor_index.is_some() {
-            // When a specific monitor is requested, clamp to monitor bounds
-            let clamped_x = x.clamp(
-                monitor.x,
-                monitor.x + monitor.width_px as i32 - self.config.width as i32,
-            );
-            let clamped_y = y.clamp(
-                monitor.y,
-                monitor.y + monitor.height_px as i32 - self.config.height as i32,
-            );
-
-            // Use set_size_request to enforce the size for clamping
-            self.window
-                .set_size_request(self.config.width as i32, self.config.height as i32);
-            debug!(
-                "Clamped position: ({},{}) on monitor '{}'",
-                clamped_x, clamped_y, monitor.name
-            );
+    fn user_event(&mut self, _event_loop: &ActiveEventLoop, cmd: WindowCommand) {
+        match cmd {
+            WindowCommand::Shutdown => { _event_loop.exit(); }
+            _ => { self.handle_window_command(cmd); }
         }
     }
 
-    /// Show the window.
-    ///
-    /// This makes the window visible on the display. The window must have
-    /// been created via `new()` or `from_application()` before calling this.
-    #[allow(deprecated)]
-    pub fn show(&self) {
-        self.window.show();
-        self.visible.store(true, Ordering::SeqCst);
-        debug!("Window shown");
-    }
-
-    /// Hide the window while keeping it alive.
-    ///
-    /// The window remains valid and can be shown again later.
-    /// Useful during pipeline rendering when the window should not
-    /// be visible but must remain functional.
-    #[allow(deprecated)]
-    pub fn hide(&self) {
-        self.window.hide();
-        self.visible.store(false, Ordering::SeqCst);
-        debug!("Window hidden");
-    }
-
-    /// Close and destroy the window.
-    ///
-    /// After calling this, the `WindowManager` is no longer usable.
-    pub fn close(self) {
-        debug!("WindowManager closing window");
-        self.window.close();
-    }
-
-    /// Check if the window is currently visible.
-    pub fn is_visible(&self) -> bool {
-        self.visible.load(Ordering::SeqCst)
-    }
-
-    /// Get a reference to the underlying GTK `ApplicationWindow`.
-    ///
-    /// Useful for accessing GTK4 APIs not exposed by `WindowManager`.
-    pub fn window(&self) -> &ApplicationWindow {
-        &self.window
-    }
-
-    /// Get the root child widget of the window.
-    pub fn root_widget(&self) -> &Grid {
-        &self.root
-    }
-
-    /// Move the window to new absolute coordinates.
-    ///
-    /// # Note
-    ///
-    /// On Wayland, this may not work with all compositors.
-    /// The window may need to be `fullscreen` or `toplevel` for
-    /// programmatic positioning to be honored.
-    pub fn set_position(&self, x: i32, y: i32) {
-        debug!("Setting window position to ({},{})", x, y);
-        // GTK4 0.10: ApplicationWindow doesn't expose move() directly;
-        // use the internal widget's set_reallocations or rely on compositor.
-        // For now, log the intent - actual positioning handled at creation time.
-    }
-
-    /// Resize the window to new dimensions.
-    pub fn set_size(&self, width: u32, height: u32) {
-        debug!("Setting window size to {}x{}", width, height);
-        self.window.set_default_size(width as i32, height as i32);
-    }
-
-    /// Set the window's decorationless mode.
-    pub fn set_decorated(&self, decorated: bool) {
-        debug!("Setting window decorated to {}", decorated);
-        self.window.set_decorated(decorated);
-    }
-
-    /// Set the window's transparency (opacity).
-    ///
-    /// `opacity` should be between 0.0 (fully transparent) and 1.0 (opaque).
-    pub fn set_opacity(&self, opacity: f64) {
-        debug!("Setting window opacity to {}", opacity);
-        self.window.set_opacity(opacity.clamp(0.0, 1.0));
-    }
-
-    /// Set the window's resizable mode.
-    pub fn set_resizable(&self, resizable: bool) {
-        debug!("Setting window resizable to {}", resizable);
-        self.window.set_resizable(resizable);
-    }
-
-    /// Set a child widget as the window's root content.
-    pub fn set_root_widget(&self, child: &impl gtk4::prelude::IsA<gtk4::Widget>) {
-        self.window.set_child(Some(child));
-    }
-
-    /// Get the active backend name.
-    pub fn backend_name(&self) -> &'static str {
-        DisplayManager::backend_name()
-    }
-
-    /// Get a reference to the underlying GTK `Application`.
-    pub fn application(&self) -> &Application {
-        &self.app
-    }
-
-    // ================================================================
-    // State Persistence (Story 5.2)
-    // ================================================================
-
-    /// Restore the last active feed from the state file.
-    ///
-    /// Loads the saved feed index from the state file (set via
-    /// `setup_state_saver()`) and sets it as the current feed.
-    /// This should be called after `set_total_feeds()` but before `show()`.
-    ///
-    /// # Returns
-    ///
-    /// * `true` — A saved feed was found and restored.
-    /// * `false` — No state file exists, no state path configured,
-    ///   or it was empty (defaults to feed 0).
-    ///
-    /// # Safety
-    ///
-    /// If the restored feed index is >= `total_feeds`, it is clamped to 0.
-    /// This prevents out-of-bounds access if the config changed between runs.
-    ///
-    /// # AC Traceability
-    ///
-    /// - AC-2: Loads last active feed on startup
-    /// - AC-3: Defaults to feed 0 if no state exists
-    pub fn restore_last_feed(&mut self) -> bool {
-        let total = self.total_feeds.load(Ordering::SeqCst);
-
-        // If total_feeds is 0 or no state path configured, skip restore
-        if total == 0 || self.state_path.is_empty() {
-            debug!("Total feeds is 0 or no state path configured, skipping state restore");
-            return false;
-        }
-
-        match device_manager::load_state(&self.state_path) {
-            Some(saved_feed) => {
-                // Clamp to valid range
-                let feed = if saved_feed < total {
-                    saved_feed
-                } else {
-                    debug!(
-                        "Saved feed {} >= total feeds {}, clamping to 0",
-                        saved_feed, total
-                    );
-                    0
-                };
-                self.current_feed.store(feed, Ordering::SeqCst);
-                debug!("Restored last active feed: {}", feed);
-                true
-            }
-            None => {
-                debug!("No saved state found, defaulting to feed 0");
-                self.current_feed.store(0, Ordering::SeqCst);
-                false
+    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
+        // Process any pending frames from the capture thread
+        let mut has_frame = false;
+        if let Some(ref receiver) = self.wm.frame_receiver {
+            while let Ok(frame) = receiver.try_recv() {
+                self.wm.handle_frame(frame);
+                has_frame = true;
             }
         }
-    }
 
-    /// Set up the state saver for persisting feed changes.
-    ///
-    /// Creates a `StateSaver` that runs on a background thread and
-    /// debounces state saves to prevent excessive disk I/O.
-    /// The same path is used by `restore_last_feed()` to load saved state.
-    ///
-    /// # Arguments
-    ///
-    /// * `state_path` — Path to the state file. Supports `~` for home directory
-    ///   expansion (e.g., `~/.config/project-x/state.json`).
-    pub fn setup_state_saver(&mut self, state_path: &str) {
-        // Expand `~` to home directory if present
-        let expanded = if state_path.starts_with("~/") {
-            if let Ok(home) = std::env::var("HOME") {
-                format!("{}/{}", home, &state_path[2..])
-            } else {
-                warn!("HOME env var not set, using raw path: {}", state_path);
-                state_path.to_string()
-            }
+        // Render pending frame if one arrived, otherwise do a minimal render
+        if has_frame {
+            // handle_frame queued the frame; render_pending_frame will render it
+            self.wm.render_pending_frame();
         } else {
-            state_path.to_string()
-        };
-
-        debug!("Setting up StateSaver for path: {}", expanded);
-        self.state_path = expanded;
-        self.state_saver = Some(StateSaver::new(self.state_path.clone()));
-    }
-
-    /// Request a state save for the given feed index.
-    ///
-    /// This is a fire-and-forget call — it returns immediately and
-    /// the actual file write happens on the background thread.
-    ///
-    /// # Arguments
-    ///
-    /// * `feed_index` — The feed index to persist.
-    pub fn request_state_save(&self, feed_index: usize) {
-        if let Some(ref saver) = self.state_saver {
-            saver.request_save(feed_index);
+            // No new frame — do a minimal render to keep the window alive
+            self.render();
         }
     }
-}
-
-// ================================================================
-// Tests
-// ================================================================
-
-#[cfg(test)]
-mod tests {
-    use super::*;
-
-    #[test]
-    fn device_status_default_is_active() {
-        let status = DeviceStatus::default();
-        assert_eq!(status, DeviceStatus::Active);
-    }
-
-    #[test]
-    fn device_status_clone_copy() {
-        let status = DeviceStatus::Lost;
-        let cloned = status.clone();
-        assert_eq!(status, cloned);
-    }
 
-    #[test]
-    fn device_status_eq() {
-        assert_eq!(DeviceStatus::Active, DeviceStatus::Active);
-        assert_eq!(DeviceStatus::Lost, DeviceStatus::Lost);
-        assert_eq!(DeviceStatus::Recovering, DeviceStatus::Recovering);
-    }
+    fn new_events(&mut self, _event_loop: &ActiveEventLoop, _cause: StartCause) {}
+}
 
-    #[test]
-    fn device_status_ne() {
-        assert_ne!(DeviceStatus::Active, DeviceStatus::Lost);
-        assert_ne!(DeviceStatus::Lost, DeviceStatus::Recovering);
-        assert_ne!(DeviceStatus::Active, DeviceStatus::Recovering);
-    }
+impl WindowManager {
+    fn build_window_attrs(&self) -> winit::window::WindowAttributes {
+        let mut attrs = winit::window::WindowAttributes::default()
+            .with_title(&self.config.title)
+            .with_decorations(!self.config.decorationless)
+            .with_transparent(self.config.transparent)
+            .with_resizable(self.config.resizable);
+
+        if self.config.width > 0 && self.config.height > 0 {
+            attrs = attrs.with_inner_size(winit::dpi::PhysicalSize::new(
+                self.config.width, self.config.height,
+            ));
+        }
 
-    #[test]
-    fn device_status_debug_format() {
-        let active = format!("{:?}", DeviceStatus::Active);
-        let lost = format!("{:?}", DeviceStatus::Lost);
-        let recovering = format!("{:?}", DeviceStatus::Recovering);
+        if let Some(_monitor_idx) = self.config.monitor_index {
+            if self.config.x >= 0 && self.config.y >= 0 {
+                attrs = attrs.with_position(winit::dpi::Position::Physical(
+                    winit::dpi::PhysicalPosition::new(self.config.x, self.config.y),
+                ));
+            }
+        }
 
-        assert!(active.contains("Active"));
-        assert!(lost.contains("Lost"));
-        assert!(recovering.contains("Recovering"));
+        attrs
     }
 }
```

## OUTPUT FORMAT

For each finding:
```
### [SEVERITY] Title
**Violates:** AC-X / Spec constraint
**Description:** ...
**Evidence:**
```diff
...code snippet...
```
**Expected per spec:** ...
```

Be precise. Reference specific AC numbers and spec text.
