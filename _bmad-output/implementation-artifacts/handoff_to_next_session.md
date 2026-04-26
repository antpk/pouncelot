# Handoff Note: Story 3.2 — Hot-Plugging Resilience

## Current Status
- **Active Story**: 3.2 — Hot-Plugging Resilience ✅ **COMPLETE** (48 tests in device_manager)
- **Completed Stories**:
  - 2.1 — V4L2/FFmpeg Integration (complete, real hardware verified)
  - 2.3 — Latency Benchmarking & Telemetry (41 tests passing, feature gates wired)
  - 3.1 — Persistent Device Mapping (30 unit tests passing, YAML round-trip verified)
  - 3.2 — Hot-Plugging Resilience (48 tests in device_manager, 18 new + 30 existing)
- **Sprint Plan**: `in-progress` (3.1 + 3.2 complete)
- **Sprint Plan file**: `_bmad-output/sprint-plan.md`
- **Epics & Stories**: `_bmad-output/epics-and-stories.md`

## Dockerfile (Current State)
- **Base**: `FROM rust:1.95-slim-bookworm`
- **Build**: `make build` → `podman build -t project-x-build .`
- **Test**: `make test` → `podman run --rm project-x-build cargo test`
- **Next**: Story 3.2 complete, next story is 4.1 (Windowing & Decorationless Mode)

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
