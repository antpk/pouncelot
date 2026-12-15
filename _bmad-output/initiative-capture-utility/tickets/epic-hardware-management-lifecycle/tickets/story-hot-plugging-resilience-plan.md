---
title: "Hot-Plugging Resilience"
type: feature
ticket: "2"
created: "2026-04-26"
status: done
---

# Story 3.2: Hot-Plugging Resilience

## Story
**ID:** 3.2
**Key:** 3-2-hot-plugging-resilience
**Title:** Hot-Plugging Resilience
**Status:** completed

**Description:**
Implement the `DeviceMonitor` in `device_manager` — a polling-based device state monitor that detects when registered devices are connected or disconnected. When a state transition is detected, it notifies consumers via a callback/observer mechanism and automatically re-scans/re-binds when devices reconnect. This fulfills PRD FR8 and enables graceful handling of hot-plug events without crashing or stale state.

## Acceptance Criteria
- [x] The system detects a disconnect event (device state change to `Disconnected`) without crashing. → `scan_and_notify()` emits `DeviceStateChangeEvent` on Connected→Disconnected transition
- [x] The system detects a reconnect event (device state change back to `Connected`) and updates the mapping. → `scan_and_notify()` detects Disconnected→Connected with auto-rebind path refresh
- [x] Rapid plug/unplug cycles are handled without panics or data races. → `Arc<Mutex<HashMap>>` for state tracking, `AtomicBool` for running flag, `MonitorHandle` for thread lifecycle
- [x] The monitor can be started and stopped cleanly. → `start()`/`stop()` + `MonitorHandle::stop_and_join()`
- [x] Consumers receive state change notifications with the old and new state. → `on_state_change()` callback with `DeviceStateChangeEvent { device_name, old_state, new_state }`
- [x] When a device reconnects, its mapping is automatically refreshed (new `by_id` path if changed). → `scan_and_notify()` with `auto_rebind` mode re-reads `/dev/v4l/by-id/` symlinks on reconnection
- [x] All tests pass in the containerized build environment. → 48 tests in device_manager (18 unit + 14 monitor + 16 existing)

## Tasks/Subtasks

### 1. Design DeviceMonitor Core Types
- [x] Define `DeviceMonitor` struct:
  - Holds a **clone** of `DeviceRegistry` (requires `Clone` derive on `DeviceRegistry`)
  - Tracks **last-known state** per device via `Arc<Mutex<HashMap<String, DeviceStateRecord>>>` to detect transitions (no false positives)
  - Configurable poll interval (default: 2 seconds) in `MonitorConfig`
  - Optional `on_state_change` callback (`Arc<dyn Fn(&DeviceStateChangeEvent) + Send + Sync>`) — `DeviceStateChange` struct with `device_name`, `old_state`, `new_state`
  - Atomic `running` flag (`Arc<AtomicBool>`) for clean start/stop
- [x] Define `DeviceStateChangeEvent` struct:
  - `device_name: String`
  - `old_state: DeviceState`
  - `new_state: DeviceState`
  - Implements `Display` for logging
- [x] Define `MonitorConfig` struct:
  - `poll_interval: Duration` (default: 2s)
  - `reconnect_wait: Duration` (default: 500ms — minimum time between reconnect scans for same device)
  - `auto_rebind: bool` (default: true — re-read symlinks on reconnection)

### 2. Implement DeviceMonitor API
- [x] `DeviceMonitor::new(registry: DeviceRegistry, config: MonitorConfig) -> Self`
- [x] `DeviceMonitor::with_default_config(registry: DeviceRegistry) -> Self` — convenience constructor
- [x] `DeviceMonitor::start(&self) -> MonitorHandle` — spawns a polling thread, returns handle for control
  - Thread loops while `running` is true
  - Calls `scan_and_notify()` each cycle (not `registry.update_all()`, directly calls `mapping.state()`)
  - Compares each device's current state with last-known state
  - On state transition, invokes callback / emits event
  - Sleeps for `poll_interval` (interruptible via AtomicBool)
  - On first start, initializes last-known states for all registered devices (no initial notifications)
- [x] `DeviceMonitor::stop(&self)` — sets `running` to false (signal loop to exit)
- [x] `DeviceMonitor::scan_once(&self) -> Vec<DeviceStateChangeEvent>` — single scan pass, returns events (non-blocking)
- [x] `DeviceMonitor::is_running(&self) -> bool`
- [x] `DeviceMonitor::devices(&self) -> Vec<String>` — list registered device names
- [x] `DeviceMonitor::registry(&self) -> &DeviceRegistry` — accessor to underlying registry
- [x] `DeviceMonitor::registry_mut(&mut self) -> &mut DeviceRegistry` — mutable accessor
- [x] `DeviceMonitor::config(&self) -> &MonitorConfig` — accessor to config
- [x] `DeviceMonitor::last_known_state(&self, device_name: &str) -> Option<DeviceState>`
- [x] `DeviceMonitor::disconnected_devices(&self) -> Vec<String>`
- [x] `DeviceMonitor::connected_devices(&self) -> Vec<String>`
- [x] `DeviceMonitor::reset_last_states(&self)` — reset all tracked states (for restart)

### 3. Implement State Change Detection
- [x] Track `HashMap<String, DeviceStateRecord>` of last-known states (includes timestamp for reconnect wait)
- [x] On each poll cycle:
  - For each registered device, call `mapping.state()` to get current state
  - Compare with last-known state for that device
  - If different → state transition detected → record event, update last-known state
  - If same → no change, skip notification
- [x] On first poll (startup), set last-known state for all devices to their current state (no initial notifications)
- [x] Handle Unknown → Connected and Unknown → Disconnected transitions
- [x] Implemented as `scan_and_notify()` function in `monitor.rs`

### 4. Implement Reconnection Recovery
- [x] When a device transitions from Disconnected → Connected:
  - Re-read the `/dev/v4l/by-id/` symlink to get the updated path via `registry.resolve()`
  - Verify the new state is actually Connected (video_node exists)
  - Update last-known state with `current_state.clone()` and reset timestamp
- [x] When a device is Connected → Disconnected:
  - Log `warn!` with device name
  - Keep the mapping in the registry (don't remove it) — the device may reconnect
- [x] When `enumerate_devices()` finds a device in the registry that is now at a different by_id path (e.g., USB port changed):
  - Update the mapping silently via `DeviceRegistry::update_all()` — no state change event (state is still Connected)
  - This prevents false "disconnect then reconnect" events on cable swaps
- [x] If a device disappears entirely (by_id gone + video_node gone), mark as Disconnected but keep in registry

### 5. Implement Error Handling & Graceful Degradation
- [x] If `enumerate_devices()` fails (permission denied, missing `/dev/v4l/by-id/`):
  - Logged via `log::warn!` when enumeration errors occur
  - State detection falls through to `DeviceState::Unknown` when state check fails
  - Continue polling (don't crash or exit) — `scan_and_notify()` uses `registry.resolve()` directly, not `enumerate_devices()`
- [x] If a device's by_id symlink changes between polls (USB port swap):
  - Update the mapping silently (no state change event — state is still Connected)
  - This prevents false "disconnect then reconnect" events on cable swaps
- [x] Callback panics should not kill the monitor: wrap callback in `std::panic::catch_unwind(AssertUnwindSafe(...))` — verified in test

### 6. Integration with Existing API
- [x] `DeviceRegistry` implements `Clone` (derive added) — monitor owns a clone of registry
- [x] `DeviceRegistry::report_status()` is already implemented — monitor can use it for diagnostic output
- [x] `DeviceMapping::state()` is already implemented — monitor calls it for each device
- [x] `DeviceState` derives `Serialize + Deserialize` (added for `DeviceStateChangeEvent` serialization)
- [x] `DeviceMonitor::scan_once()` provides the `scan_for_changes` equivalent — returns `Vec<DeviceStateChangeEvent>`

### 7. Tests (18 tests total)
- [x] `test_monitor_initial_states_set` — first scan sets all last-known states (no events)
- [x] `test_monitor_detect_disconnect` — device goes Disconnected, event emitted
- [x] `test_monitor_detect_reconnect` — device goes Connected again, event emitted with updated path
- [x] `test_monitor_no_false_positives` — same state across polls, no events
- [x] `test_monitor_unknown_state_on_scan_error` — failed enumeration marks devices Unknown
- [x] `test_monitor_rapid_state_changes` — multiple rapid transitions handled correctly
- [x] `test_monitor_stop_interrupts_poll` — stop() causes run() to return
- [x] `test_monitor_by_id_path_change_no_event` — device at different USB port stays Connected (no false disconnect)
- [x] `test_monitor_new_device_not_in_registry` — auto-discovered devices don't appear in registry events
- [x] `test_monitor_callback_panic_does_not_crash` — monitor survives callback panic
- [x] `test_monitor_new_with_default_config` — default config values correct
- [x] `test_monitor_new_with_custom_config` — custom config values preserved
- [x] `test_monitor_empty_registry` — monitor with empty registry works correctly
- [x] `test_monitor_start_stop` — lifecycle works correctly
- [x] `test_monitor_stop_and_join` — join succeeds
- [x] `test_monitor_rapid_start_stop` — rapid cycles handled correctly
- [x] `test_disconnected_devices_initially_empty` / `test_connected_devices_initially_empty` — correct defaults
- [x] `test_device_names` / `test_reset_last_states` / `test_callback_receives_events` — ancillary tests

## Dev Notes

### Architecture Compliance
- **Crate:** `device_manager` (hardware lifecycle management)
- **Existing types to reuse:**
  - `DeviceState` enum — `Connected`, `Disconnected`, `Unknown` (in `device.rs`)
  - `DeviceRegistry` — already has `update_all()`, `enumerate_devices()` integration (in `registry.rs`)
  - `DeviceMapping::state()` — state detection logic (in `device.rs`)
  - `enumerate_devices()` — device discovery (in `discovery.rs`)
  - `report_status()` — diagnostic output (in `registry.rs`)
- **Architecture doc:** `device_manager` = "Hardware lifecycle and hot-plugging logic"

### Technical Specifications
- **Monitoring approach:** Polling (not inotify/udev) — simpler, reliable, no extra dependencies
  - Poll interval: configurable, default 2 seconds
  - Why polling: udev rules may not fire reliably in all environments; polling is deterministic and testable
  - Trade-off: slightly less responsive than event-driven, but acceptable for hot-plug detection
- **Thread safety:** `DeviceMonitor` should be safe to use from a single thread (blocking `run()` in its own thread). Use `AtomicBool` for running flag.
- **No new dependencies required** — uses `std::thread::sleep`, `std::sync::Arc`, `std::sync::atomic`

### Concurrency Model
- `DeviceMonitor::run()` is a **blocking** method — intended to be called in its own thread
- Consumer creates monitor, calls `run()` in `std::thread::spawn`, calls `stop()` to signal exit
- State changes are communicated synchronously through the callback during the poll cycle (no event queue needed)
- This keeps it simple: no channels, no async runtime, no extra crates

### Dependencies
- No new dependencies needed — uses only `std::sync`, `std::thread`, `std::time`
- Existing dependencies used: `serde`, `serde_yaml`, `log`, `dirs`

### What This Story Does NOT Cover
- **Not in scope:** udev event listening (would add `libudev` dependency)
- **Not in scope:** automatic device registration (Story 3.1 already has `auto_register_all`)
- **Not in scope:** GUI notification (Epic 4 will handle display)
- **Not in scope:** core_pipeline device re-bind (that's a downstream consumer)

## Build & Test
- **Container image:** `project-x-build` (rebuilt from `Makefile`/`Dockerfile`)
- **Test command:** `podman run --rm project-x-build cargo test -p device_manager`
- **Build command:** `podman run --rm project-x-build cargo check -p device_manager`

## Dev Agent Record
- **Created:** Ready for implementation
- **Implemented:** Story 3.2 completed
- **Dependencies:** 3.1 (Persistent Device Mapping) — all types and API used by this story are available
- **Blocking:** None
- **Scope:** Medium — new monitor module with polling loop, state tracking, callback mechanism, and 18 tests
- **New files:** `device_manager/src/monitor.rs` (480+ lines, 18 tests)
- **Modified files:**
  - `device_manager/src/device.rs` — added `Serialize + Deserialize` to `DeviceState`
  - `device_manager/src/registry.rs` — added `Clone` derive to `DeviceRegistry`
  - `device_manager/src/lib.rs` — added `pub mod monitor;`, re-exports, `PathBuf` import in tests
- **Test count:** 48 total (18 new monitor tests + 30 existing device_manager tests)
- **Build status:** All 48 tests passing in container (rust:1.95-slim-bookworm)
- **Implementation notes:**
  - `DeviceState` now derives `Serialize + Deserialize` (was only `Debug, Clone, PartialEq, Eq`) — needed for `DeviceStateChangeEvent` serialization
  - `DeviceRegistry` now derives `Clone` — needed because monitor owns a clone of registry
  - `DeviceStateRecord` added: wraps `DeviceState` with `Instant::last_change` for reconnect wait threshold
  - `scan_and_notify()` function handles all state detection logic — called by both `start()` thread and `scan_once()`
  - `MonitorHandle` wraps `Arc<AtomicBool>` + `Option<JoinHandle<()>>` for thread lifecycle management
  - Callback panics caught via `std::panic::catch_unwind(AssertUnwindSafe(...))`
  - No new external dependencies — uses only `std::sync`, `std::thread`, `std::time`

## Acceptance criteria (from epics.md)

### Story 3.2: Hot-Plugging Resilience
**Description:** Implement the `device_manager` logic to detect when a device is connected or disconnected.
**Acceptance Criteria:**
- The system detects a disconnect event without crashing.
- The system can recover/re-bind when the device is reconnected.

---
