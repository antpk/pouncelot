---
project_name: 'test2'
user_name: 'Ant'
date: '2026-05-20'
sections_completed:
  ['technology_stack', 'language_specific_rules', 'framework_specific_rules', 'testing_rules', 'code_quality_style_rules', 'development_workflow_rules', 'critical_dont_miss_rules']
existing_patterns_found: 8
status: complete
rule_count: 30
optimized_for_llm: true
---

# Project Context for AI Agents

_This file contains critical rules and patterns that AI agents must follow when implementing code in this project. Focus on unobvious details that agents might otherwise miss._

---

## Technology Stack & Versions

### Language & Runtime
- **Rust 2021 Edition** — workspace resolver `2`
- No explicit `rust-toolchain.toml`; Rust version is pinned by the container base image (`rust:1.95-slim-trixie`)

### Workspace Members (Cargo workspace at project root)
| Crate | Purpose |
|---|---|
| `project-x-types` | Shared type definitions, re-exports FFmpeg types |
| `device_manager` | V4L2 device enumeration, config loading, hot-plug monitoring |
| `core_pipeline` | Video capture → decode → convert → frame pipeline |
| `windowing` | winit + wgpu + egui decorationless windowing layer |
| `cli_interface` | Binary crate (`project-x`), application entry point, wiring of all crates |

### Key Dependencies (with versions)
- **FFmpeg** (`ffmpeg-next 8.1`, `ffmpeg-sys-next 8.1` with `avdevice`) — video capture/decode
- **wgpu 29** — GPU rendering; winit 0.30 (X11 + Wayland features); egui 0.34 overlay
- **serde 1.0 + serde_json 1.0 + serde_yaml_ng 0.10** — YAML + JSON serialization
- **cpal 0.17** (optional `audio` feature) — audio capture/playback
- **crossbeam 0.8** — lock-free channels for frame passing; chrono 0.4.44 — timestamps
- **log 0.4 + env_logger 0.11** — structured logging; glib 0.22 — GLib/V4L2 introspection
- **bytemuck 1**, **futures 0.3**, **dirs 6**

### Release Profile (`[profile.release]`)
`lto = true`, `codegen-units = 1`, `panic = "abort"` (no unwind, no backtraces on panic)

---

## Critical Implementation Rules

### Language-Specific Rules (Rust)
- **No root-level `src/`**: Each crate owns its own `src/lib.rs` (or `src/main.rs`). Always create files under the correct crate's `src/`.
- **New crates require three edits**: Add to root `Cargo.toml` `[workspace] members`, create `{crate}/Cargo.toml`, create `{crate}/src/lib.rs`.
- **No `rust-toolchain.toml`**: Version pinned by Docker image. Never install a different toolchain on host — use `podman run ... cargo +<toolchain>` inside container if needed.
- **`panic = "abort"`**: Avoid panics in hot paths; use `Result` instead. Panics produce no backtrace at runtime.
- **LTO single codegen**: Full builds are slow. Use `make check` for fast iteration, not full builds.

### Framework-Specific Rules

**FFmpeg Video Pipeline:**
- Always use `ffmpeg-next` bindings — never call `ffmpeg` CLI from code.
- `ffmpeg-sys-next` requires the `avdevice` feature for camera capture.
- Frame format negotiation in `core_pipeline` — always check pixel format compatibility before converting.
- Zero-copy buffer strategy: re-use pre-allocated buffers; never allocate per-frame outside the pool.

**wgpu Rendering:**
- wgpu 29 with explicit bind groups and render passes. Bind groups must be cached/pooled (see Story 8-6).
- Single full-screen quad render — no scene graph, no multiple textures per frame.
- Frame conversion (NV12/YUYV/MJPEG → RGB) via FFmpeg swscale; result uploaded to wgpu texture.

**winit Windowing:**
- Decorationless windows (`decorations(false)`). No title bar, no borders.
- Cross-platform: both X11 and Wayland features enabled.
- Event loop drives the frame pipeline — no separate render thread.

**egui Overlay:**
- egui 0.34 renders on top of wgpu swapchain in a separate pass after the frame quad.
- Keep UI minimal and stateless — runs every frame (immediate mode).
- Mouse edge detection is custom logic, not egui's built-in docking/panels.

### Testing Rules
- **Containerized only**: Never run `cargo test` on host. Always use `make test`.
- **Single-threaded tests**: Always `--test-threads=1`. Parallelism is unsafe with shared windowing state.
- **Headless GUI testing**: Tests creating windows require Xvfb (`DISPLAY=:99`). Initialize with `env_logger::init()`.
- **Hardware access**: Use `make dev-test ARGS="test_name"` for real camera tests (`/dev/video0` mount). Never mock hardware.
- **Crate-scoped tests**: `make test-windowing` for windowing-only tests (`cargo test -p windowing`).

### Code Quality & Style Rules
- **No custom rustfmt/clippy configs**: Use default Rust toolchain behavior unless explicitly requested.
- **Flat module structure**: One file per module in `{crate}/src/*.rs`. No nested directories.
- **Logging**: Use `log` crate in libraries. Initialize `env_logger::init()` at `main()`. Never use `println!`/`eprintln!` from library crates.
- **No `.unwrap()` in production**: Use `?` operator or explicit `match`/`if let`.
- **Feature-gate all optional deps**: Code using `cpal` must be behind `#[cfg(feature = "audio")]`. Same for telemetry.

### Development Workflow Rules
- **All tool interaction through Makefile targets**: Never run raw `cargo`, `rustc`, or `podman` commands directly on host.
- **Cargo volumes persist**: `project-x-cargo-registry` and `project-x-cargo-git` survive container restarts. First run downloads deps; subsequent runs are fast.
- **No CI pipeline yet**: Do not assume CI gates exist. The `scripts/ci-build-appimage.sh` is for AppImage builds only, not full CI.
- **AppImage distribution**: `make appimage` → `{project-root}/project-x-*-x86_64.AppImage`. Use `make clean-appimage` separately from build cleanup.
- **Spike crates are disposable**: `spike-wgpu/` is throwaway experimental code — do not depend on it from production crates.

### Critical Don't-Miss Rules

**Anti-Patterns to Avoid:**
- Never run Rust tools directly on host — broken linker sysroot. Always use Makefile targets.
- Never add dependencies to root `Cargo.toml` without creating a workspace member crate.
- Never call `.unwrap()` on FFmpeg operations (device opening, format negotiation, frame decoding) — these must propagate errors with `?`.

**Common Edge Cases:**
- V4L2 device paths in `/dev/v4l/by-id/` may reorder between boots with hot-plugged USB devices. Always use `by_id` symlinks, not raw `/dev/videoN` nodes.
- MJPEG decoding on MacroSilicon cameras needs a fallback — NV12 may not be available. Negotiate format capability first.
- The `audio` feature is optional but enabled by default in `core_pipeline`. Disabling it requires gating all `cpal` imports behind `#[cfg(feature = "audio")]`.

**Performance Gotchas:**
- Frame pipeline runs synchronously on winit event loop — blocking operations (slow decoding, disk I/O) cause dropped frames and UI stutter. Keep hot path non-blocking.
- LTO + single codegen-unit means full release builds are very slow. Use `make check` for iteration; only `--release` for final testing/release.

**Configuration Gotchas:**
- Config changes require application restart — no live reload. Document this for any new config options.
- Missing config fields fall back to defaults silently. Agents must never assume a field exists without checking its default path.

---

## Usage Guidelines

**For AI Agents:**
- Read this file before implementing any code
- Follow ALL rules exactly as documented
- When in doubt, prefer the more restrictive option
- Update this file if new patterns emerge during implementation

**For Humans:**
- Keep this file lean and focused on agent needs
- Update when technology stack changes or new critical patterns emerge
- Review quarterly for outdated rules
- Remove rules that become obvious over time

Last Updated: 2026-05-20
