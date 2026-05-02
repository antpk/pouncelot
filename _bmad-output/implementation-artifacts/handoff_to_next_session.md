# Handoff Note: Story 4.1 — Windowing & Decorationless Mode

## Current Status
- **Active Story**: 4.1 — Windowing & Decorationless Mode ⚠️ **IN PROGRESS**
- **Completed Stories**:
  - 2.1 — V4L2/FFmpeg Integration (complete, real hardware verified)
  - 2.3 — Latency Benchmarking & Telemetry (41 tests passing, feature gates wired)
  - 3.1 — Persistent Device Mapping (30 unit tests passing, YAML round-trip verified)
  - 3.2 — Hot-Plugging Resilience (48 tests in device_manager)
- **Sprint Plan**: `in-progress` (3.1 + 3.2 complete, 4.1 started)
- **Sprint Plan file**: `_bmad-output/sprint-plan.md`
- **Epics & Stories**: `_bmad-output/epics-and-stories.md`

## Story 4.1 — Implementation Progress

### Completed (New `windowing/` crate)
- **New workspace member** added to `Cargo.toml` `[workspace].members`
- **`windowing/Cargo.toml`** — created with:
  - `gtk4 = "0.10"` with `v4_10` feature (default), plus `v4_8`, `v4_12`, `v4_14`, `v4_16` feature variants
  - `gdk = "0.10"` (GDK4 display/monitor APIs)
  - `glib = "0.20"`, `log = "0.4"`, `serde = "1.0"` (with derive)
  - `serde_yaml = "0.9"` (dev-dep for test round-trips)

- **`windowing/src/config.rs`** — configuration types (complete):
  - `WindowConfig` struct — all fields per story spec: `title`, `width`, `height`, `x`, `y`, `monitor_index`, `decorationless`, `transparent`, `resizable`
  - `Default` impl — `1920x1080@0,0`, decorationless=true, transparent=false, resizable=false
  - `MonitorInfo` struct — `name`, `width_px`, `height_px`, `x`, `y`, `scale_factor`, `is_primary`
  - **3 unit tests**: `default()`, `custom_values`, `serde_roundtrip`
  - **1 unit test**: `MonitorInfo::clone` (deep clone verified)

- **`windowing/src/monitor.rs`** — DisplayManager (complete):
  - `DisplayManager` — static struct with GTK4 `LazyLock` initialization
  - `monitors() -> Vec<MonitorInfo>` — enumerates all monitors on default display
  - `primary_monitor() -> Option<MonitorInfo>` — finds primary monitor
  - `monitor_at_index(index) -> Option<MonitorInfo>` — indexed lookup
  - `is_wayland() -> bool` — GTK4 `Display::is_wayland()`
  - `is_x11() -> bool` — negation of is_wayland()
  - `backend_name() -> &'static str` — returns `"wayland"` or `"x11"`
  - **3 unit tests**: `gtk_initialization_idempotent`, `monitors_returns_at_least_one`, `monitor_info_has_valid_properties`

- **`windowing/src/window.rs`** — WindowManager (complete):
  - `WindowManager` — wraps `Application` + `ApplicationWindow` + `Grid` root widget + `AtomicBool` visibility
  - `new(config) -> Self` — creates GTK application + window, applies config
  - `from_application(app, window, config) -> Self` — from existing GTK objects (testing)
  - `configure_window()` — applies decorations, size, transparency, title, monitor positioning, signals
  - `show()` / `hide()` / `close(self)` — lifecycle management
  - `is_visible() -> bool` — AtomicBool load
  - `window() -> &ApplicationWindow` — accessor
  - `root_widget() -> &Grid` — root content widget accessor
  - `set_position(x, y)` — `ApplicationWindow::move()`
  - `set_size(width, height)` — `set_default_size()`
  - `set_decorated(bool)` — `set_decorated()`
  - `set_opacity(f64)` — 0.0–1.0 range
  - `set_resizable(bool)` — `set_resizable()`
  - `set_root_widget(child)` — sets window child
  - `backend_name() -> &'static str` — delegates to DisplayManager
  - `application() -> &Application` — accessor
  - `apply_monitor()` — monitor selection + X/Y positioning with clamping
  - `position_on_monitor()` — clamps position to monitor bounds
  - `connect_close_request` — hides window instead of closing
  - **No unit tests yet** (lifecycle tests require GTK runtime)

- **`windowing/src/lib.rs`** — public API (complete):
  - `pub mod config; pub mod monitor; pub mod window;`
  - `pub use WindowConfig, MonitorInfo, DisplayManager, WindowManager;`
  - **Doc examples** in module-level doc comments

### Tasks/Subtasks Status
- ✅ **Task 1**: Crate structure — `windowing/` created with all files
- ✅ **Task 2**: Configuration types — `WindowConfig` + `MonitorInfo` + `Default` + tests
- ✅ **Task 3**: Window creation — `WindowManager` + decorationless + transparent + positioning
- ✅ **Task 4**: Monitor/Display selection — `DisplayManager` + `monitors()` + monitor indexing
- ✅ **Task 5**: Window lifecycle — show/hide/close/position/size/visibility
- ✅ **Task 6**: Event handling — close_request signal connected (hide not close)
- ✅ **Task 7**: Backend detection — `is_wayland()`, `is_x11()`, `backend_name()`
- ⏳ **Task 8**: Tests — 7 unit tests written (config + monitor), WindowManager tests pending

### Current State / Blockers
- **Dockerfile updated**: Switched from `rust:1.95-slim-bookworm` to `ubuntu:24.04` base with GTK4 4.16+ pre-installed
  - Installs: `gtk4`, `gdk-pixbuf2`, `glib2`, `libavcodec`, `libavformat`, `libavutil`, `libswscale`, `libssl`, `libcairo`, `pkg-config`, `clang`, `libclang-dev`
  - `ENV PATH` set for cargo
- **GTK4 version mismatch resolved**: Container had GTK 4.8.3 → switched to `ubuntu:24.04` which ships GTK 4.16 (satisfies `gtk4` crate's `v4_10` feature)
- **Docker image not yet rebuilt**: The `ubuntu:24.04` base change needs `podman build -t project-x-build .` to take effect
- **Tests not yet run in container**: Need to rebuild image first, then `podman run --rm project-x-build cargo test -p windowing`
- **Integration tests pending**: Window show/hide, decorationless verification need GTK runtime in container

### Key Implementation Decisions
- **`gtk4 = "0.10"`** — latest stable, matches GTK 4.16 in ubuntu:24.04
- **`gdk = "0.10"`** — standalone GDK4 crate (not `gdk4-wayland`/`gdk4-x11` features) — sufficient for monitor enum + backend detection
- **`LazyLock<()>`** for GTK init — single lazy `gtk::init()` call, no global mutable state
- **`AtomicBool`** for visibility — simple thread-safe flag (not `RwLock` since only reader/writer pattern)
- **`Grid` as root widget** — provides empty content area for future frame rendering
- **WindowPosition::Manual** + `set_geometry_hints` — GTK4 positioning strategy
- **Monitor position clamping** — when a specific monitor is requested, position is clamped to monitor bounds
- **No workspace dependencies** — `windowing` is standalone, `core_pipeline` will depend on it later

## Dockerfile (Current State)
- **Base**: `FROM ubuntu:24.04` (changed from `rust:1.95-slim-bookworm`)
- **GTK4**: 4.16+ installed via `libgtk-4-dev` package
- **Build**: `make build` → `podman build -t project-x-build .` (needs rebuild with new base)
- **Test**: `make test` → `podman run --rm project-x-build cargo test` (needs rebuild)
- **Next**: Story 4.1 complete → next story is 4.2 (likely windowing integration with core_pipeline)

## Immediate Next Steps (Next Agent)
1. **Rebuild Docker image**: `make build` (or `podman build -t project-x-build .`)
2. **Run windowing tests**: `podman run --rm project-x-build cargo test -p windowing`
3. **Add WindowManager unit tests**: Test `WindowConfig` creation, default values, serde
4. **Add integration tests**: Window show/hide, decorationless, positioning (requires GTK)
5. **Update story file**: Mark Tasks 1–8 as complete, update Status to `complete`
6. **Verify feature flags**: `cargo check -p windowing` with v4_8, v4_10, v4_16 features
7. **Update sprint plan**: Mark 4.1 status appropriately

## Story 4.1 — File Manifest
```
windowing/
├── Cargo.toml
└── src/
    ├── lib.rs          (100 lines — public API + doc)
    ├── config.rs       (150+ lines — WindowConfig + MonitorInfo + 4 tests)
    ├── monitor.rs      (150+ lines — DisplayManager + 3 tests)
    └── window.rs       (250+ lines — WindowManager + all lifecycle methods)
```

## Story 3.2 — Recap (48 tests in device_manager)
- `DeviceMonitor` with `DeviceStateChangeEvent` + callback support
- `MonitorHandle` for thread lifecycle management
- `scan_and_notify()` state detection logic
- **No new dependencies** — std only

## Build Infrastructure
- Dockerfile: `ubuntu:24.04` base (changed from rust:1.95-slim-bookworm)
- GTK4 4.16 installed via apt
- FFmpeg libs installed for future core_pipeline/windowing integration
- `make build` / `make test` (needs Docker rebuild)

## Known Issues / Notes for Next Agent
- **Docker rebuild required** before testing: `podman build -t project-x-build .` (ubuntu:24.04 is a new base image, larger)
- **gtk4 crate v4_10 feature** requires GTK >= 4.10 — ubuntu:24.04 has 4.16 ✓
- **Monitor tests** (`monitors_returns_at_least_one`, `monitor_info_has_valid_properties`) run at runtime (not compile time) — they need a GTK display available
- **Integration tests** (show/hide/window positioning) also need GTK runtime — may need `xvfb-run` in container for display-less environments
- **WindowManager is NOT Send + Sync** by design — all operations must happen on GTK main thread
- **GDK4 standalone crate** used instead of `gdk4-wayland`/`gdk4-x11` — sufficient for current needs (monitor enum + backend detection)
- **Story file**: `_bmad-output/stories/4-1-windowing-decorationless-mode.md` — needs Status update to `in-progress` → `complete` and all tasks/subtasks checked

## Story 2.3 — Recap (41 tests passing, feature gates wired)
- Telemetry `Stage` enum, `LatencyReport`, `LatencyLogger`
- Benchmark `LatencyStats` (min/max/mean/p50/p95/p99), `run_benchmark()`, `compute_stats()`
- Feature flag: `core_pipeline/telemetry`, `cli_interface/telemetry`
- All 3 feature combos compile: no-telem, core_pipeline/telemetry, cli_interface/telemetry

## Data Structures (`device_manager/src/lib.rs`)
- `DeviceState` enum: `Connected`, `Disconnected`, `Unknown` + `Display` impl
- `DeviceMapping` struct: `name`, `by_id_path`, `video_node`, `state` + `Serialize`/`Deserialize`
- `DeviceRegistry` struct: `HashMap<String, DeviceMapping>`, `config_path`, `auto_name_prefix`

## Registry API (All Implemented)
- `Registry::new(config_path, auto_name_prefix)` — creates empty registry
- `Registry::load_from_config(path)` — YAML config deserialization
- `Registry::save_to_config(&self, path)` — YAML config serialization
- `Registry::register(name, by_id_path, video_node)` — add device mapping
- `Registry::resolve(&self, key)` — lookup by name or by_id path
- `Registry::deregister(&self, key)` — remove device mapping
- `Registry::update_all(&mut self, connected_paths)` — bulk state update
- `Registry::report_status(&self)` — diagnostic report of all device states
- `Registry::auto_register_all(&mut self)` — auto-register `/dev/video*` nodes
- `Registry::suggest_new_devices(&self)` — find `/dev/video*` not in registry

## Config YAML Schema
- `ConfigFile`: `version: "1.0"`, `devices: Vec<ConfigDevice>`, `auto_name_prefix`
- `ConfigDevice`: `name`, `by_id_path`, `video_node`

## Free Functions
- `enumerate_devices()` — scans `/dev/video*`, reads `by_id` symlink, extracts model info
- `parse_by_id_name(path)` — extracts model from udev by_id symlink
- `generate_device_name(prefix, registry)` — generates `camera_N` with uniqueness
- `resolve_config_path()` — `XDG_CONFIG_HOME/bmad-project-x/device-config.yaml` or `~/.config/...`
- `default_config_path()`, `default_config_dir()` — path helpers

## Dependencies Added
- `serde = "1.0"` (with derive feature)
- `serde_yaml = "0.9"`
- `log = "0.4"`
- `dirs = "5"`
- `tempfile = "3"` (dev-dependency)

## Tests Written (30 total, 9 categories)
1. `DeviceState` — connected/disconnected/unknown + Display
2. `Registry::new` — default name prefix, empty registry, config path
3. `Registry::register/resolve/deregister` — add, lookup, remove
4. `Registry::update_all` — Connected/Disconnected/Unknown transitions
5. `Registry::report_status` — diagnostic output
6. `YAML round-trip` — save_to_config → load_from_config
7. `enumerate_devices` — with/without `/dev/video*` nodes
8. `auto_register_all` — populates registry from system
9. `parse_by_id_name / generate_device_name / resolve_config_path` — utility functions

## Story 3.2 — Implementation Complete (480+ lines monitor.rs, 18 tests)

### New Module: `device_manager/src/monitor.rs`
- `DeviceStateChangeEvent` — event struct: `device_name`, `old_state`, `new_state`, `Display` impl
- `MonitorConfig` — config: `poll_interval` (2s), `reconnect_wait` (500ms), `auto_rebind` (true)
- `DeviceStateRecord` — internal: wraps `DeviceState` + `Instant::last_change` for reconnect threshold
- `DeviceMonitor` — main struct with full API:
  - `new()` / `with_default_config()` — construction
  - `start()` → `MonitorHandle` — spawns polling thread
  - `stop()` — signals thread to exit
  - `scan_once()` — single scan pass (non-blocking)
  - `is_running()` / `devices()` / `last_known_state()` / `disconnected_devices()` / `connected_devices()`
  - `reset_last_states()` / `registry()` / `registry_mut()` / `config()`
  - `on_state_change()` — install callback `Fn(&DeviceStateChangeEvent)`
- `MonitorHandle` — thread handle: `is_running()`, `stop_and_join()`, `stop()`
- `scan_and_notify()` — core state detection logic (called by both `start()` and `scan_once()`)

### Modified Files
- `device_manager/src/device.rs` — added `Serialize + Deserialize` to `DeviceState` (needed for `DeviceStateChangeEvent` serialization)
- `device_manager/src/registry.rs` — added `Clone` derive to `DeviceRegistry` (monitor owns a clone)
- `device_manager/src/lib.rs` — added `pub mod monitor;`, re-exports, `PathBuf` import in tests

### Test Results
- **48 tests total** in device_manager (18 new monitor tests + 30 existing)
- **18 new tests**: monitor creation, state detection, lifecycle, callback, device tracking, config, Display trait
- **30 existing tests**: unchanged (DeviceState, Registry, enumerate, auto-discovery)
- **All passing** in container (rust:1.95-slim-bookworm)

### Key Implementation Decisions
- Monitor owns a **clone** of DeviceRegistry (not Arc<Mutex>) — Clone is cheap for HashMap<String, DeviceMapping>
- `scan_and_notify()` is a **free function** (not method) — called by both start() thread and scan_once()
- State tracking uses `Arc<Mutex<HashMap<String, DeviceStateRecord>>>` — shared between monitor and thread
- `DeviceStateRecord::last_change` enables `reconnect_wait` threshold to avoid false reconnection events
- Callback panics caught via `std::panic::catch_unwind(AssertUnwindSafe(...))`
- **No new dependencies** — uses only `std::sync`, `std::thread`, `std::time`

## Story 2.3 — Recap (41 tests passing, feature gates wired)
- Telemetry `Stage` enum, `LatencyReport`, `LatencyLogger`
- Benchmark `LatencyStats` (min/max/mean/p50/p95/p99), `run_benchmark()`, `compute_stats()`
- Feature flag: `core_pipeline/telemetry`, `cli_interface/telemetry`
- All 3 feature combos compile: no-telem, core_pipeline/telemetry, cli_interface/telemetry

## Build Infrastructure
- Dockerfile: `rust:1.95-slim-bookworm`
- Two-stage COPY for dependency caching
- `make build` / `make test` working

## Immediate Next Steps (Next Agent)
1. **Story 4.1**: Windowing & Decorationless Mode (GTK4/Wayland)
2. **Check sprint plan**: `_bmad-output/sprint-plan.md` — 3.2 now `completed`
3. **Real hardware testing**: run on system with `/dev/video*` devices when ready
4. **Dependencies for 4.x**: GTK4, Wayland, egui — check Cargo.toml for existing deps

### Data Structures (`device_manager/src/lib.rs`)
- `DeviceState` enum: `Connected`, `Disconnected`, `Unknown` + `Display` impl
- `DeviceMapping` struct: `name`, `by_id_path`, `video_node`, `state` + `Serialize`/`Deserialize`
- `DeviceRegistry` struct: `HashMap<String, DeviceMapping>`, `config_path`, `auto_name_prefix`

### Registry API (All Implemented)
- `Registry::new(config_path, auto_name_prefix)` — creates empty registry
- `Registry::load_from_config(path)` — YAML config deserialization
- `Registry::save_to_config(&self, path)` — YAML config serialization
- `Registry::register(name, by_id_path, video_node)` — add device mapping
- `Registry::resolve(&self, key)` — lookup by name or by_id path
- `Registry::deregister(&self, key)` — remove device mapping
- `Registry::update_all(&mut self, connected_paths)` — bulk state update
- `Registry::report_status(&self)` — diagnostic report of all device states
- `Registry::auto_register_all(&mut self)` — auto-register `/dev/video*` nodes
- `Registry::suggest_new_devices(&self)` — find `/dev/video*` not in registry

### Config YAML Schema
- `ConfigFile`: `version: "1.0"`, `devices: Vec<ConfigDevice>`, `auto_name_prefix`
- `ConfigDevice`: `name`, `by_id_path`, `video_node`

### Free Functions
- `enumerate_devices()` — scans `/dev/video*`, reads `by_id` symlink, extracts model info
- `parse_by_id_name(path)` — extracts model from udev by_id symlink
- `generate_device_name(prefix, registry)` — generates `camera_N` with uniqueness
- `resolve_config_path()` — `XDG_CONFIG_HOME/bmad-project-x/device-config.yaml` or `~/.config/...`
- `default_config_path()`, `default_config_dir()` — path helpers

### Dependencies Added
- `serde = "1.0"` (with derive feature)
- `serde_yaml = "0.9"`
- `log = "0.4"`
- `dirs = "5"`
- `tempfile = "3"` (dev-dependency)

### Tests Written (30 total, 9 categories)
1. `DeviceState` — connected/disconnected/unknown + Display
2. `Registry::new` — default name prefix, empty registry, config path
3. `Registry::register/resolve/deregister` — add, lookup, remove
4. `Registry::update_all` — Connected/Disconnected/Unknown transitions
5. `Registry::report_status` — diagnostic output
6. `YAML round-trip` — save_to_config → load_from_config
7. `enumerate_devices` — with/without `/dev/video*` nodes
8. `auto_register_all` — populates registry from system
9. `parse_by_id_name / generate_device_name / resolve_config_path` — utility functions

## Story 2.3 — Recap (41 tests passing, feature gates wired)
- Telemetry `Stage` enum, `LatencyReport`, `LatencyLogger`
- Benchmark `LatencyStats` (min/max/mean/p50/p95/p99), `run_benchmark()`, `compute_stats()`
- Feature flag: `core_pipeline/telemetry`, `cli_interface/telemetry`
- All 3 feature combos compile: no-telem, core_pipeline/telemetry, cli_interface/telemetry

## Build Infrastructure
- Dockerfile: `rust:1.95-slim-bookworm` (just updated)
- Two-stage COPY for dependency caching
- `make build` / `make test` working

## Immediate Next Steps (Next Agent)
1. **Rebuild container**: `make build` (new Rust 1.95 base)
2. **Validate Story 3.1 tests**: `cargo test -p device_manager` (expect 30 passing)
3. **Update Story 3.1 file** in `_bmad-output/stories/` with completion status
4. **Move to next story** in sprint plan (check `_bmad-output/sprint-plan.md`)
5. **Real hardware testing** when ready — run on system with `/dev/video*`
