# Epics & Stories - Project X

## Epic 1: Foundation & Workspace Setup
*Goal: Establish the modular Rust workspace and core development environment.*

### Story 1.1: Workspace Initialization
**Description:** Set up the Rust workspace structure as defined in the Architecture Decision Document. This includes the `core_pipeline`, `cli_interface`, `device_manager`, and `project-x-types` crates.
**Acceptance Criteria:**
- `cargo workspace` command works from the root.
- All crates are correctly linked via `[dependencies]` in the workspace root.
- Build profiles are configured for low-latency (LTO, codegen-units = 1).

### Story 1.2: Basic CI/CD & Build Pipeline
**Description:** Implement the Podman-based containerized build environment to ensure reproducible builds.
**Acceptance Criteria:**
- A `Dockerfile` or Containerfile exists.
- Running the container produces a successful build of all workspace crates.

---

## Epic 2: The High-Speed Pipeline
*Goal: Implement the core video processing engine capable of sub-15ms latency.*

### Story 2.1: V4L2/FFmpeg Integration
**Description:** Implement the low-level video capture logic using `ffmpeg-next` or direct V4L2 FFI to pull frames from a device path.
**Acceptance Criteria:**
- Frames can be successfully captured from a simulated or real `/dev/videoX` device.
- No significant frame drops during initial capture.

### Story 2.2: Zero-Copy Buffer Management
**Description:** Implement the pre-allocated buffer pool and move-semantics to prevent allocation jitter in the hot path.
**Acceptance Criteria:**
- The `core_pipeline` crate uses a fixed-size buffer pool.
- No heap allocations occur during the main video loop.

### Story 2.3: Latency Benchmarking & Telemetry (FR14)
**Description:** Implement the mechanism to measure input-to-photon latency and output it via the telemetry requirement.
**Acceptance Criteria:**
- System can report current latency (ms) via stdout or a telemetry file.
- Benchmarking tool can validate the $\le$ 15ms target.

---

## Epic 3: Hardware Management & Lifecycle
*Goal: Ensure stable operation across device changes.*

### Story 3.1: Persistent Device Mapping
**Description:** Implement logic to map human-readable names to hardware device paths using `/dev/v4l/by-id/`.
**Acceptance Criteria:**
- System can resolve a name (e.g., "Main Capture Card") to a path that survives reboots.

### Story 3.2: Hot-Plugging Resilience
**Description:** Implement the `device_manager` logic to detect when a device is connected or disconnected.
**Acceptance Criteria:**
- The system detects a disconnect event without crashing.
- The system can recover/re-bind when the device is reconnected.

---

## Epic 4: The "Zero-Logic" Interface
*Goal: Implement the minimal, high-speed user interface.*

### Story 4.1: Windowing & Decorationless Mode
**Description:** Implement the GTK4/Wayland window management to ensure a decorationless window snaps to X/Y coordinates on startup.
**Acceptance Criteria:**
- Window launches without title bars or borders.
- Window correctly positions itself at configured coordinates.

### Story 4.2: Direct-Access Navigation (FR1/FR2)
**Description:** Implement numeric key `[0-9]` switching and sequential cycling via the `cli_interface` and `core_pipeline`.
**Acceptance Criteria:**
- Pressing `[n]` switches the feed within the latency budget.
- Cycling works via keyboard/mouse.

### Story 4.3: Transient Visual Feedback (UX Spec)
**Description:** Implement the `eggui` transient overlay that flashes the Feed ID for ~200ms upon a successful switch.
**Acceptance Criteria:**
- The flash is visible but does not cause frame stutter.

### Story 4.4: Critical Error Overlay (UX Spec)
**Description:** Implement the high-visibility error state if the active device is lost.
**Acceptance Criteria:**
- A red border or "SIGNAL LOST" text appears immediately upon active device failure.
- The overlay disappears once the device is restored.

---

## Epic 5: Configuration & Portability
*Goal: Enable easy, non-hardcoded setup.*

### Story 5.1: Externalized YAML Configuration
**Description:** Implement a parser to read all operational parameters (device paths, coordinates, shortcuts) from `~/.config/project-x/config.yaml`.
**Acceptance Criteria:**
- Changing a device path in the YAML file updates the system without recompilation.
- Startup fails gracefully if the config is malformed (using `serde` validation).

### Story 5.2: State Persistence
**Description:** Ensure the current active feed ID is saved to the configuration or a state file so it persists across restarts.
**Acceptance Criteria:**
- Closing and reopening the app restores the last active feed.

---

## Epic 8: Performance Optimization
*Goal: Reduce CPU load from ~25-28% by eliminating per-frame allocation churn, caching heavy allocations, and removing hot-path I/O.*

### Story 8.0: Performance Audit Baseline
**Description:** Instrument the hot path with precise timing, establish baseline CPU metrics, and remove existing eprintln debug statements. Prerequisite for all other performance stories.

### Story 8.1: Cache FFmpeg swscale Context
**Description:** Replace per-frame `Context::get()` calls with a cached context in a `VideoConverter` struct. Recreate only when dimensions or pixel format changes. Highest impact optimization (~150-300 µs/frame saved).

### Story 8.2: Direct RGBA Output via swscale
**Description:** Refactor `convert_yuv420_to_rgba8()` to use swscale's native `AV_PIX_FMT_RGBA` output, eliminating the double pass (YUV→RGB24→RGBA). Single swscale call produces RGBA directly.

### Story 8.3: Reuse FFmpeg Video Frames
**Description:** Pre-allocate source and destination FFmpeg frames in `VideoConverter`, reuse across calls. Eliminates 4 allocations + 4 deallocations per frame conversion.

### Story 8.4: Remove Hot-Path I/O
**Description:** Remove all `eprintln!` statements from the render loop, capture thread, and frame converter. Replace with `log::debug!()` gated by feature flags. Eliminates synchronous stdio flush overhead.

### Story 8.5: Pre-alloc RGB→RGBA Buffer
**Description:** Introduce a reusable buffer for RGB→RGBA conversion, eliminating per-frame `Vec` allocation in the hot path.

### Story 8.6: Cache wgpu Bind Groups
**Description:** Create wgpu bind groups once during texture upload, reuse across render passes. Recreate only when underlying resources change.

### Story 8.7: Pool YUYV Split Buffers
**Description:** Pre-allocate Y and UV plane buffers in a `YuvPlanePool`, eliminating ~3.1MB/frame of heap allocation at 1080p.

### Story 8.8: Audit Orphaned frame_notify_receiver
**Description:** Trace the lifecycle of `frame_notify_rx` stored in `WindowManager`. It is passed as a parameter but never read from any event handler. Either wire it properly or remove it.

---

## Epic 10: Quality & UX Improvements
*Goal: Fix captured video quality issues, restore UI overlay interactivity, and add audio passthrough from capture cards.*

### Story 10.0: MJPEG Source Quality Investigation
**Description:** Diagnose and fix the poor visual quality of MJPG-captured video from MacroSilicon capture cards. Investigate whether the issue is in the FFmpeg MJPEG decoder, stride/padding calculations, pixel format mismatch, or the NV12 fallback path. Implement the appropriate fix.
**Acceptance Criteria:**
- MJPG source renders with comparable or better quality than NV12 fallback
- Root cause identified and documented in code comments
- Debug logging added for stride/size diagnostics on future MJPG issues
- No regression in NV12 or YUYV capture paths

### Story 10.1: UI Overlay Mouse Interaction & Edge Detection
**Description:** Fix the broken UI overlay interaction — cursor auto-hidden by winit, edge detection not wired to any UI behavior, and mouse events not forwarded to egui. Ensure the cursor is visible when entering the window and that edge proximity triggers appropriate UI feedback.
**Acceptance Criteria:**
- Mouse cursor is visible when entering the window (not auto-hidden by winit)
- Cursor visibility can be toggled: visible at edges, hidden in center (configurable)
- `WindowEvent::MouseMoved` and `WindowEvent::MouseInput` events are forwarded to egui context
- Edge detection actively influences UI behavior (cursor visibility or edge indicator)
- Works correctly on both X11 and Wayland

### Story 10.2: Audio Capture & Low-Latency Playback
**Description:** Add audio capture from capture cards (Elgato HD60 X, MacroSilicon USB3) and playback to the default system output device. No A/V sync required — audio runs independently. Target ≤ 20ms end-to-end latency. Config-driven enable/disable per device.
**Acceptance Criteria:**
- Audio captured from capture cards that expose audio
- Audio plays back through the default system output device
- End-to-end latency ≤ 20ms
- Audio can be enabled/disabled per-device via config
- No audio when `audio_enabled: false` or no audio device detected
- Graceful handling of capture card disconnect
- Works on Linux (ALSA and/or PipeWire backends)
- No regression to video-only capture paths
