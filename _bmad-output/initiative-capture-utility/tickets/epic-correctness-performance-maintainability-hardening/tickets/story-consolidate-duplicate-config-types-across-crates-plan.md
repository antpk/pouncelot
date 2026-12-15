---
title: "Consolidate Duplicate Config Types Across Crates"
type: refactor
ticket: "6"
created: "2026-05-24"
status: done
---

# Story 12.6: Consolidate Duplicate Config Types

## Story
**ID:** 12.6
**Key:** 12-6-consolidate-duplicate-config-types
**Title:** Consolidate duplicate config types across crates — reduce maintenance burden
**Status:** ready-for-dev
**Priority:** P3 (Low urgency) — Maintenance concern, not user-facing
**Estimated Effort:** Medium-High (4–8h)
**Dependencies:** None

## Acceptance Criteria
- [ ] Config-related types are defined in a single canonical location (no duplicates)
- [ ] All crates reference the shared config types via re-export or direct import
- [ ] Serialization/deserialization derives (`#[derive(Serialize, Deserialize)]`) are consistent across all locations
- [ ] No breaking changes to existing config file format
- [ ] All tests pass, including any that parse or validate config files

## Description
The roundtable review identified type duplication across crates as a maintenance concern. Config-related types (device settings, window settings, pipeline settings) may be defined in multiple places (`device_manager/src/config.rs`, `core_pipeline/`, `cli_interface/`), making it hard to modify the schema without updating several files.

### Implementation Guidance
1. **Audit existing config types** — Find all config-related structs/enums across the workspace:
   - `device_manager/src/config.rs` — likely has device config structures
   - Any other crates that define config-related types
   
2. **Determine consolidation strategy:**
   
   **Option A: Shared crate** (recommended if many duplicates)
   Create a new crate `project-x-config` in the workspace that owns all config type definitions and re-exports them via the other crates. This is clean but adds workspace complexity.
   
   **Option B: Re-export from one crate** (simpler for few duplicates)
   Keep config types in `device_manager` and re-export them:
   ```rust
   // device_manager/src/config.rs
   pub use self::internal::*;
   
   mod internal {
       #[derive(Serialize, Deserialize)]
       pub struct DeviceConfig { ... }
       #[derive(Serialize, Deserialize)]
       pub struct WindowConfig { ... }
       // etc.
   }
   
   // cli_interface/src/config.rs
   pub use device_manager::config::*;
   ```

3. **Choose the option based on** — how many duplicate types exist and which crates need them. If only 2-3 configs are duplicated, Option B is sufficient. If many types are duplicated or there's a circular dependency between config users, Option A may be worth it.

4. **Update all references** — After consolidation, update all imports across the workspace to use the canonical location.

### Files to Touch (likely)
- `device_manager/src/config.rs` — likely the canonical location for config types
- Any other crate that defines duplicate config types
- `cli_interface/src/` — if it has its own config definitions
- `Cargo.toml` files — if a new shared crate is created

## Tasks/Subtasks

### Task 1: Create project-x-config crate
- [x] 1.1 Create `project-x-config/Cargo.toml`
- [x] 1.2 Create `project-x-config/src/lib.rs` with all config types from device_manager, windowing, and core_pipeline
- [x] 1.3 Include all type methods (validate, with_defaults, etc.)
- [x] 1.4 Add Display impl for Edge enum
- [x] 1.5 Include serde Serialize/Deserialize derives consistently

### Task 2: Update workspace and crate dependencies
- [x] 2.1 Add `project-x-config` to workspace members in root Cargo.toml
- [x] 2.2 Add `project-x-config` dependency to windowing/Cargo.toml
- [x] 2.3 Add `project-x-config` dependency to device_manager/Cargo.toml
- [x] 2.4 Add `project-x-config` dependency to core_pipeline/Cargo.toml
- [x] 2.5 Add `project-x-config` dependency to cli_interface/Cargo.toml

### Task 3: Consolidate type definitions
- [x] 3.1 Replace device_manager/src/config.rs with re-exports from project_x_config + local utilities
- [x] 3.2 Replace windowing/src/config.rs with re-exports from project_x_config
- [x] 3.3 Replace core_pipeline/src/config.rs with re-exports from project_x_config
- [x] 3.4 Update windowing/src/input.rs to use shared NumericKeyConfig, CyclingConfig, PulseConfig
- [x] 3.5 Keep runtime-specific EdgeDetectionConfig in input.rs (structurally different from YAML)
- [x] 3.6 Add InputConfig::from_app() conversion method for YAML→runtime types
- [x] 3.7 Export Edge publicly from windowing::input

### Task 4: Fix compatibility issues
- [x] 4.1 Add From<std::io::Error> impl for device_manager ConfigError
- [x] 4.2 Update DeviceMonitor::from_config() to convert from project_x_config::MonitorConfig
- [x] 4.3 Remove unused HashMap import from input.rs
- [x] 4.4 Add HashMap import to windowing input tests

### Task 5: Validate
- [x] 5.1 Run `make check` — all crates compile
- [x] 5.2 Run unit tests — all pass (151 core_pipeline + 48 device_manager + 19 windowing)
- [x] 5.3 Verify no breaking changes to config file format (serde attributes preserved)

## Change Log
- Created `project-x-config` crate as canonical location for all config types
- Consolidated PipelineConfig, WindowConfig, Edge, NumericKeyConfig, CyclingConfig, EdgeDetectionConfig, PulseConfig, InputConfig, YuvColorRange across device_manager, windowing, and core_pipeline
- Removed ~1300 lines of duplicate type definitions from device_manager/src/config.rs
- Added `InputConfig::from_app()` for YAML→runtime config conversion
- Preserved all serde derives and attributes (deny_unknown_fields, skip_serializing_if, etc.)

## File List
- **Added:**
  - `project-x-config/Cargo.toml`
  - `project-x-config/src/lib.rs`
- **Modified:**
  - `Cargo.toml` — added project-x-config to workspace members
  - `windowing/Cargo.toml` — added project-x-config dependency
  - `device_manager/Cargo.toml` — added project-x-config dependency
  - `core_pipeline/Cargo.toml` — added project-x-config dependency
  - `cli_interface/Cargo.toml` — added project-x-config dependency
  - `device_manager/src/config.rs` — replaced with re-exports + utilities (~1300→6KB)
  - `windowing/src/config.rs` — replaced with re-exports from project_x_config
  - `core_pipeline/src/config.rs` — replaced with re-exports from project_x_config
  - `windowing/src/input.rs` — updated to use shared config types, added from_app() conversion
  - `windowing/src/lib.rs` — updated re-exports
  - `device_manager/src/monitor.rs` — fixed MonitorConfig conversion

## Status: done

## Acceptance criteria (from epics.md)

### Story 12.6: Consolidate Duplicate Config Types Across Crates
**Priority:** P3 — Config types (`WindowConfig`, `InputConfig`, `PipelineConfig`) duplicated between `device_manager::config` and home crates
**Description:** Config types defined in both `device_manager` (YAML schema copies) and home crates (`windowing::config`, etc.) to avoid circular dependencies. Creates maintenance burden — changes must be mirrored across locations.
**Implementation Guidance:** Create shared config module in `project-x-types/src/config_schema.rs` with serde derives for YAML serialization. Have all crates import from the shared location. Remove local copies.
**Acceptance Criteria:** Config types defined in exactly ONE location, YAML deserialization identical regardless of loading crate, no circular dependencies
**Files to Touch:** `project-x-types/src/`, `device_manager/src/config.rs`, `windowing/src/config.rs`, `core_pipeline/src/config.rs`

---
