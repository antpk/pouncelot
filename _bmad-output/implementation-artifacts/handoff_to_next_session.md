# Project X — Handoff to Next Session

**Date:** 2026-05-05
**Session Focus:** Story 6.2 — GTK4 → winit migration (Sprint Change Proposal approved)
**Status:** Story 6.2 in-progress — 15 compilation errors (winit 0.30 API fixes needed)

---

## Sprint Status Overview

### ✅ Completed Stories
| Story | Name | Status |
|-------|------|--------|
| 2.1 | V4L2/FFmpeg Integration | Complete |
| 2.3 | Latency Benchmarking & Telemetry | Complete |
| 3.1 | Persistent Device Mapping | Complete |
| 3.2 | Hot-Plugging Resilience | Complete |
| 4.1 | Windowing/Decorationless Mode | Complete |
| 4.2 | Direct-Access Navigation | Complete |
| 4.3 | Transient Visual Feedback | Complete |
| 4.4 | Critical Error Overlay | Complete |
| 5.1 | Externalized YAML Configuration | Complete |
| 5.2 | State Persistence | Complete |
| 6.0 | Spike: wgpu Frame Rendering | Complete |
| 6.1 | Application Entry Point | Complete (needs winit migration) |

### 🟡 In-Progress Stories
| Story | Name | Status |
|-------|------|--------|
| **6.2** | **GPU-Accelerated Frame Pipeline** | **In-progress — GTK4→winit migration done, 15 compile errors** |
| **6.3** | **Visual Feedback Integration** | **Ready — needs winit migration** |
| **6.4** | **Input Handling & Graceful Shutdown** | **Ready — needs winit migration** |

---

## Story 6.2 — GPU-Accelerated Frame Pipeline

### What's Complete

#### Dependencies — Migrated ✅
- **Removed:** `gtk4`, `gdk4`, `cairo-rs`, `glib`, `gio`
- **Added:** `winit = "0.30"`, `futures = "0.3"`
- **Kept:** `wgpu = "0.20"`, `bytemuck`, `raw-window-handle`, `crossbeam`, `log`, `serde`

#### Core Pipeline Module ✅
- `core_pipeline/src/frame_converter.rs` — YUV420P→RGB24 via swscale FFI (from previous session)
- Unit tests for conversion (rejects too-small input, zero dimensions)

#### Renderer Module ✅
- `windowing/src/renderer.rs` — wgpu renderer with:
  - `Renderer::new(window, width, height)` — creates surface from winit window
  - `Renderer::create_texture(width, height, rgb_bytes)` — RGB24→RGBA8 texture
  - `Renderer::render_texture(texture)` — full-screen quad render pass
  - `Renderer::present()` — present surface texture
  - `Renderer::resize(width, height)` — reconfigure surface

#### Window Manager Module ✅ (needs API fixes)
- `windowing/src/window.rs` — winit-based WindowManager:
  - `WindowManager::new(config)` — creates winit window
  - `WindowManager::handle_frame(frame)` — renders incoming video frame
  - `WindowManager::switch_feed(index)` — feed switching with latency tracking
  - `WindowManager::set_device_status(status)` — device status updates
  - `WindowManager::run()` — winit event loop
  - `WindowAppHandler` — ApplicationHandler impl for winit

#### Input Module ✅ (needs API fixes)
- `windowing/src/input.rs` — winit-based InputManager:
  - `InputManager::process_key(keycode, modifiers, text)` → `InputEvent`
  - Feed switching (Ctrl+0-9), cycling (Tab/Shift+Tab)
  - Edge detection (mouse proximity)
  - Debouncing (50ms)

#### Main Entry Point ✅
- `cli_interface/src/main.rs` — winit-based entry point:
  - Config loading, device registry, device monitor
  - `WindowManager::run()` event loop
  - Device monitor callback wiring via `wire_device_monitor()`

#### Supporting Modules ✅
- `windowing/src/monitor.rs` — winit monitor enumeration
- `windowing/src/trigger_latency.rs` — input-to-photon latency tracking
- `windowing/src/state_saver.rs` — unchanged (no GTK4 deps)
- `windowing/src/overlay.rs` — simple overlay for visual feedback (deferred to 6.3)

#### Planning Artifacts ✅
- `architecture.md` — updated: "winit + wgpu" replaces "GTK4"
- `epic-6-end-to-end-application.md` — updated summary
- `sprint-change-proposal-2026-05-05.md` — created and approved
- `Dockerfile` — updated with winit system deps (wayland, xcb, EGL/GLES2)

### What's Pending

#### 🔴 BLOCKER: 15 Compilation Errors (winit 0.30 API)
The windowing crate has been rewritten but has compilation errors due to winit 0.30 API changes:

| Error | Fix Needed |
|-------|-----------|
| `KeyboardInput` → `KeyEvent` | Update event type in window.rs |
| `ModifiersChanged` → `WindowEvent::ModifiersChanged` | Update imports |
| `winit::keyboard::Modifiers` | Check correct module path |
| `winit::monitor::available_monitors()` → `winit::monitors::available_monitors()` | Update module path |
| `PhysicalSize.width()` → `PhysicalSize.width` (field) | Change method to field access |
| `PhysicalPosition.x()` → `PhysicalPosition.x` (field) | Change method to field access |
| `WindowAttributes::with_monitor()` | May not exist — check alternative |
| `EventLoopBuilder::expect()` → `.build().unwrap()` | Update chain |
| `create_from_device_queue` missing adapter arg | Pass adapter from init |
| `egui_wgpu::WgpuRenderer` → `egui_wgpu::Renderer` | Check correct type name |
| `egui::FontWeight` → removed | Use `FontId` with size only |

**Recommended approach:** Check winit 0.30 docs for exact API signatures. If too many breaking changes, consider using winit 0.28 (more stable API).

#### Tasks 3-7 Not Yet Implemented
- **Task 3:** Capture thread + crossbeam channel
- **Task 4:** Main thread rendering loop
- **Task 5:** WindowManager draw_frame integration
- **Task 6:** Error handling and edge cases
- **Task 7:** Tests

### Dockerfile Changes
```diff
 RUN apt-get update && apt-get install -y \
     pkg-config \
     libssl-dev \
     libavcodec-dev \
     libavformat-dev \
     libavutil-dev \
     libswscale-dev \
     libswresample-dev \
     libavfilter-dev \
     libavdevice-dev \
     libgtk-4-dev \
+    libwayland-dev \
+    libwayland-client0 \
+    libx11-xcb1 \
+    libxcb1 \
+    libxcb-xfixes0 \
+    libegl1-mesa-dev \
+    libgles2-mesa-dev \
     xvfb \
     clang \
     libclang-dev \
     && rm -rf /var/lib/apt/lists/*
```

### Quick Commands for Next Session
```bash
# Check windowing crate compiles:
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo check -p windowing

# Fix winit 0.30 API issues, then:
# Run ALL tests:
make test

# Full workspace build:
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo build

# If build fails, check specific errors:
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo check 2>&1 | grep "^error"
```

---

## Key Decisions for Next Session

1. **GTK4 → winit migration is APPROVED.** Do NOT revert to GTK4.
2. **Fix winit 0.30 API issues first** — this is the blocking task.
3. **egui overlay is deferred to story 6.3** — focus on getting video rendering working first.
4. **Story 6.1 (main.rs) is rewritten** — it uses winit now, but the WindowManager needs to be wired up properly.
5. **Story 6.3 and 6.4 are ready** — they just need the winit migration once 6.2 compiles.

---

*Handoff generated: 2026-05-05*
*Previous sessions: GTK4 + wgpu surface creation blocked, Sprint Change Proposal approved (GTK4→winit), windowing crate rewritten.*
*Next agent focus: Fix winit 0.30 API compatibility issues, then implement capture thread + channel + rendering loop.*
