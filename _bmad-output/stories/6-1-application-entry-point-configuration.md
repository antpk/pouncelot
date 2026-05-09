# Story 6.1: Application Entry Point and Configuration

## Story
**ID:** 6.1
**Key:** 6-1-application-entry-point-configuration
**Title:** Application Entry Point and Configuration
**Status:** pending

**Description:**
Create the main application entry point (`cli_interface/src/main.rs`) that orchestrates all pipeline components: loads configuration from `~/.config/project-x/config.yaml`, initializes the device registry and monitor, creates the WindowManager, and launches the GTK event loop. This story produces a compilable binary that can be run with `cargo run --bin project-x`, even if no capture device is connected (it will show the error overlay).

The application follows a config-driven model: a single device is configured in YAML, and the application captures from that device and displays it. Future stories will extend this to multi-device support and UI-based configuration.

**PRD Requirements:**
- FR10: Read operational parameters from `~/.config/project-x/config.yaml`
- Architecture: "Standard Text-Based (YAML)" — Human-readable configuration
- Architecture: "Strict Schema Validation" — serde validation at startup

## Acceptance Criteria
- [ ] **AC-1:** `cli_interface/src/main.rs` exists and contains the application entry point
- [ ] **AC-2:** `cli_interface/Cargo.toml` has `[[bin]] name = "project-x" path = "src/main.rs"`
- [ ] **AC-3:** Application loads `AppConfig` from `~/.config/project-x/config.yaml`
- [ ] **AC-4:** DeviceRegistry initialized from config (single device)
- [ ] **AC-5:** DeviceMonitor started (background thread, polls device health)
- [ ] **AC-6:** WindowManager created with configured parameters (size, position, monitor)
- [ ] **AC-7:** `cargo build --bin project-x` succeeds in containerized build environment
- [ ] **AC-8:** `cargo run --bin project-x` launches GTK window and exits cleanly (even with no device connected)
- [ ] **AC-9:** Malformed config produces clear error message and exits with code 1
- [ ] **AC-10:** Missing config file uses sensible defaults (or fails with clear message)
- [ ] **AC-11:** Startup logs device registry status at info level

## Tasks/Subtasks

### 1. Binary Target Setup
- [ ] Add `[[bin]]` section to `cli_interface/Cargo.toml`
- [ ] Create `cli_interface/src/main.rs`
- [ ] Add `log` crate dependency to `cli_interface/Cargo.toml` (for startup logging)
- [ ] Add `env_logger` or `simplelog` dependency for console logging

### 2. Configuration Loading
- [ ] Import `AppConfig` from `device_manager::config`
- [ ] Implement `load_config()` — reads YAML, validates, returns `Result<AppConfig, ConfigError>`
- [ ] Resolve config path: `~/.config/project-x/config.yaml` (use `resolve_config_path()`)
- [ ] Ensure config directory exists before loading (use `ensure_config_dir()`)
- [ ] Handle `ConfigError` variants: FileNotFound → defaults or error, ParseError → clear message, ValidationError → list of issues

### 3. Device Manager Initialization
- [ ] Create `DeviceRegistry` from config devices list
- [ ] Log registry status at startup (which devices are registered, their paths)
- [ ] Create `DeviceMonitor` with configured poll interval
- [ ] Start DeviceMonitor (spawns background thread)
- [ ] Wire monitor callback to application layer (for later use in 6.3)

### 4. WindowManager Initialization
- [ ] Extract `WindowConfig` from `AppConfig.window`
- [ ] Create `WindowManager::new(config)` with configured parameters
- [ ] Do NOT show window yet (wait for frame pipeline in 6.2)

### 5. Application Lifecycle
- [ ] Create `App` struct that owns: AppConfig, DeviceRegistry, DeviceMonitor, WindowManager
- [ ] Implement `App::run()` — initializes all components, enters GTK event loop
- [ ] Implement `App::shutdown()` — stops monitor, closes window, exits
- [ ] Register signal handlers (SIGINT, SIGTERM) for graceful shutdown (deferred to 6.4, but stub here)

### 6. Build and Test
- [ ] `cargo build --bin project-x` succeeds in container
- [ ] `cargo run --bin project-x` launches without panic (no device connected)
- [ ] Test with malformed config file — verify error message
- [ ] Test with missing config file — verify default behavior
- [ ] All existing tests still pass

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
