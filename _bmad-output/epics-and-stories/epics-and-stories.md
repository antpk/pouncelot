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

---

## Epic 11: Reliability & Usability — Critical Fixes (Review-Driven)
*Goal: Fix critical bugs uncovered by the May 2026 code review that block first-run usability, visual feedback, and production readiness. All stories trace back to the roundtable review by Mary (Business Analyst), Winston (System Architect), Amelia (Senior Engineer), Sally (UX Designer), and John (Product Manager).*

### Story 11.0: Fix OSD Rendering — egui Shapes Never Submitted to GPU
**Priority:** P0 — Blocks ALL visual feedback
**Description:** The entire OSD system (feed flash, error overlay, telemetry strip, info bar, pulse indicator) computes egui output and tessellates shapes but never converts them to GPU commands. The `egui_wgpu::Renderer::render()` call is missing from the render pass in `window.rs`, so primitives are computed but never drawn to screen. The user sees only wgpu-drawn solid rectangles (background bar, status dot) — no text.

**Root Cause:** In `windowing/src/window.rs` ~line 556-590 (`render()`), the code builds a wgpu CommandEncoder with:
1. Video frame render pass (YUV or RGBA)
2. `overlay.draw_rect()` calls for overlay background and status dot
3. Then immediately pushes `encoders.push(encoder.finish())`

The tessellated `primitives` from `ctx.tessellate(...)` are never passed to `egui_wgpu::renderer::Renderer::render()`. They sit in memory, unsubmitted.

**Implementation Guidance:**
1. After the video frame render pass, before finishing the encoder:
   ```rust
   let render_args = egui_wgpu::renderer::RenderArguments {
     prims: primitives,
     paint_jobs: ctx.tessellation_result.shapes.into_iter().collect(),
     screen_size_px: [width as u32, height as u32],
     scale_factor,
   };
   let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { ... });
   let mut renderer = egui_wgpu::Renderer::new(&device, ...);
   // (renderer is likely already created; reuse it)
   renderer.render(&device, &mut queue, render_args);
   let submission = encoder.finish();
   queue.submit(std::iter::once(submission));
   ```
2. Ensure the egui Renderer is stored as a field on WindowManager (it may already exist but isn't being called).
3. Verify the render pass order: video frame first → overlay background rects → egui shapes. Egui must be last so it renders on top.

**Acceptance Criteria:**
- OSD info bar displays device name, resolution, pixel format (monospace text visible)
- Feed flash (center-screen "Feed N" text) appears for ~200ms on key press
- Error overlay shows centered text ("DEVICE DISCONNECTED", etc.) with red border
- Telemetry strip renders latency labels on the right-side egui panel
- Status dot remains visible (it was working before — solid rect, not egui)
- No increase in frame time (>50 µs added)

**Files to Touch:**
- `windowing/src/window.rs` — render() method
- `windowing/src/overlay.rs` — verify draw_rect still works after egui addition

**Dependencies:** None — this is a wiring fix, not an architectural change.

---

### Story 11.1: Add Graceful Exit Mechanism (Escape Key + Double-Tap Q)
**Priority:** P0 — Users trapped in decorationless window
**Description:** The application has no visible exit mechanism once the window is open. There is no Escape key handler and no quit button. Users can only `Ctrl+C` from the terminal that launched the process, which is impractical if they're viewing full-screen on an ultrawide monitor with no terminal visible.

**Implementation Guidance:**
1. Add `WindowEvent::KeyboardInput` handling for `PhysicalKey::Code(Escape)` → trigger shutdown
2. Add double-tap Q handler (track last key press time, window 500ms window for second tap) — per PRD FR3
3. Both should call the existing `WindowManager::shutdown()` or equivalent cleanup path
4. Ensure graceful teardown: close wgpu surface, stop capture thread (set shutdown flag), drain channels

**Acceptance Criteria:**
- Pressing Escape initiates clean shutdown within 200ms
- Double-tapping Q within 500ms also triggers shutdown
- After quit, the process exits with code 0 (no panic)
- State persistence runs to completion before exit
- Audio stream is properly stopped (no hang on CPAL stream close)

**Files to Touch:**
- `windowing/src/window.rs` — winit event handler (`handle_event`) → add keyboard event match arm for Escape and Q
- May need: add a `last_key_press_time` field to WindowManager for double-tap detection

---

### Story 11.2: Config Scaffolding on First Run
**Priority:** P0 — Silent exit on missing config destroys first-run UX
**Description:** When `~/.config/project-x/config.yaml` doesn't exist, the application silently exits with exit code 1 and an `eprintln!` to stderr. There's no config directory creation, no sample config generation, no user-friendly error message. A first-time user sees nothing happen and has no idea what to do.

**Implementation Guidance:**
1. In the main entry point (`cli_interface/src/main.rs`), before loading config:
   ```rust
   let config_path = get_config_path(); // ~/.config/project-x/config.yaml
   if !config_path.exists() {
       create_config_dir(&config_path);
       let bundled_sample = include_str!("../../sample_config.yaml");
       std::fs::write(&config_path, bundled_sample)?;
       eprintln!("Created config at {:?}. Edit it with your devices, then run again.", config_path);
       return Ok(());
   }
   ```
2. The bundled sample_config.yaml already exists and is well-commented — just copy it on first run.
3. Optionally add `--list-devices` CLI flag that enumerates V4L2 devices (can be wired in a follow-up or done as part of this story).

**Acceptance Criteria:**
- First run with no config: creates `~/.config/project-x/config.yaml` from bundled sample
- Prints a clear message telling the user to edit the config and re-run
- User can edit the generated config, re-run, and the app works correctly
- Existing users with a working config are NOT affected (their config is read normally)
- If `~/.config/project-x/` directory doesn't exist, create it with mode 0700

**Files to Touch:**
- `cli_interface/src/main.rs` — main() function before config loading
- `device_manager/src/config.rs` — verify get_config_path() returns the right path

---

### Story 11.3: Add --list-devices CLI Flag
**Priority:** P0 — Users cannot discover V4L2 devices without external tools
**Description:** There is no built-in way for users to discover what V4L2 devices are available on their system. The README doesn't even mention that the app supports this discovery. Users must run `v4l2-ctl --list-devices` externally, copy paths into config, then run again.

**Implementation Guidance:**
1. Add a CLI flag `--list-devices` (or `-l`) parsed before any GUI initialization
2. When present: initialize only the device discovery system, enumerate all V4L2 devices at `/dev/video*`, print a formatted table to stdout, then exit:
   ```
   ┌─────────────────────────────────┬──────────────┬───────────┐
   │ Device Name                     │ Path         │ Formats   │
   ├─────────────────────────────────┼──────────────┼───────────┤
   │ Elgato HD60 X                   │ /dev/video2  │ MJPG, YUYV│
   │ MacroSilicon USB3 Camera        │ /dev/video3  │ NV12, YUYV│
   └─────────────────────────────────┴──────────────┴───────────┘
   ```
3. Use the existing device enumeration logic in `device_manager/src/discovery.rs` or `v4l2_capture.rs` — no need to write new device discovery code.

**Acceptance Criteria:**
- `project-x --list-devices` prints a table of all V4L2 devices with name, path, and supported video formats
- If no devices found: prints a helpful message suggesting `v4l2-ctl --list-devices`
- Does not initialize the GUI — exits cleanly after printing
- Works in containerized build
- Device names sourced from V4L2 querycaps (driver field + bus info)

**Files to Touch:**
- `cli_interface/src/main.rs` — add clap/crossbeam CLI flag parsing for `--list-devices`
- `device_manager/src/discovery.rs` or `v4l2_capture.rs` — reuse existing device enumeration

---

### Story 11.4: Complete Telemetry Implementation (PRD FR14)
**Priority:** P1 — `report_to_stdout()` is dead code, PRD requirement unmet
**Description:** The telemetry module (`core_pipeline/src/telemetry.rs`) is fully implemented but never wired through. Two gaps prevent it from functioning:
1. `CaptureEnd` timestamp is recorded in `next_frame()` but `PipelineEnd` stage is never recorded — so latency reports always show 0 samples and 0.0 ms values
2. `report_to_stdout()` is defined but never called from any code path — no periodic emission, no shutdown emission

The telemetry feature exists behind a Cargo feature flag (`--features telemetry`). When enabled it collects data but that data is never surfaced to the user.

**Implementation Guidance:**
1. Add `PipelineEnd` recording in `next_frame()` — after the frame is presented/rendered:
   ```rust
   // After frame is consumed by renderer or at end of next_frame()
   if cfg!(feature = "telemetry") {
       self.latency_logger.record(LatencyStage::PipelineEnd, Instant::now());
   }
   ```
2. Wire periodic reporting — add a timer-based call in the event loop:
   ```rust
   // In winit event loop or via std::thread::spawn for telemetry flush:
   self.latency_logger.report_to_stdout(); // called every 10 seconds
   ```
3. Wire shutdown reporting — call `report_to_stdout()` in the graceful shutdown path
4. Consider: should telemetry write to a file as well? The PRD says "via stdout OR a dedicated telemetry file". Starting with stdout is sufficient for alpha.
5. The frame ID-based alignment issue (telemetry.rs line ~95-106 pairing by index instead of frame number) — mark as refinement needed when story is picked up. For alpha, index pairing is acceptable since frame drops should be rare.

**Acceptance Criteria:**
- `PipelineEnd` stage is recorded for every captured frame
- Telemetry output appears on stdout every 10 seconds (or configurable interval)
- Shutdown flushes a final telemetry report with totals and percentiles
- Output format is human-readable: mean, p50, p95, p99, max latency
- No performance regression from telemetry collection overhead (<5 µs/frame when feature enabled)
- Works without the telemetry feature flag (zero overhead when disabled via `cfg!`)

**Files to Touch:**
- `core_pipeline/src/lib.rs` — add PipelineEnd recording in `next_frame()`
- `windowing/src/window.rs` — add periodic telemetry flush in event loop OR add a dedicated telemetry thread
- `cli_interface/src/main.rs` — call telemetry flush on shutdown

**Refinement Needed:** When picked up, evaluate whether telemetry should also write to a persistent file (for crash post-mortem). Decide on interval configuration (hardcoded 10s vs config-driven).

---

### Story 11.5: Add CI Testing Pipeline (cargo test + clippy + fmt)
**Priority:** P1 — CI has ZERO test execution, broken code can merge on every PR
**Description:** The GitHub Actions workflow (`build.yml`) only builds and packages the AppImage. There is no `cargo test`, `cargo clippy`, or `cargo fmt --check` step. A PR can merge containing:
- Compilation failures in dependent crates
- Formatting violations
- Lint warnings that become errors
- Test regressions with zero detection

The `Makefile` already defines `test:` and `dev-test:` targets using podman + Xvfb. These work locally but are never used in CI.

**Implementation Guidance:**
1. Add a new job to `.github/workflows/build.yml`:
   ```yaml
   test:
     runs-on: ubuntu-latest
     steps:
       - uses: actions/checkout@v4
       - name: Run cargo test
         run: make test
       - name: Run cargo clippy
         run: |  
           docker run --rm -v $(pwd):/workspace -w /workspace rust:1.95-slim-trixie \
             cargo clippy --all -- -D warnings
       - name: Check formatting
         run: cargo fmt --check
   ```
2. Alternatively, reuse the existing `make test` target which uses podman. If the CI runner doesn't have podman, use docker with the project's own Dockerfile as a base.
3. Add `cargo audit` for supply chain security scanning (optional P2 — can be added in a follow-up iteration)

**Acceptance Criteria:**
- New CI job runs `cargo test --all` on every PR and push to main
- New CI job runs `cargo clippy --all` with warnings as errors
- New CI job runs `cargo fmt --check`
- Failing tests/lints/fmt block PR merge (status check)
- CI uses the project's own Dockerfile/container image (not building from scratch) — or at minimum matches the local dev environment

**Files to Touch:**
- `.github/workflows/build.yml` — add new job(s)
- `Makefile` — verify test targets work for CI environment (may need Xvfb or xvfb-run dependency in CI)

---

### Story 11.6: Fix Benchmark Infrastructure — Measure Real Throughput
**Priority:** P1 — Benchmark currently measures `thread::sleep()`, not pipeline performance
**Description:** The benchmark module (`core_pipeline/src/benchmark.rs`) simulates latency by sleeping instead of processing actual video frames:
```rust
std::thread::sleep(capture_delay);   // Simulated, not measured
std::thread::sleep(pipeline_delay);  // Simulated, not measured
```
The MJPEG benchmark is a stub that prints text and returns nothing. No real video data flows through the pipeline during benchmarking.

**Implementation Guidance:**
1. Rewrite `run_benchmark()` to actually capture frames through the full pipeline:
   - Open a V4L2 device (or use mock capture in CI)
   - For N iterations, measure real capture → convert → render times
   - Use `std::time::Instant::now()` around each stage for precise measurement
2. Keep a "mock mode" benchmark that uses the existing mock capture provider for CI testing where no hardware is available
3. The MJPEG benchmark should be re-implemented to actually decode N MJPEG frames from a test file and measure throughput (frames/sec)
4. Add output formatting: CSV or JSON output option for regression tracking
5. Benchmark results should be written to `_bmad-output/implementation-artifacts/baseline-performance.md` (or similar artifact path) per the existing convention

**Acceptance Criteria:**
- `run_benchmark()` processes actual video frames through capture → convert → render pipeline
- Benchmarks measure real capture latency, conversion time, and render time separately
- MJPEG benchmark decodes actual MJPEG data and reports decode throughput
- Benchmark supports a "mock mode" flag for CI environments without hardware
- Output is machine-parseable (JSON) and human-readable (formatted table)
- Results are persisted to disk after benchmark completion

**Files to Touch:**
- `core_pipeline/src/benchmark.rs` — rewrite run_benchmark() and benchmark_mjpeg_decode()
- `core_pipeline/Cargo.toml` — may need test dependency for mock data generation

---

### Story 11.7: Fix V4L2 G_CTRL IOCTL Number (Wrong Bitmask)
**Priority:** P1 — `VIDIOC_G_CTRL` bitmask produces `-ENOTTY` on the kernel
**Description:** The V4L2 ioctl constants in `v4l2_capture.rs` have incorrect bitmasks:
```rust
pub const VIDIOC_G_CTRL: u64  = 0x800c560f;    // _IOWR ('V', 15, 64) — WRONG
```
The `_IOWR('V', 15, 64)` macro on x86_64 produces `0x400c560f` (bit-31 = 0), but the code uses `0x800c560f` (bit-31 = 1). The kernel interprets the high bit as a write-only ioctl, causing it to reject the call with `-ENOTTY`.

**Implementation Guidance:**
1. Fix the bitmask: `VIDIOC_G_CTRL` should be `0x400c560f`
2. Verify all other ioctl constants in the file:
   - `VIDIOC_QUERYCTRL` (line ~196)
   - `VIDIOC_S_CTRL` (line ~198) — note: this one is `_IOW` so it should have bit-31 = 0, verify value
3. Cross-reference against `/usr/include/linux/videodev2.h` or the kernel source for correctness
4. Add a unit test that validates the ioctl numbers match expected values:
   ```rust
   #[test]
   fn test_ioctl_numbers_match_kernel() {
       // Validate against known-good values from linux/videodev2.h
       assert_eq!(VIDIOC_G_CTRL, 0x400c560fu64);
   }
   ```

**Acceptance Criteria:**
- `VIDIOC_G_CTRL` value corrected to `0x400c560f`
- All V4L2 ioctl constants verified against kernel header definitions
- Unit test added validating ioctl values match expected kernel constants
- V4L2 device controls (brightness, contrast, etc.) can be queried and set without `-ENOTTY` errors

**Files to Touch:**
- `core_pipeline/src/v4l2_capture.rs` — fix `VIDIOC_G_CTRL` constant (~line 197) and verify others
- Add unit test in the same file or a new `tests/v4l2_ioctls.rs`

---

### Story 11.8: Fix FrameConverter .take()/.replace() Panic Leak
**Priority:** P1 — Frames unrecoverably lost on any panic between take() and replace()
**Description:** The FrameConverter uses a `.take()` → process → `.replace()` pattern in three locations:
1. `convert_to_rgba8()` (line ~213-214)
2. `convert_yuyv422_to_rgb24()` (line ~384)
3. `convert_yuv420_to_rgba8()` (line ~557)

If any operation between `.take()` and `.replace()` panics (bounds check, FFmpeg error, index out of range), both source and destination frames are lost — never freed and never returned to the converter cache. At 60fps, this means ~120 frame objects leaking per second.

**Implementation Guidance:**
1. Wrap each convert function in `std::panic::catch_unwind`:
   ```rust
   let result = std::panic::catch_unwind(|| {
       self.convert_to_rgba8(input_data)
   });
   match result {
       Ok(frame) => frame,
       Err(_) => {
           error!("Frame conversion panicked — frames recovered on next frame");
           // The take()/replace() pattern means frames will be re-initialized
           // on the next successful convert call (they fall through to allocation)
           return None; // or return error indicator
       }
   }
   ```
2. Alternatively, refactor to use RAII guard struct:
   ```rust
   struct FrameGuard<'a> {
       converter: &'a mut VideoConverter,
       was_taken: bool,
   }
   impl Drop for FrameGuard {
       fn drop(&mut self) {
           if self.was_taken {
               // Re-allocate default frames so converter state is consistent
           }
       }
   }
   ```
3. The simpler approach (catch_unwind) is sufficient for alpha — the frames will be re-initialized on the next successful convert call since `.take()` leaves `None`, and the function allocates new ones.

**Acceptance Criteria:**
- Panic during frame conversion does not leak FFmpeg frame allocations
- After a panic, the converter self-heals on the next successful convert call
- All three convert functions use the same safety pattern (consistent approach)
- No regression in performance — catch_unwind overhead should be negligible for non-panicked paths (<1 µs)

**Files to Touch:**
- `core_pipeline/src/frame_converter.rs` — wrap convert_to_rgba8, convert_yuyv422_to_rgb24, convert_yuv420_to_rgba8

---

### Story 11.9: Update Documentation — Config Schema, Keyboard Controls, Known Issues
**Priority:** P1 — README is misleading on config fields, keyboard shortcuts, and known bugs
**Description:** Multiple documentation inconsistencies between README.md/sample_config.yaml:
1. `sample_config.yaml` includes undocumented fields: `yuv_color_range`, `preferred_format`, `target_resolution`, `controls` (brightness/contrast/saturation/hue). These are NOT documented in the README configuration reference.
2. Keyboard Controls table lists only `0-9`, `Tab`, `Shift+Tab` — missing Escape (quit) and double-tap Q (PRD FR3)
3. README says "sidebar" for edge detection, but code implements cursor toggle + cyan edge indicators (no sidebar exists)
4. PRD FR14 (telemetry) is documented but the implementation was incomplete at time of writing
5. Deferred work items are not surfaced to users — no Known Issues section exists
6. README performance claim says "sub-20ms" but benchmark measures sleep() — should be qualified

**Implementation Guidance:**
1. Expand README Configuration section to document all fields from sample_config.yaml:
   - `yuv_color_range` (full / limited, default: full)
   - `preferred_format` (NV12, YUYV, MJPG)
   - `target_resolution` (auto, or specific width×height)
   - `controls` — V4L2 control overrides (brightness, contrast, saturation, hue) with min/max/step/description info
2. Update Keyboard Controls table to add Escape and double-tap Q
3. Fix sidebar language: change "sidebar" → "cursor visibility toggle + cyan edge indicators"
4. Add a "Known Issues" section at bottom of README:
   - OSD text rendering is fixed in 11.x series
   - Benchmark infrastructure is being rewritten to measure real throughput
   - RGBA8 allocation churn (~500 MB/s) — tracked in deferred work
   - No duplicate frame prevention yet
   - FPS throttling variance ±10-20%
5. Qualify the performance claim: "Benchmarked at 3.42ms p50 capture-only; full input-to-photon benchmarking under improvement" (or update after Story 11.6)
6. Update sample_config.yaml inline comments to match documented fields

**Acceptance Criteria:**
- README Configuration section documents all fields present in sample_config.yaml
- Keyboard Controls table includes Escape, double-tap Q, and all existing keys
- "sidebar" language replaced with accurate description of edge detection behavior
- Known Issues section added with deferred work items and documented limitations
- Performance claim is qualified or updated to reflect actual benchmark state
- No stale references to unimplemented features (telemetry FR14 — either document as incomplete or mark as resolved)

**Files to Touch:**
- `README.md` — Configuration table, Keyboard Controls table, add Known Issues section
- `sample_config.yaml` — verify inline comments match README documentation

---

### Story 11.10: Create Hardware Compatibility Matrix
**Priority:** P2 — Users need to know which capture cards work out of the box
**Description:** There is no documentation of which V4L2 capture devices have been tested, which work correctly, and what quirks each device has. Users must trial-and-error with their hardware. This is especially critical for:
- Cheap USB capture cards (MacroSilicon-based) that may misreport formats
- Capture cards that only work with specific pixel formats
- Devices where V4L2 controls need special handling

**Implementation Guidance:**
1. Create `docs/device-compatibility.md` with a table:
   | Device | Path Example | Tested Formats | Audio Support | Known Issues | Status |
   |--------|-------------|----------------|---------------|--------------|--------|
   | Elgato HD60 X | /dev/video2 | MJPG, YUYV, NV12 | Yes (via capture card) | Requires specific config values | ✅ Tested |
   | MacroSilicon USB3 | /dev/video3 | YUYV, NV12 | No | May report JPEG format but outputs raw YUV | ✅ Tested |
   | Generic USB Webcam | /dev/video0 | MJPG, YUYV | Varies | — | ⚠️ Unverified |
2. Populate with all devices found in sample_config.yaml and dev logs
3. Add a section on troubleshooting device-specific issues
4. Mark devices as Tested / Partially Tested / Untested

**Acceptance Criteria:**
- `docs/device-compatibility.md` exists with comprehensive device table
- At minimum, Elgato HD60 X and MacroSilicon USB3 are documented with tested configurations
- Each entry includes: device name, example path, supported formats, audio status, known quirks, tested/unttested status
- Troubleshooting section for common device issues (device found in v4l2-ctl but not working)
- Referenced from README "Configuration" or a new "Getting Started" section

**Files to Touch:**
- Create `docs/device-compatibility.md`
- `README.md` — add link to device compatibility doc

---

### Story 11.11: Add Crash Recovery for Unattended Operation
**Priority:** P2 — "Run unattended" use case assumed but no recovery mechanism exists
**Description:** The product brief claims the system can "run unattended." However, if any thread panics (audio module has 26 unwrap calls), the entire application dies with no automatic restart. There is no:
- Watchdog process
- systemd service file for auto-restart
- Internal crash recovery loop
- Process manager wrapper

**Implementation Guidance:**
1. **Quick path:** Create a `systemd` service file (`project-x.service`) that users can install:
   ```ini
   [Unit]
   Description=Project X Low-Latency Video Capture
   After=network.target

   [Service]
   Type=simple
   ExecStart=/opt/project-x/project-x
   Restart=on-failure
   RestartSec=5
   User=%i
   Environment=XDG_RUNTIME_DIR=/run/user/%i

   [Install]
   WantedBy=default.target
   ```
2. **Internal path (optional, can be deferred):** Add a simple internal watchdog that monitors the event loop thread and restarts it if it panics. This is more complex and can wait for beta.
3. Include the service file in the AppImage build or as a separate install artifact
4. Document installation instructions in README

**Acceptance Criteria:**
- `project-x.service` systemd unit file exists in project root (or contrib/ directory)
- Service is configured with `Restart=on-failure` and `RestartSec=5`
- Documentation explains how to install and enable the service (`systemctl enable --user project-x.service`)
- AppImage build either bundles a helper script that installs the service, or documentation covers manual installation
- Verified: when the process crashes, systemd restarts it within 5 seconds

**Files to Touch:**
- Create `project-x.service` (or `contrib/project-x.service`)
- `README.md` — add Systemd Service section
- Optionally: `Makefile` — add `make install-service` target

**Refinement Needed:** When picked up, evaluate whether an internal watchdog is worth building vs. relying on systemd/systemctl for process management. Decision should be based on target deployment model (single-user desktop vs. multi-machine deployment).

---

### Story 11.12: Competitive Analysis — Project X vs. OBS
**Priority:** P2 — Core positioning claim ("sub-15ms") is a claim, not proof
**Description:** The product's differentiation from OBS is stated as "low latency and resource overhead." However, this has never been validated against actual OBS performance. Without real comparison data:
- We can't confidently state who benefits from this tool over OBS
- The marketing positioning is based on assumptions, not evidence
- Users asking "why not just use OBS?" have no good answer besides "it's faster" (unverified)

**Implementation Guidance:**
1. Set up a comparison test harness:
   - Capture same source with Project X and OBS simultaneously
   - Measure end-to-end latency for both (trigger → display)
   - Measure CPU and RAM usage for each over 30-minute observation period
   - Test with multiple sources: HDMI capture cards, USB webcams, local screen capture
2. Document methodology and results in `docs/comparative-analysis.md`
3. Key metrics to compare:
   - Input-to-photon latency (p50, p95, max)
   - CPU usage per active feed
   - RAM footprint at rest and under load
   - Configuration complexity (minutes to first successful capture)
   - Frame drop rate during sustained operation
4. The analysis should be honest: OBS may win on some metrics (format support, audio routing). Acknowledge where OBS is better and define the whitespace where Project X wins.

**Acceptance Criteria:**
- `docs/comparative-analysis.md` exists with measured data for at least 2 capture devices
- Metrics compared: latency (p50/p95), CPU%, RAM usage, time-to-first-frame, configuration complexity
- Analysis is honest about where OBS outperforms Project X
- Clear conclusion statement: who should use Project X over OBS and why
- Methodology documented so results can be reproduced as software improves

**Files to Touch:**
- Create `docs/comparative-analysis.md`
- May need minor benchmarking utilities in `core_pipeline/src/benchmark.rs` to support headless capture-for-benchmarking mode

---

## Epic 11 Summary

### Execution Order
```
11.0 (fix OSD rendering) ──→ [ALL visual feedback now works]
                              │
11.2 (config scaffolding) ──→ [first-run UX works]
11.3 (--list-devices CLI) ──→ [device discovery built-in]
11.1 (Escape + Q quit)    ──→ [user can exit]
                              │
→ INTERNAL ALPHA IS NOW POSSIBLE
                              │
11.4 (wire telemetry)       ──→ [FR14 complete, latency data flowing]
11.5 (CI testing pipeline)  ──→ [regression protection]
11.6 (fix benchmark)        ──→ [real throughput measurement]
11.7 (fix V4L2 ioctl nums)  ──→ [V4L2 controls work]
11.8 (fix frame leaks)      ──→ [no memory leak on panic]
11.9 (update docs)          ──→ [docs match reality]
                              │
11.10 (compatibility matrix)── [user trust in hardware support]
11.11 (crash recovery)      ──→ [unattended operation viable]
11.12 (competitive analysis)── [positioning validated] → [beta readiness]
```

### Recommended Sprint Plan
| Sprint | Stories | Goal |
|--------|---------|------|
| **Sprint 1** | 11.0, 11.1, 11.2, 11.3 | Internal alpha — user can install, configure, switch feeds, see OSD, and quit |
| **Sprint 2** | 11.4, 11.5, 11.6, 11.7 | Production readiness baseline — telemetry working, CI protects against regressions, V4L2 controls functional |
| **Sprint 3** | 11.8, 11.9, 11.10 | Reliability and documentation hardening |
| **Sprint 4** | 11.11, 11.12 | Beta readiness — unattended operation + competitive validation |

### Story Complexity Estimate
| Story | Est. Effort | Complexity |
|-------|-------------|------------|
| 11.0 | 2-4 hours | Low (targeted wiring fix) |
| 11.1 | 1-2 hours | Trivial |
| 11.2 | 1-2 hours | Trivial |
| 11.3 | 2-3 hours | Low |
| 11.4 | 3-5 hours | Low-Medium |
| 11.5 | 2-3 hours | Low |
| 11.6 | 4-8 hours | Medium |
| 11.7 | 1-2 hours | Trivial |
| 11.8 | 2-4 hours | Low-Medium |
| 11.9 | 2-4 hours | Low (documentation only) |
| 11.10 | 2-3 hours | Low (documentation only) |
| 11.11 | 1-2 hours | Trivial |
| 11.12 | 4-8 hours | Medium (requires test setup) |

**Total: ~26-47 hours of work across all stories.**

---

## Epic 12: Correctness, Performance & Maintainability Hardening
*Goal: Address deep technical issues from the May 2026 roundtable review that affect correctness, latency reliability, crash resilience, and long-term maintainability. Intentionally deferred from Epic 11 because they don't block first-run usability but do block production readiness.*

### Story 12.0: Eliminate Double-Locking in BufferPool (Hot Path Latency Spike)
**Priority:** P1 — Threatens the sub-15ms latency claim
**Description:** `BufferPool::try_acquire()` and `BufferPool::acquire()` in `project-x-types/src/frame.rs` acquire the mutex lock twice per acquisition: once to pop the available ID, again to access the buffer. Between these two locks, another thread can corrupt pool state or cause stale ID references. Primary impact is latency (~5-10 µs extra contention per call on a 60fps multi-device system).
**Implementation Guidance:** Combine both operations into a single lock scope: `let mut inner = self.inner.lock(); let id = inner.available.pop()?; let buffer = inner.buffers[id as usize].take()...;`
**Acceptance Criteria:** Lock acquired exactly once per call, no observable latency regression, BufferPool overhead <2 µs under 60fps multi-device load (measured via Story 11.6 benchmark)
**Files to Touch:** `project-x-types/src/frame.rs` — try_acquire(), acquire(), release_inner()

---

### Story 12.1: Replace Raw Pointers in Renderer with Safe Alternatives (UB Elimination)
**Priority:** P1 — Undefined behavior on Wayland compositor display switching
**Description:** `Renderer::frame_texture` is stored as `*mut wgpu::Texture` (raw pointer). The Drop impl recreates the allocator via `Box::from_raw()`. If the texture is dropped elsewhere (common on Wayland when device is lost and recreated), `Box::from_raw()` on a dangling pointer is undefined behavior.
**Implementation Guidance:** Replace with `ManuallyDrop<wgpu::Texture>` (simplest) or `Option<wgpu::Texture>` with explicit ownership tracking. Start with ManuallyDrop.
**Acceptance Criteria:** No raw pointer in Renderer struct, device-lost scenario works without UB, `cargo miri` runs clean, <1 µs overhead
**Files to Touch:** `windowing/src/renderer.rs`

---

### Story 12.2: Consolidate Audio Module Error Handling (Panic Resilience)
**Priority:** P2 — 26 `.unwrap()` calls in audio module; one mutex poison = entire app crash
**Description:** The audio module has 26 `.unwrap()` calls. Critical ones: `self.inner.lock().unwrap()` on line 99, `self.stream.lock().unwrap().take()` on line 870. A panic in the audio callback could poison the mutex used by the main thread, causing cascading failure.
**Implementation Guidance:** Audit all 26 unwraps — keep safe ones (internal invariants), convert external-facing ops to Result or add `catch_unwind` around CPAL callback. Add mutex recovery wrapper for poison.
**Acceptance Criteria:** ≤5 `.unwrap()` calls remaining, audio callback panic doesn't propagate to main thread, mutex poisoning recovers gracefully
**Files to Touch:** `core_pipeline/src/audio.rs`

---

### Story 12.3: Fix FrameConverter Panic Leak (Recover .take()/.replace() Pattern)
**Priority:** P1 — Frames unrecoverably lost on panic between `.take()` and `.replace()`
**Description:** Three convert functions in `frame_converter.rs` use `.take()` → process → `.replace()`. If any operation panics, both frames are permanently lost. At 60fps: ~120 FFmpeg frame objects leaking per second (~43M over 3 hours).
**Locations:** `convert_to_rgba8()` (~line 213), `convert_yuyv422_to_rgb24()` (~line 384), `convert_yuv420_to_rgba8()` (~line 557)
**Implementation Guidance:** Wrap each convert in `std::panic::catch_unwind`. Converter self-heals on next call since `.take()` leaves None and subsequent calls allocate fresh frames.
**Acceptance Criteria:** Panic doesn't leak frames permanently, converter self-heals after panic, all three functions use same pattern, zero leaks over 3-hour operation
**Files to Touch:** `core_pipeline/src/frame_converter.rs`

---

### Story 12.4: Implement Frame Dedup Prevention
**Priority:** P2 — FFmpeg may return the same frame twice (packet loss, retransmit, decoder behavior)
**Description:** No duplicate frame prevention exists. If FFmpeg returns an identical frame, both pass through the pipeline and are rendered as distinct frames, wasting CPU and causing visual stuttering.
**Implementation Guidance:** Add monotonically increasing `frame_id: u64` counter to V4l2CaptureProvider. Skip frames where `frame_id == last_frame_id`. Reset on device reconnect.
**Acceptance Criteria:** Duplicate frames detected and dropped, <1 µs overhead per frame, works for all formats (NV12, YUYV, MJPG)
**Files to Touch:** `core_pipeline/src/v4l2_capture.rs`

---

### Story 12.5: Fix FPS Throttling Imprecision (Timer Granularity)
**Priority:** P3 — `thread::sleep()` has ±1-2ms variance on Linux at 60fps
**Description:** Render loop uses `thread::sleep(frame_interval - elapsed)` for frame pacing. Linux timer granularity causes ±10-20% variance, which at 60fps (16.67ms/frame) can be ~6% or ~1ms. May cause subtle jitter if BufferPool contention (Story 12.0) is not the actual cause of any observed latency spikes.
**Implementation Guidance:** Tighter sleep loop with `Instant` tracking, optional `CLOCK_MONOTONIC` nanosleep for sub-ms precision. **Important:** Only implement after Story 12.0 proves BufferPool is NOT causing jitter.
**Acceptance Criteria:** Frame pacing variance <3ms, <1% CPU overhead increase
**Files to Touch:** `windowing/src/window.rs`

---

### Story 12.6: Consolidate Duplicate Config Types Across Crates
**Priority:** P3 — Config types (`WindowConfig`, `InputConfig`, `PipelineConfig`) duplicated between `device_manager::config` and home crates
**Description:** Config types defined in both `device_manager` (YAML schema copies) and home crates (`windowing::config`, etc.) to avoid circular dependencies. Creates maintenance burden — changes must be mirrored across locations.
**Implementation Guidance:** Create shared config module in `project-x-types/src/config_schema.rs` with serde derives for YAML serialization. Have all crates import from the shared location. Remove local copies.
**Acceptance Criteria:** Config types defined in exactly ONE location, YAML deserialization identical regardless of loading crate, no circular dependencies
**Files to Touch:** `project-x-types/src/`, `device_manager/src/config.rs`, `windowing/src/config.rs`, `core_pipeline/src/config.rs`

---

### Story 12.7: Audit and Remove Orphaned frame_notify_receiver (Dead Code)
**Priority:** P3 — `frame_notify_rx` stored in WindowManager but never read from any event handler
**Description:** The channel receives frame availability notifications but the main thread uses its own polling loop instead. This is dead code that adds mental overhead for anyone reading the architecture.
**Implementation Guidance:** Remove receiver field from WindowManager, change sends to fire-and-forget (no receiver = data dropped, zero overhead). Document why notification pattern was replaced with polling.
**Acceptance Criteria:** No unused imports or dead code warnings, architecture comments updated
**Files to Touch:** `windowing/src/window.rs`, `core_pipeline/lib.rs`

---

## Epic 12 Summary

### Execution Order
```
Sprint 1: Correctness Fixes (P1 blockers)
├── 12.0 Eliminate double-locking in BufferPool [latency spikes threaten 15ms]
└── 12.3 Fix FrameConverter panic leak [memory leaks compound over time]

Sprint 2: Safety & Robustness (P1-P2)
├── 12.1 Replace raw pointers in Renderer [UB on Wayland device loss]
├── 12.2 Consolidate audio error handling [26 unwraps → graceful recovery]
└── 12.4 Implement frame dedup prevention [wasted CPU, visual stutter]

Sprint 3: Maintainability (P3)
├── 12.5 Fix FPS throttling imprecision [optional — only if telemetry shows jitter]
├── 12.6 Consolidate duplicate config types [maintenance burden reduction]
└── 12.7 Audit orphaned frame_notify_receiver [dead code removal]
```

### Recommended Sprint Plan
| Sprint | Stories | Goal |
|--------|---------|------|
| **Sprint 1** | 12.0, 12.3 | Eliminate two biggest correctness defects: BufferPool contention + FrameConverter leak |
| **Sprint 2** | 12.1, 12.2, 12.4 | Remove UB, harden audio, prevent duplicate frames — crash-resilient system |
| **Sprint 3** | 12.5, 12.6, 12.7 | Tidy up: timer precision, type consolidation, dead code removal |

### Story Complexity Estimate
| Story | Est. Effort | Complexity |
|-------|-------------|------------|
| 12.0 | 2-4 hours | Low (single lock scope) |
| 12.1 | 4-8 hours | Medium-High (needs safe borrow pattern) |
| 12.2 | 3-6 hours | Medium (audit 26 unwraps, classify each) |
| 12.3 | 1-2 hours | Low (wrap existing functions) |
| 12.4 | 2-3 hours | Low (add counter + comparison) |
| 12.5 | 2-4 hours | Low (optional, only if telemetry shows jitter) |
| 12.6 | 4-8 hours | Medium-High (refactoring across all crates) |
| 12.7 | 1-2 hours | Trivial (dead code removal) |

**Total: ~19-37 hours of work.**

### Prerequisites
- Epic 11 stories 11.4 (telemetry) and 11.6 (benchmark infrastructure) should be completed before this epic. Story 12.0 (BufferPool fix) should only land after telemetry proves the 15ms target is being breached — otherwise we're optimizing blindly.

### Story Refinement Prompts
- **Story 12.1:** ManuallyDrop vs Option<wgpu::Texture> — which matches existing codebase patterns? Check if other wgpu resources use similar raw pointer patterns needing the same fix.
- **Story 12.5:** FPS throttling imprecision may not be visible at 60fps (±1ms is <2% of frame time). Only implement after Story 12.0 proves BufferPool contention is NOT causing jitter.
- **Story 12.6:** Shared module in `project-x-types` vs new crate? Evaluate based on how many types need consolidation — a shared module may be sufficient and avoids workspace complexity.
