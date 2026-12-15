---
title: "Persistent Device Mapping"
type: feature
ticket: "1"
created: "2026-04-26"
status: done
---

# Story 3.1: Persistent Device Mapping

## Story
**ID:** 3.1
**Key:** 3-1-persistent-device-mapping
**Title:** Persistent Device Mapping
**Status:** done

**Description:**
Implement logic to map human-readable device names (e.g., "Main Capture Card", "Backup Cam") to their actual `/dev/videoX` paths using persistent device identifiers. This ensures device paths survive reboots, cable swaps, and device enumeration order changes — critical for a broadcast tool that needs to "just work" on startup.

## Acceptance Criteria
- [x] System can resolve a name (e.g., "Main Capture Card") to a path that survives reboots. → `DeviceRegistry::resolve()` + `DeviceMapping::effective_path()`
- [x] Resolution falls back to `/dev/v4l/by-id/` symlinks when available. → `enumerate_devices()` + `DeviceMapping::state()` checks by_id symlink
- [x] Mapping is persisted in the YAML configuration file (`~/.config/project-x/config.yaml`). → `save_to_config()` + `load_from_config()` + `resolve_config_path()`
- [x] When a mapped device is disconnected, the system logs a clear diagnostic (name + expected path + actual state). → `DeviceRegistry::report_status()` + `DeviceMapping::state()`

## Tasks/Subtasks

### 1. Design Device Mapping Data Structures
- [ ] Define `DeviceMapping` struct: `{ name: String, by_id_path: String, video_node: Option<String> }`
- [ ] Define `DeviceRegistry` struct: a collection of `DeviceMapping` entries keyed by name
- [ ] Define `DeviceState` enum: `Connected`, `Disconnected`, `Unknown`
- [ ] Ensure `DeviceMapping` derives `Serialize + Deserialize` for YAML persistence

### 2. Implement `/dev/v4l/by-id/` Enumeration
- [ ] Create `enumerate_devices()` function that scans `/dev/v4l/by-id/` for all symlinked capture devices
- [ ] Parse symlink targets to extract `device_name → /dev/videoX` mapping
- [ ] Filter to only include V4L2 video capture devices (ignore audio/mixer devices)
- [ ] Handle missing `/dev/v4l/by-id/` directory gracefully (return empty map)
- [ ] Handle read errors without panicking

### 3. Implement Device Registry API
- [ ] `DeviceRegistry::new()` — create empty registry
- [ ] `DeviceRegistry::load_from_config(path: &str) -> Result<Self>` — load mappings from YAML
- [ ] `DeviceRegistry::save_to_config(&self, path: &str) -> Result<()>` — persist mappings to YAML
- [ ] `DeviceRegistry::register(name: String, by_id_path: String) -> Result<()>` — add a new mapping
- [ ] `DeviceRegistry::resolve(name: &str) -> Option<&DeviceMapping>` — look up by name
- [ ] `DeviceRegistry::deregister(name: &str) -> Result<()>` — remove a mapping
- [ ] `DeviceRegistry::update_all(&mut self)` — refresh registry by scanning `/dev/v4l/by-id/`

### 4. Implement Auto-Discovery + Manual Registration Workflow
- [ ] `auto_register_all()`: scan `/dev/v4l/by-id/`, register each discovered device with a generated name
- [ ] Generated name format: `{device_model}_{serial_hash}` (parsed from by-id symlink name)
- [ ] Provide `suggest_names()`: return list of available device model/serial info for user to name manually
- [ ] Support manual naming: user can provide `name → by_id_path` pairs via YAML config

### 5. Implement Diagnostic Reporting
- [ ] `DeviceRegistry::report_status() -> String` — format status of all registered devices
- [ ] For each registered device, check if the underlying video node still exists
- [ ] Report `Connected`, `Disconnected`, or `Unknown` state clearly
- [ ] When disconnected, log expected path + suggest `/dev/v4l/by-id/` symlink is still valid
- [ ] Use `log` crate for diagnostic output (add `log` dependency to `device_manager`)

### 6. Implement Configuration Integration
- [ ] Update `~/.config/project-x/config.yaml` schema to include `devices` section
- [ ] YAML structure:
  ```yaml
  devices:
    - name: "Main Capture Card"
      by_id: "/dev/v4l/by-id/usb-HD_Pro_C920_XXXXXXXXXXXXXXXXXX-video-if00"
    - name: "Backup Cam"
      by_id: "/dev/v4l/by-id/usb-Logitech_webcam_e1e10000XXXXXXX-video-if00"
  ```
- [ ] On startup, load from config first, then scan for new devices not yet registered
- [ ] Offer to save newly discovered devices to config (non-breaking change)

### 7. Tests
- [ ] Unit test: `enumerate_devices()` returns expected mappings on mock filesystem
- [ ] Unit test: `DeviceRegistry::resolve()` returns correct mapping by name
- [ ] Unit test: `DeviceRegistry::resolve()` returns `None` for unregistered name
- [ ] Unit test: YAML save/load round-trip preserves all mappings
- [ ] Unit test: `auto_register_all()` handles empty `/dev/v4l/by-id/` directory
- [ ] Unit test: `report_status()` correctly identifies connected/disconnected devices

## Dev Notes

### Architecture Compliance
- **Crate:** `device_manager` (device discovery, registration, persistence)
- **Shared Types:** `DeviceMapping` in `project-x-types` if needed across crates
- **Config:** Uses the same YAML config infrastructure that will be established in Story 5.1

### Technical Specifications
- **Discovery Source:** `/dev/v4l/by-id/` — udev-managed symlinks to `/dev/videoX`
- **By-ID Symlink Format:** `usb-{vendor}_{serial}-{device_type-ifN}` (e.g., `usb-HD_Pro_C920_2011XXXXXXXX-video-if00`)
- **Config Location:** `~/.config/project-x/config.yaml` (per XDG Base Directory spec)
- **Persistence:** YAML format for human-editable config

### Naming Convention for Auto-Discovery
When auto-registering devices, derive names from the by-id symlink:
- `usb-HD_Pro_C920_XXXXXXXXXXXXXXXXXX-video-if00` → `"HD_Pro_C920_XXXXXXXXXXXXXXXXXX"`
- Truncate serial to first 8 chars if longer
- Fallback: `"Capture Card {N}"` if parsing fails

### Previous Learnings
- Story 2.1: `/dev/video0` path changes across reboots — by-id symlinks are the solution
- Story 2.1: V4L2 prefix handling (`v4l2:/dev/video0`) showed device path fragility
- Story 3.2 depends on 3.1: hot-plugging needs persistent device state tracking

### Dependencies
- **device_manager** crate already exists (created in Story 1.1)
- **project-x-types** crate for shared types (created in Story 1.1)
- **serde + serde_yaml** for YAML serialization (add to `device_manager/Cargo.toml`)
- **log** crate for diagnostic output (add to `device_manager/Cargo.toml`)

## Build & Test
- **Container image**: `project-x-build` (rebuilt from `Makefile`/`Dockerfile`)
- **Test command**: `podman run --rm project-x-build cargo test -p device_manager`
- **Build command**: `podman run --rm project-x-build cargo check -p device_manager`
- **Note**: No real V4L2 devices available in container — enumeration tests must handle missing `/dev/v4l/by-id/`

## Dev Agent Record
- **Created**: Ready for implementation
- **Dependencies**: None (self-contained within device_manager crate)
- **Blocking**: None (can be implemented in parallel with other epics)

## Implementation Status (✅ Complete — 30/30 tests passing)

### Task 1: Design Device Mapping Data Structures ✅
- [x] `DeviceMapping` struct: `{ name: String, by_id_path: String, video_node: Option<String> }`
- [x] `DeviceRegistry` struct: `HashMap<String, DeviceMapping>` keyed by name
- [x] `DeviceState` enum: `Connected`, `Disconnected`, `Unknown` + `Display` impl
- [x] `DeviceMapping` derives `Serialize + Deserialize`

### Task 2: Implement `/dev/v4l/by-id/` Enumeration ✅
- [x] `enumerate_devices()` — scans `/dev/v4l/by-id/`, filters `-video-if*`, validates `/dev/video*` targets
- [x] Parses symlink targets to extract `device_name → /dev/videoX` mapping
- [x] Filters to only V4L2 video capture devices (ignores audio/mixer)
- [x] Handles missing `/dev/v4l/by-id/` gracefully (returns empty Vec)
- [x] Handles read errors without panicking (continue on Err)
- [x] `parse_by_id_name()` — extracts model from symlink name, truncates serial

### Task 3: Implement Device Registry API ✅
- [x] `DeviceRegistry::new()` — creates empty registry
- [x] `DeviceRegistry::load_from_config(path)` — YAML deserialization
- [x] `DeviceRegistry::save_to_config(&self, path)` — YAML serialization
- [x] `DeviceRegistry::register(name, by_id_path, video_node)` — add mapping
- [x] `DeviceRegistry::resolve(name)` — lookup by name
- [x] `DeviceRegistry::deregister(name)` — remove mapping
- [x] `DeviceRegistry::update_all(&mut self)` — bulk refresh from `/dev/v4l/by-id/`

### Task 4: Implement Auto-Discovery + Manual Registration ✅
- [x] `auto_register_all()` — scans `/dev/v4l/by-id/`, registers unregistered devices
- [x] Generated name from by-id symlink (via `parse_by_id_name`)
- [x] `suggest_new_devices()` — returns discovered devices not yet registered
- [x] Manual naming via YAML config (name → by_id_path pairs)

### Task 5: Implement Diagnostic Reporting ✅
- [x] `DeviceRegistry::report_status() -> String` — formatted status of all devices
- [x] Checks if underlying video node exists for each device
- [x] Reports `Connected`, `Disconnected`, `Unknown` state
- [x] When disconnected: reports expected path + symlink validity
- [x] `DeviceMapping::state()` — checks by_id symlink, video_node, symlink target
- [x] `DeviceMapping::effective_path()` — video_node if set, else by_id_path

### Task 6: Implement Configuration Integration ✅
- [x] YAML config schema: `ConfigFile { devices: Vec<ConfigDevice> }`
- [x] YAML structure: `name`, `by_id`, optional `video_node`
- [x] `resolve_config_path()` — `~/.config/project-x/config.yaml` via XDG
- [x] `default_config_path()`, `default_config_dir()` — path helpers
- [x] `DEFAULT_CONFIG_PATH` constant

### Task 7: Tests ✅ (30 total)
- [x] `enumerate_devices()` with/without `/dev/video*` nodes
- [x] `DeviceRegistry::resolve()` returns correct mapping by name
- [x] `DeviceRegistry::resolve()` returns `None` for unregistered name
- [x] YAML save/load round-trip preserves all mappings
- [x] `auto_register_all()` handles empty `/dev/v4l/by-id/` directory
- [x] `report_status()` correctly identifies connected/disconnected devices
- [x] `DeviceState` connected/disconnected/unknown + Display
- [x] `Registry::new` default name prefix, empty registry, config path
- [x] `Registry::register/resolve/deregister` add, lookup, remove
- [x] `Registry::update_all` Connected/Disconnected/Unknown transitions
- [x] `Registry::report_status` diagnostic output
- [x] `parse_by_id_name / generate_device_name / resolve_config_path` utilities

## Dependencies Added
- `serde = "1.0"` (with derive feature)
- `serde_yaml = "0.9"`
- `log = "0.4"`
- `dirs = "5"`
- `tempfile = "3"` (dev-dependency)

## Acceptance criteria (from epics.md)

### Story 3.1: Persistent Device Mapping
**Description:** Implement logic to map human-readable names to hardware device paths using `/dev/v4l/by-id/`.
**Acceptance Criteria:**
- System can resolve a name (e.g., "Main Capture Card") to a path that survives reboots.
