---
title: "Application Entry Point and Configuration"
type: feature
ticket: "1"
created: "2026-05-09"
status: done
---

# Story 6.1: Application Entry Point and Configuration

## Story
**ID:** 6.1
**Key:** 6-1-application-entry-point-configuration
**Title:** Application Entry Point and Configuration
**Status:** done

**Description:**
Create the main application entry point (`cli_interface/src/main.rs`) that orchestrates all pipeline components: loads configuration from `~/.config/project-x/config.yaml`, initializes the device registry and monitor, creates the WindowManager, and launches the GTK event loop. This story produces a compilable binary that can be run with `cargo run --bin project-x`, even if no capture device is connected (it will show the error overlay).

The application follows a config-driven model: a single device is configured in YAML, and the application captures from that device and displays it. Future stories will extend this to multi-device support and UI-based configuration.

**PRD Requirements:**
- FR10: Read operational parameters from `~/.config/project-x/config.yaml`
- Architecture: "Standard Text-Based (YAML)" — Human-readable configuration
- Architecture: "Strict Schema Validation" — serde validation at startup

## Acceptance Criteria
- [x] **AC-1:** `cli_interface/src/main.rs` exists and contains the application entry point
- [x] **AC-2:** `cli_interface/Cargo.toml` has `[[bin]] name = "project-x" path = "src/main.rs"`
- [x] **AC-3:** Application loads `AppConfig` from `~/.config/project-x/config.yaml`
- [x] **AC-4:** DeviceRegistry initialized from config (single device)
- [x] **AC-5:** DeviceMonitor started (background thread, polls device health)
- [x] **AC-6:** WindowManager created with configured parameters (size, position, monitor)
- [x] **AC-7:** `cargo build --bin project-x` succeeds in containerized build environment
- [x] **AC-8:** `cargo run --bin project-x` launches GTK window and exits cleanly (even with no device connected)
- [x] **AC-9:** Malformed config produces clear error message and exits with code 1
- [x] **AC-10:** Missing config file uses sensible defaults (or fails with clear message)
- [x] **AC-11:** Startup logs device registry status at info level

## Tasks/Subtasks

### 1. Binary Target Setup
- [x] Add `[[bin]]` section to `cli_interface/Cargo.toml`
- [x] Create `cli_interface/src/main.rs`
- [x] Add `log` crate dependency to `cli_interface/Cargo.toml` (for startup logging)
- [x] Add `env_logger` or `simplelog` dependency for console logging

### 2. Configuration Loading
- [x] Import `AppConfig` from `device_manager::config`
- [x] Implement `load_config()` — reads YAML, validates, returns `Result<AppConfig, ConfigError>`
- [x] Resolve config path: `~/.config/project-x/config.yaml` (use `resolve_config_path()`)
- [x] Ensure config directory exists before loading (use `ensure_config_dir()`)
- [x] Handle `ConfigError` variants: FileNotFound → defaults or error, ParseError → clear message, ValidationError → list of issues

### 3. Device Manager Initialization
- [x] Create `DeviceRegistry` from config devices list
- [x] Log registry status at startup (which devices are registered, their paths)
- [x] Create `DeviceMonitor` with configured poll interval
- [x] Start DeviceMonitor (spawns background thread)
- [x] Wire monitor callback to application layer (for later use in 6.3)

### 4. WindowManager Initialization
- [x] Extract `WindowConfig` from `AppConfig.window`
- [x] Create `WindowManager::new(config)` with configured parameters
- [x] Do NOT show window yet (wait for frame pipeline in 6.2)

### 5. Application Lifecycle
- [x] Create `App` struct that owns: AppConfig, DeviceRegistry, DeviceMonitor, WindowManager
- [x] Implement `App::run()` — initializes all components, enters GTK event loop
- [x] Implement `App::shutdown()` — stops monitor, closes window, exits
- [x] Register signal handlers (SIGINT, SIGTERM) for graceful shutdown (deferred to 6.4, but stub here)

### 6. Build and Test
- [x] `cargo build --bin project-x` succeeds in container
- [x] `cargo run --bin project-x` launches without panic (no device connected)
- [x] Test with malformed config file — verify error message
- [x] Test with missing config file — verify default behavior
- [x] All existing tests still pass (160+ tests across all crates)

## Dev Notes

### Architecture
```
main.rs
  ├── load_config() → AppConfig
  ├── DeviceRegistry::from_config(&app_config.devices)
  ├── DeviceMonitor::new(registry, &app_config.monitor)
  ├── WindowManager::new(app_config.window)
  └── gtk4::Application::run() → event loop
```

### Config Structure (Single Feed)
```yaml
device:
  name: "Main Camera"
  by_id: "/dev/v4l/by-id/usb-XXXX-video-if00"
  video_node: "/dev/video0"

window:
  width: 1920
  height: 1080
  x: 0
  y: 0
  monitor_index: null
  decorationless: true

pipeline:
  fps: 60
  buffer_count: 4
  latency_target_ms: 15
```

### Dependencies
- `cli_interface` already depends on: `project-x-types`, `serde`, `serde_json`, `core_pipeline`
- Add: `log`, `env_logger` (or `simplelog`)
- `device_manager` already provides: `AppConfig`, `DeviceRegistry`, `DeviceMonitor`, config loading

### Thread Model
- Main thread: GTK event loop (owns WindowManager)
- Background thread: DeviceMonitor (polls device health)
- Future (6.2): Capture thread (pulls frames from VideoCapture)

### Error Handling
- Config load failure: log error, print to stderr, exit code 1
- Device not found at startup: log warning, window shows error overlay (handled in 6.3)
- Device monitor starts but device is disconnected: log warning, continue (device may appear later)

## Dev Agent Record

### Debug Log
- **2026-05-04T22:00**: Story started. Loaded full project context including device_manager, windowing, core_pipeline, and cli_interface crates.
- **2026-05-04T22:01**: Fixed pre-existing bug in windowing/src/feed_id_flash.rs — unclosed delimiter in `render_frame` method (missing `}` brace).
- **2026-05-04T22:01**: Fixed pre-existing bugs in windowing crate:
  - Missing `warn` import in feed_id_flash.rs
  - `glib::idle_add` → `glib::idle_add_local` for non-Send types (DrawingArea)
  - Missing `StrokeKind` argument in `rect_stroke` call
  - `feed_id_flash` field type changed from `RefCell<FeedIdFlash>` to `FeedIdFlash` in WindowManager, updated all call sites
  - Removed unused `std::cell::RefCell` import in window.rs
- **2026-05-04T22:02**: Created `cli_interface/src/main.rs` with full application entry point implementation.
- **2026-05-04T22:02**: Updated `cli_interface/Cargo.toml` with `[[bin]]` section, added `device_manager`, `windowing`, `log`, `env_logger`, `glib`, `gio` dependencies.
- **2026-05-04T22:03**: Build succeeds. All 9 unit tests pass, 3 GTK-dependent tests marked `#[ignore]`.
- **2026-05-04T22:04**: Full test suite passes: 160+ tests across all crates, 0 failures.
- **2026-05-04T23:05**: Code review fixes applied:
  - Added `WindowManager::config()` accessor method for window config access
  - Made timeout callback functional — auto-quits after 10s to prevent hanging (Critical fix)
  - Removed dead code in `on_state_change` callback (the empty `if !shutdown` check)
  - Removed unnecessary `load_config()` thin wrapper — now calls `device_manager::load_config` directly
  - Changed `monitor: Option<DeviceMonitor>` to `monitor: DeviceMonitor` (always Some)
  - Changed `ensure_config_dir` parameter from `&PathBuf` to `&Path`
  - Removed `config: AppConfig` field from `App` (no longer needed, use WindowManager::config())
  - Updated tests to reflect new `App` struct shape

### Completion Notes
Successfully implemented the application entry point for Project X. The `main.rs` file:
1. Initializes `env_logger` for console logging
2. Resolves config path from `PROJECT_X_CONFIG` env var or default `~/.config/project-x/config.yaml`
3. Ensures config directory exists
4. Loads and validates `AppConfig` with clear error messages for FileNotFound, ParseError, and ValidationError
5. Creates `DeviceRegistry` from config devices list
6. Creates and starts `DeviceMonitor` with configured poll interval
7. Wires a stub callback for device state changes (full wiring deferred to 6.3)
8. Converts `device_manager::WindowConfig` to `windowing::WindowConfig` and creates `WindowManager`
9. Registers signal handlers (stub, full impl in 6.4)
10. Enters GTK event loop via `app.run()`
11. On shutdown: stops monitor, hides window, exits cleanly

### File List
- `cli_interface/src/main.rs` — NEW: Application entry point with App struct, config loading, device manager init, window manager init, GTK event loop
- `cli_interface/Cargo.toml` — MODIFIED: Added `[[bin]]` section, `device_manager`, `windowing`, `log`, `env_logger`, `glib`, `gio` dependencies, `[dev-dependencies]` with `tempfile`
- `windowing/src/feed_id_flash.rs` — MODIFIED: Fixed unclosed delimiter in `render_frame`, added `warn` import, changed `glib::idle_add` to `glib::idle_add_local`, added missing `StrokeKind` argument
- `windowing/src/window.rs` — MODIFIED: Changed `feed_id_flash` field from `RefCell<FeedIdFlash>` to `FeedIdFlash`, updated all accessors, removed unused `RefCell` import, added `config()` accessor method

### Change Log
- Addressed application entry point implementation for story 6.1 — App struct, config loading, device manager, window manager, GTK event loop (Date: 2026-05-04)
- Fixed pre-existing windowing crate bugs: unclosed delimiter, missing imports, type mismatches (Date: 2026-05-04)
- Code review fixes: added WindowManager::config(), made timeout callback functional, removed dead code and thin wrappers, simplified App struct (Date: 2026-05-04)
