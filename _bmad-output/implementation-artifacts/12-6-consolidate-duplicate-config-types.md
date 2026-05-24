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
