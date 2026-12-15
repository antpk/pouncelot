# Technical Reality Document — Project X (Obsidian Velocity)

**Author:** Winston, System Architect  
**Date:** 2026-05-22  
**Scope:** All architecture decisions vs. implementation reality across Epics 1–12  
**Status:** Complete — captures post-implementation state after 12 epics

---

## 1. Current Architecture Map

### 1.1 Workspace Members: Planned vs. Actual

| Crate | Planned? | Status | Notes |
|---|---|---|---|
| `core_pipeline` | Yes (Epic 1) | ✅ Implemented | Video capture → decode → convert → frame pipeline. The largest crate by file count (11 source files). |
| `cli_interface` | Yes (Epic 1) | ✅ Implemented | Binary crate (`project-x`). Single-process orchestration: entry point, configuration loading, winit event loop, capture thread spawning, crossbeam channel wiring. |
| `device_manager` | Yes (Epic 1) | ✅ Implemented | V4L2 device enumeration, config loading, hot-plug monitoring. Contains registry, monitor, discovery, and config modules. |
| `project-x-types` | Yes (Epic 1) | ✅ Implemented | Minimal shared types: `BufferPool`, `FrameHandle`, `PoolBuffer`. Single purpose — zero-copy buffer infrastructure for the hot path. |
| ~~spike-wgpu~~ | No | ⚠️ Disposable artifact | Throwaway experimental crate validating wgpu frame rendering before Epic 6. Contains ~479 LOC. **Not** a workspace member. Should eventually be removed. |
| `windowing` | **No** (Organic) | ✅ Implemented | Extracted during implementation to separate all GUI/winit/wgpu/egui code from CLI wiring. 10 source files, the most complex crate after core_pipeline. Was not in the original architecture's workspace member list. |
| `project-x-config` | **No** (Organic) | ✅ Implemented | Emerged during Epic 5 when config logic was separated from `device_manager`. Single `lib.rs` (~720 LOC). Allows `core_pipeline` to depend on config independently of device management. Added crate-count friction per project rules (3 edits per new file). |

**Total workspace members: 6** (4 planned + 2 organic additions)

### 1.2 Dependency Graph

```
                    project-x-types
                           │
               ┌───────────┼───────────┐
               ▼           ▼           ▼
        project-x-config  core_pipeline  device_manager
                              │            ▲
                          cli_interface    │
                               │          │
                               ▼          │
                             windowing ────┘
```

**Dependency relationships:**

- `project-x-types`: No internal dependencies. Depends on `ffmpeg-next` for type re-exports.
- `project-x-config`: No internal dependencies. Depends on `serde`, `serde_yaml_ng`, `dirs`.
- `device_manager`: Depends on `project-x-config`. No downstream crates depend on it from `core_pipeline`.
- `core_pipeline`: Depends on `project-x-config`, `project-x-types`. Optional: `cpal` (audio feature). **Does not** depend on `windowing` or `device_manager` — compile-time isolation of hot path confirmed.
- `windowing`: Depends on `device_manager`, `project-x-config`, `crossbeam`. Has the most external dependencies (winit, wgpu, egui, glib, bytemuck, futures).
- `cli_interface`: Depends on everything (`core_pipeline`, `device_manager`, `windowing`, `project-x-config`). This is the wiring crate — it connects all subsystems together. No testable domain logic lives here; it's orchestration glue.

### 1.3 Crates Not In The Plan

Two crates emerged organically during implementation:

- **`windowing`** was split out from what would have been a monolithic `cli_interface`. GUI code in desktop applications is characteristically large and volatile (event handling, rendering pipelines, overlay systems). Keeping it separate from the CLI orchestration logic is a correct design decision that prevents future coupling between UI changes and pipeline changes.
- **`project-x-config`** emerged when Epic 5 revealed that configuration loading needed to be shared between `device_manager` and `core_pipeline`. This dependency relationship (config → core_pipeline) was not anticipated in the original architecture, which expected config logic to live within device_manager alone.

### 1.4 Spike Artifact Status

`spike-wgpu/` contains a single binary (`src/main.rs`, ~479 LOC) that validated wgpu frame rendering before Epic 6 implementation. It is **not** integrated into the workspace and should be treated as disposable. Its Cargo.lock (67.5K) suggests it was built at least once but may have diverged from the main dependency graph. Recommendation: remove in a future cleanup epic if no one intends to revive the spike.

---

## 2. Technology Stack Inventory

### 2.1 Language & Runtime

| Item | Value |
|---|---|
| Edition | Rust 2021 |
| Workspace resolver | `resolver = "2"` |
| Toolchain version | Pinned by Docker image: `rust:1.95-slim-trixie` (Stable, circa 2025-06) |
| Release profile | `lto = true`, `codegen-units = 1`, `panic = "abort"` |

No `rust-toolchain.toml` exists — version is controlled by the container base image. This matches the project's "no host toolchain changes" rule from the project context.

### 2.2 Core Dependencies (Workspace-Level)

| Dependency | Version | Used In | Purpose |
|---|---|---|---|
| `ffmpeg-next` | 8.1 | project-x-types, core_pipeline | Video capture/decode via FFmpeg bindings |
| `ffmpeg-sys-next` | 8.1 (+avdevice) | core_pipeline (dev-dep) | Low-level FFmpeg with avdevice for V4L2 device support |
| `wgpu` | 29 | windowing | GPU-accelerated frame rendering |
| `winit` | 0.30 (+x11, +wayland) | cli_interface, windowing | Native window creation (both X11 and Wayland features enabled) |
| `egui` | 0.34 | windowing | Immediate-mode UI overlay |
| `serde` | 1.0 (+derive) | All crates | Serialization/deserialization |
| `serde_yaml_ng` | 0.10 | device_manager, project-x-config (dev-dep) | YAML config parsing |
| `cpal` | 0.17 | core_pipeline (optional, feature-gated) | Audio capture/playback — gated behind `audio` feature |
| `crossbeam` | 0.8 | cli_interface, windowing | Lock-free channels for frame passing between threads |
| `chrono` | 0.4.44 | core_pipeline | Timestamps for telemetry and benchmarking |
| `log` | 0.4 + `env_logger` 0.11 | All crates | Structured logging (feature-gated where applicable) |
| `glib` | 0.22 | windowing | GLib/V4L2 introspection for monitor info |
| `bytemuck` | 1 (+derive) | windowing | Safe memory casting for wgpu buffers |
| `dirs` | 6 | device_manager, project-x-config | Config path resolution (`~/.config/`) |
| `futures` | 0.3 | windowing | Async primitives for event loop integration |
| `libc` | 0.2 | core_pipeline, device_manager | Raw V4L2 ioctl syscalls |

### 2.3 Build System & Tooling

**Makefile targets (single entry point):**
- `make build` — Containerized cargo build with volume-persisted Cargo cache
- `make check` — Fast iteration: `cargo check` inside container (no full compilation)
- `make test` — All crate tests, single-threaded, inside container (`--test-threads=1`)
- `make test-windowing` — Windowing-crate-only tests
- `make appimage` — Full release build + AppImage packaging → `project-x-0.1.0-x86_64.AppImage` (69 MB)

**Container environment:** Base image `rust:1.95-slim-trixie`. Dependencies installed in Dockerfile include all FFmpeg dev packages, Wayland/X11 EGL libraries, ALSA dev headers, GTK4 (for legacy compatibility), V4L2 dev headers, and Xvfb for headless test rendering.

**Volume persistence:** `project-x-cargo-registry` and `project-x-cargo-git` Docker volumes survive container restarts. First build downloads dependencies; subsequent builds are significantly faster.

### 2.4 CI/CD Setup

Two GitHub Actions workflows exist (added late, Epic 11.5):

| Workflow | Trigger | Jobs | Description |
|---|---|---|---|
| `build.yml` | Push/PR to main; tag `v*` for release | AppImage build + artifact upload + GitHub Release creation | Builds AppImage in container via `scripts/ci-build-appimage.sh`, uploads artifact (30-day retention), generates SHA256 checksums, creates GitHub Release on tags |
| `ci.yml` | Push/PR to main | Test & Lint | Runs `cargo fmt --check`, `cargo clippy --all-features -D warnings`, and `cargo test --test-threads=1` under Xvfb |

**Not yet configured:** Branch protection rules on `main` (noted as TODO in `ci.yml`). No automated deployment — releases are manual per the architecture decision.

---

## 3. Feature Delivery by Subsystem

### 3.1 core_pipeline — Video Processing Engine

**Planned:** Sub-15ms latency video capture, decode, conversion pipeline using FFmpeg + zero-copy buffers. Dedicated high-priority thread. Benchmarking and telemetry infrastructure.

**Exists now (11 source files, ~8,900+ LOC):**

| Feature | Status | Evidence |
|---|---|---|
| FFmpeg V4L2 capture | ✅ | `v4l2_capture.rs` — full format negotiation (1675 LOC), MJPEG decode fallback for MacroSilicon cameras |
| Direct V4L2 ioctls | ✅ | Same file — alternative capture path alongside FFmpeg, not a full migration as the contingency suggested |
| Buffer pooling | ✅ | `buffer_pool.rs` — pre-allocated `FramePool` with `PoolBuffer` move semantics |
| Frame conversion cache | ✅ | `frame_converter.rs` — cached swscale context, reused FFmpeg frames, pooled YUV planes |
| Zero-copy pipeline | ⚠️ Partial | Buffer pool exists but frame data still involves per-pixel copying through swscale (YUV→RGBA). The "zero-copy" promise applies to buffer ownership transfer, not pixel data. |
| Audio passthrough | ✅ | `audio.rs` (1523 LOC) — cpal integration, feature-gated, per-device enable/disable via config |
| Benchmarking | ✅ | `benchmark.rs` — P95/P99 percentile reporting, latency statistics |
| Telemetry | ✅ | `telemetry.rs` — JSONL file output, frame-ID correlation, stage-level timing |
| Format enumeration | ✅ | V4L2 format negotiation with scoring algorithm for capability matching |
| MJPEG fallback path | ✅ | MacroSilicon camera support via NV12 → MJPEG decoder fallback |

**Known gaps:**
- Benchmark percentile infrastructure was still being fixed in Story 11.6 — the basic latency stats exist but rigorous P95/P99/P99.9 validation is incomplete
- No formal throughput benchmark (frames-per-second under load)
- Mock capture (`mock_capture.rs`) exists for testing without hardware

### 3.2 windowing — winit + wgpu Display Layer

**Planned:** GTK4 decorationless windows on Wayland → switched to winit+wgpu per spike validation. egui overlay for transient visual feedback. Cursor auto-hide, edge detection, feed flash display.

**Exists now (10 source files, ~7,900+ LOC):**

| Feature | Status | Evidence |
|---|---|---|
| Decorationless windowing | ✅ | `decorations(false)` in winit config |
| Wayland support | ✅ | Primary rendering path tested and operational |
| X11 support | ❌ Not delivered | Feature flag compiled (`"x11"`), but Story 10.1 explicitly lists "Works correctly on both X11 and Wayland" as acceptance criteria — evidence suggests only Wayland path was validated |
| wgpu frame rendering | ✅ | `renderer.rs` — fullscreen quad upload, cached bind groups (Story 8-6) |
| egui input forwarding | ⚠️ Partial | Keyboard events forwarded to `egui_ctx`. Mouse events present in window.rs but cursor visibility and edge detection behavior vary by platform |
| Feed flash overlay | ✅ | Transient visual feedback on key press (~200ms) |
| Error state overlay | ✅ | "SIGNAL LOST" / red border on device disconnect |
| Telemetry strip | ⚠️ Partial | Computed but rendering through custom wgpu rects rather than egui-wgpu tessellation (see §4.3) |
| Cursor auto-hide at center | ✅ | Custom edge-detection logic in `input.rs` |
| State persistence (position/size) | ✅ | `state_saver.rs` — saves/restores window geometry and active feed ID |

**Implementation note — egui rendering:** The architecture planned `egui + egui-wgpu` for overlay rendering. The actual implementation uses a **custom wgpu pipeline** instead of egui-wgpu's built-in renderer. Code comment in `window.rs`: *"Tessellation not used — we render egui shapes via custom renderer."* This was done to avoid the `Rgb10a2Unorm` texture format incompatibility, but it means egui text/shapes are rendered by hand-written `overlay.draw_rect()` calls (solid colored rectangles) rather than proper tessellated text. The feed flash, error borders, and telemetry strips work visually but lack actual text rendering — they use wgpu-colored-rects as placeholders. This was fixed in Story 11.0 (OSD rendering), but the fix used a custom renderer approach rather than the original egui-wgpu plan.

### 3.3 device_manager — Hardware Lifecycle

**Planned:** Persistent device mapping via `/dev/v4l/by-id/`, hot-plug detection and recovery, graceful disconnect handling.

**Exists now (6 source files):**

| Feature | Status | Evidence |
|---|---|---|
| Persistent device mapping | ✅ | `registry.rs` — maps human-readable names to `/dev/videoX` paths via by-id symlinks |
| Hot-plug detection | ✅ | `monitor.rs` — GLib-based monitoring with state change events |
| Config schema validation | ✅ | `config.rs` — YAML loading with serde, graceful failure on malformed config |
| Device enumeration | ✅ | `discovery.rs` — lists available V4L2 devices |
| State persistence (feeds) | ✅ | Story 5.2 — saves/restores last active feed ID |
| Per-device configuration | ✅ | PipelineConfig and AudioConfig support per-device overrides in YAML |

### 3.4 cli_interface — Application Entry Point & Wiring

**Planned:** User input handling, command processing, coordination of all subsystems. Planned as one of two processes communicating via UDS (the IPC daemon was planned but never implemented).

**Exists now (2 source files, ~1,570 LOC):**

| Feature | Status | Evidence |
|---|---|---|
| Single-process orchestration | ✅ | All subsystems run in one process. Main thread: winit event loop. Separate thread: capture loop. Communication via crossbeam channels. |
| Configuration loading | ✅ | Resolves `~/.config/project-x/config.yaml`, validates at startup, generates sample config on first run (Story 11.2) |
| Feed switching (number keys) | ✅ | Direct-access navigation — `[0-9]` key switching implemented and functional |
| Sequential cycling | ✅ | Up/down cycling through available feeds |
| Graceful shutdown | ✅ | `SIGINT`/`SIGTERM` handling, cleanup of capture thread (Story 11.1) |
| Crash recovery | ✅ | Unattended operation crash recovery (Story 11.11) |
| CLI device listing (`--list-devices`) | ✅ | Added in Epic 11.3 as usability improvement not in original spec |
| Sample config generation | ✅ | `generate_sample_config()` on first run (Story 11.2) |

### 3.5 project-x-config — Configuration Management

**Planned:** Not a separate crate. Config logic was expected within device_manager per the architecture document.

**Exists now (1 source file, ~720 LOC):**

| Feature | Status | Evidence |
|---|---|---|
| YAML config loading | ✅ | `serde_yaml_ng` parsing with defaults for missing fields |
| Schema validation | ✅ | Struct-level validation at startup |
| State file persistence | ✅ | Saves/restores active feed ID, window geometry |

### 3.6 project-x-types — Shared Zero-Copy Infrastructure

**Planned:** Yes — "shared lightweight data structures" crate.

**Exists now (2 source files, ~320 LOC):**

| Feature | Status | Evidence |
|---|---|---|
| BufferPool types | ✅ | `BufferPool`, `FrameHandle`, `PoolBuffer` — core zero-copy buffer infrastructure |
| FFmpeg type re-exports | ✅ | Re-exports relevant FFmpeg types for use across crates without each crate needing a direct dependency on ffmpeg-next |

---

## 4. Technical Constraints (Phase 2)

These are hard limits the system **cannot** currently handle, based on actual implementation:

### C1 — Hash-Based Frame Dedup Breaks on Static Scenes
**Epic 12.4 — Abandoned.** The frame dedup mechanism (`trigger_latency.rs`) uses frame content comparison to prevent processing identical consecutive frames. This works for motion scenes but **fails catastrophically on static content**: a paused video, a still image source, or any scene with extended periods of low motion will be incorrectly identified as "duplicate" and dropped. This is a fundamental algorithmic limitation — no amount of tuning to threshold parameters can distinguish "actually unchanged frame from source" from "unnecessary reprocessing." There is currently **no fallback mechanism** for static scenes.

### C2 — No A/V Synchronization
Audio captured via cpal runs on an independent path from video. There is **no PTS/DTS correlation**, no audio-video clock sync, and no drift correction. Audio latency target of ≤ 20ms end-to-end is achieved through low-level API access but is measured independently of video pipeline latency. The architecture's "sub-15ms" target applies only to video. If a user captures with both audio and video enabled, the perceived audio-video offset will be non-deterministic and may drift over time.

### C3 — Windowing is Wayland-Only
Although `winit 0.30` is compiled with both `"x11"` and `"wayland"` features, **X11 has never been delivered or tested**. Story 10.1 lists "Works correctly on both X11 and Wayland" as an acceptance criterion, but the implementation evidence shows no X11-specific testing or validation. The application will compile for X11 but may exhibit unexpected behavior (cursor issues, event handling differences, window decoration inconsistencies) because it was built and validated exclusively in a Wayland environment.

### C4 — Single-Process Architecture
The architecture planned a CLI daemon communicating with the wgpu rendering process via Unix Domain Sockets (JSON/Bincode structured messaging). This entire subsystem was **abandoned without documentation**. The application runs as a single process where the main thread handles both event loop and display, while a separate capture thread handles video decoding. There is **no IPC code anywhere in the codebase** — no socket listeners, no protocol definitions, no message serializers. If future requirements demand separation of concerns (e.g., crash isolation between rendering and device management), this would need to be architected from scratch.

### C5 — `panic = "abort"` Profile Contradicts Code Reality
The release profile specifies `panic = "abort"` (no unwinding, no backtraces on panic). However, the actual codebase contains **188 `.unwrap()` and `.expect()` calls** across all crates. In particular, `core_pipeline/src/frame_converter.rs` — the very hot path the architecture promised to protect with "panic for clean shutdown" — has numerous unwraps on data that may not exist (corrupted frames, failed swscale operations). The architectural intent ("panics only for fatal errors") was subsumed by implementation pragmatism. With `panic = "abort"`, any of these unwraps will produce a silent abort with no diagnostic information — which is worse than the planned graceful shutdown behavior.

### C6 — egui Rendering is Not True egui-wgpu
The architecture specified `egui + egui-wgpu` for overlay rendering. The implementation uses hand-written wgpu rectangle drawing (`overlay.draw_rect()`) instead of proper egui tessellation → renderer submission. This means:
- **No text rendering** via egui — all OSD text is colored rectangles (no actual glyphs)
- **No anti-aliasing** on edges
- **No rich text features** (different fonts, sizes, styling within a single text element)
- The UI works for basic visual feedback but cannot display actual readable text at current implementation level

### C7 — No CI Branch Protection
The `ci.yml` workflow explicitly notes: *"[TODO] Enable branch protection on 'main' requiring the 'Test & Lint (test-and-lint)' check to block merges."* Currently, commits can bypass all CI checks. This is an operational constraint, not a code constraint, but it directly affects development velocity and quality assurance.

---

## 5. Codebase Health Metrics

### 5.1 Size & Structure

| Metric | Value |
|---|---|
| Total workspace crates | 6 |
| Source files (excluding spike-wgpu) | 37 |
| Total lines of Rust code | ~19,400 LOC (excluding spike-wgpu's ~480) |
| Largest source file | `core_pipeline/src/v4l2_capture.rs` — 3,219 LOC |
| Second largest | `core_pipeline/src/audio.rs` — 1,523 LOC |
| Third largest | `cli_interface/src/main.rs` — 1,560 LOC |
| Largest module | `windowing/` — 10 source files (~7,900+ LOC) |

### 5.2 Test Infrastructure State

| Metric | Value | Notes |
|---|---|---|
| Total test functions (`#[test]`) | 318 | Distributed across all crates |
| Test execution method | Containerized only (`make test`) | Single-threaded, headless (Xvfb) for GUI tests |
| Test coverage of core_pipeline | ✅ Reasonable | Format negotiation tests (14+), config serialization roundtrips, audio config parsing, benchmark validation |
| Test coverage of windowing | ⚠️ Partial | Tests exist but limited — the custom wgpu rendering path is difficult to test without a real display |
| Test coverage of device_manager | ✅ Good | Registry operations, YAML roundtrip, state persistence, device enumeration |
| Mock capture available | ✅ Yes | `mock_capture.rs` allows testing pipeline logic without hardware |

### 5.3 Known Technical Debt (P0–P3)

| Priority | Item | Source | Impact |
|---|---|---|---|
| **P0** | Hot path contains `.expect()` / `.unwrap()` on potentially-failing FFmpeg operations | Architecture review §1, item #3 | With `panic = "abort"`, corrupted frames produce silent aborts with zero diagnostics. This is a reliability hazard in unattended operation. Story 12.3 attempted to address this but the underlying pattern persists. |
| **P0** | egui shapes never submitted to GPU via proper renderer | Architecture review §1, item #17 + Story 11.0 (partial fix) | Custom wgpu rectangle rendering replaces tessellated text. OSD appears as colored rectangles — no readable text. This is a functional gap, not just cosmetic. |
| **P1** | Hash-based frame dedup breaks on static scenes | Epic 12.4 abandoned | Static/paused video sources produce silent frame drops. No fallback implemented. Affects macro-silicon camera users primarily (who tend to use still content). |
| **P1** | X11 support never validated or delivered | Story 10.1 incomplete | Feature-compiled but untested. Will silently fail or misbehave on any X11 system. ~30% of Linux desktop users may be on X11. |
| **P2** | `spike-wgpu/` not cleaned up | Disposable artifact, no workspace integration | Dead code accumulation. Contains its own Cargo.lock (potentially divergent). Risk of developer confusion about which crate is authoritative. |
| **P2** | IPC architecture documentation still references abandoned UDS pattern | Architecture Decision Document §API & Communication | Future developers reading the architecture will expect a CLI/daemon split that doesn't exist. Document needs updating to reflect single-process reality. |
| **P3** | No CI branch protection on `main` | ci.yml TODO note | Commits can bypass all linting and testing gates. Operational risk only (not code quality). |
| **P3** | A/V drift uncorrected | Epic 10.2 implemented without sync | Audio-video offset is non-deterministic when both are enabled. Not a functional bug (no sync was required), but worth noting as a limitation for Phase 2 planning. |

### 5.4 Areas Requiring Attention

**Highest risk — frame_converter.rs (1,604 LOC):**
This file is the single most complex and fragile component in the entire codebase. It contains:
- Cached swscale context management (stateful conversions across multiple pixel formats)
- YUV plane pooling with raw pointer management
- Conditional logic for NV12, YUYV, RGB24, RGBA output paths
- Multiple `.expect()` calls on FFmpeg operations in the hot path
- Story 12.3 attempted to replace "raw pointers in renderer with safe alternatives" — this file is where those remnants likely live

**Secondary concern — windowing/src/window.rs (1,379 LOC):**
The WindowManager struct is large and handles:
- winit event loop integration (ApplicationHandler trait)
- Crossbeam channel frame reception
- Custom rendering pipeline coordination
- egui input processing
- Telemetry recording
- State persistence callbacks

The file does too many things. A future refactor could split the event handler, renderer coordination, and overlay logic into separate modules.

**Tertiary concern — Audio subsystem coupling:**
Audio support in `core_pipeline/src/audio.rs` (1,523 LOC) adds significant complexity to a crate that should be video-focused. The cpal dependency is feature-gated correctly but the integration pattern (per-device audio config, independent playback thread) creates additional failure modes in an already-complex capture pipeline.

### 5.5 Architecture Integrity Summary

Of 23 architectural decisions evaluated:
- **7 Vindicated** — Modular monorepo, Rust stable, buffer pooling, strict crate decoupling, YAML config, user permissions, error code patterns
- **4 Corrected** — Hybrid threading (crossbeam channels not truly lock-free but acceptable), egui rendering (custom pipeline vs. egui-wgpu planned), CI/CD timeline (delayed by ~7 epics), state management (channels functional despite internal locking)
- **2 Abandoned** — IPC daemon via UDS, structured messaging protocol (JSON/Bincode between processes)
- **2 Failed** — Hybrid error handling (hot path uses unwrap/expect, not controlled panics), egui-wgpu rendering (custom rects instead of tessellation)
- **8 Fully Implemented** — winit+wgpu, contextual UI, container build, telemetry, calendar versioning, schema validation, appimage packaging, standardized errors

---

*Document prepared by Winston, System Architect. Based on review of architecture spec, epics/stories list, sprint status (15/15 stories completed), component strategy, project context rules, and architecture review findings from the May 2026 code review roundtable.*
