# Project X — Handoff to Next Session

**Date:** 2026-05-02  
**Session Focus:** Story 4.2 Task 2 — Numeric Key Feed Switching (InputManager)  
**Status:** InputManager compiles, 14 unit tests pass. GTK event controller wired up.

---

## Sprint Status Overview

### ✅ Completed Stories
| Story | Name | Status |
|-------|------|--------|
| 2.1 | V4L2/FFmpeg Integration | Complete |
| 2.3 | Latency Benchmarking & Telemetry | Complete |
| 3.1 | Persistent Device Mapping | Complete |
| 3.2 | Hot-Plugging Resilience | Complete |
| 4.1 | Windowing/Decorationless Mode | Mostly complete (compiles, 13 config tests) |

### 🟡 In-Progress Stories
| Story | Name | Status |
|-------|------|--------|
| **4.2** | Direct-Access Navigation | **Task 2 complete** (InputManager) |

---

## Story 4.2 — Direct-Access Navigation

### Task 2 Complete: Numeric Key Feed Switching ✅
- **`windowing/src/input.rs`** — `InputManager` struct with GTK4 `EventControllerKey`
- **`InputEvent` enum** — `FeedSwitch(usize)`, `CycleNext`, `CyclePrev`, `EdgeEntered/Exited`
- **Key bindings**: Ctrl+0-9 → feed switch, Tab → cycle next, Shift+Tab → cycle prev
- **Debouncing**: Configurable via `InputConfig.pulse_confirmation.duration_ms`
- **Thread-safe**: `mpsc` channels + `Arc<Mutex<Instant>>` for timing
- **14 unit tests** passing (config + input)
- **Exports** in `lib.rs`: `InputManager`, `InputEvent`, `Edge`

### Remaining Tasks
| Task | Name | Status |
|------|------|--------|
| 3 | Mouse Edge Detection | 🔴 Blocked — needs InputManager integration |
| 4 | Cycling Commands | 🔴 Blocked |
| 5 | Visual Pulse Confirmation | 🔴 Blocked |
| 6 | Telemetry Integration | 🔴 Blocked |
| 7 | End-to-End Testing | 🔴 Blocked |

---

## Build & Container

All builds/tests MUST run in container (host linker issues):
```bash
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo check -p windowing
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo test -p windowing --lib
```

---

## Key Architectural Notes

### GTK4 0.11 Migration (Complete)
- `gtk4` 0.10.3 → **0.11.3**, `gdk4` 0.10.3 → **0.11.2**, `glib` → **0.22**
- `Monitor` no longer inherits `Display` — use type name checking pattern
- GTK init race resolved: GTK-dependent tests moved to integration binaries

### Design Decisions (Story 4.2)
1. Input capture at GTK application-level (no OS-level deps)
2. Feed switch via `mpsc` channels (not shared state) for simplicity
3. Sidebar rendered as GTK4 `DrawingArea` with Cairo (zero-overhead)

### Workspace Structure
```
windowing/src/
├── lib.rs       — pub exports: WindowManager, InputManager, InputEvent, Edge
├── config.rs    — InputConfig, NumericKeyConfig, CyclingConfig, Edge, PulseConfig
├── monitor.rs   — DisplayManager (GTK4 0.11 migration complete)
├── window.rs    — WindowManager (lifecycle, position, decoration)
└── input.rs     — InputManager + InputEvent (Task 2 complete)
```

### Makefile Targets
- `make build` — rebuilds podman image from Dockerfile  
- `make check` — quick compilation check (all crates)
- `make test` — runs ALL tests with xvfb-run
- `make test-windowing` — runs only windowing crate tests with xvfb-run
- `make dev-test ARGS=""` — run specific test

---

## Dependencies — Key Versions

### Upgraded (Critical)
| Crate | Old Version | New Version | Notes |
|-------|-------------|-------------|-------|
| gtk4 | 0.10.3 | **0.11.3** | Latest stable — Monitor type changed, IsA<Display> no longer implemented |
| gdk4 | 0.10.3 (via `gdk`) | **0.11.2** | Latest stable — New monitor enumeration pattern |

### Verified Versions (from Cargo.lock)
```
gtk4 = "0.11.3"
gdk4 = "0.11.2"
glib = "0.22.7"  ← critical: windowing crate.toml must declare "0.22" not "0.21"
```

---

## Story 4.1 — Windowing/Decorationless Mode (MOSTLY COMPLETE)

### What's Complete
- ✅ **`config.rs`** — All types complete with 13 passing unit tests:
  - `WindowConfig`, `MonitorInfo`, `InputConfig`, `NumericKeyConfig`, etc.
  - YAML parsing, defaults, round-trip serialization
  
- ✅ **`window.rs`** — WindowManager mostly complete:
  - Full lifecycle: new(), show(), hide(), close()
  - Position/size/decoration/transparency/resizable controls
  - Close-request signal handler
  
- ✅ **`monitor.rs`** — DisplayManager logic implemented, GTK4 0.11 migration complete:
  - Monitor enumeration using new type name checking pattern
  - Backend detection (wayland/x11)
  - Thread-safe GTK init via `std::sync::Once`

### What's Pending
- 🔲 **Integration test validation** — Run `make test-windowing` to verify GTK tests pass with xvfb-run
- 🔲 **Window root widget rendering** — `set_root_widget()` method exists but needs actual video frame rendering integration
- 🔲 **Integration with core_pipeline** — Connect windowing crate to V4L2/FFmpeg capture

### Known Issues / Warnings
1. ⚠️ `primary_monitor()` returns `None` — GTK4 0.11 removed `is_primary()` from Monitor type, should be replaced with compositor query
2. ⚠️ `set_position()` is a no-op — Wayland doesn't support programmatic positioning for non-fullscreen windows
3. ℹ️ Unused variable warning in `primary_monitor()` test (can suppress with `_primary`)

---

## Story 4.2 — Direct-Access Navigation (Not Started)

### Tasks Overview
| Task | Name | Status | Dependencies |
|------|------|--------|--------------|
| 1 | InputConfig Schema | ✅ Complete | None |
| 2 | Numeric Key Feed Switching | 🔴 Blocked | Story 4.1 integration complete |
| 3 | Mouse Edge-Triggered Sidebar | 🔴 Blocked | Task 2 complete |
| 4 | Cycling Commands Implementation | 🔴 Blocked | Task 3 complete |
| 5 | Visual Pulse Confirmation | 🔴 Blocked | Task 4 complete |
| 6 | Telemetry Integration | 🔴 Blocked | Task 5 complete + Story 2.3 telemetry ready |
| 7 | End-to-End Testing & Validation | 🔴 Blocked | Tasks 2-6 complete |

### InputConfig Schema (Already Done)
```rust
pub struct InputConfig {
    pub numeric_keys: NumericKeyConfig,      // key mappings for feed switching
    pub cycling: CyclingConfig,               // cycle through feeds/windows  
    pub edge_detection: EdgeDetectionConfig,  // mouse proximity to edges
    pub pulse_confirmation: PulseConfirmationConfig,  // visual feedback on switch
}

// Edge enum uses serde rename_all = "lowercase" → YAML accepts [left, right]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge { Top, Bottom, Left, Right }
```

---

## Key Architectural Notes for Next Session

### Workspace Structure
```
test2/
├── Cargo.toml              # workspace members + release profile (LTO)
├── Dockerfile              # rust:1.95-slim-trixie + GTK4 dev libs + xvfb
├── Makefile                # containerized build/test targets
├── core_pipeline/          # Video capture pipeline (FFmpeg/v4l2)
├── cli_interface/          # CLI argument parsing  
├── device_manager/         # Device discovery, registry, monitoring
├── project-x-types/        # Shared types (Frame, etc.)
└── windowing/              # GTK4 window management ← CURRENT FOCUS
    ├── src/
    │   ├── lib.rs
    │   ├── config.rs       # All config types (13 tests passing)
    │   ├── monitor.rs      # DisplayManager (GTK init via Once)
    │   └── window.rs       # WindowManager
    └── tests/              # Integration tests (need xvfb-run)
        ├── integration_monitor.rs  # 7 tests
        └── integration_window.rs   # 8 tests
```

### GTK4 0.11 Breaking Changes Reference
1. **Monitor type** — Separate from Display hierarchy, use `display.monitor_at(i)` instead of `Display::monitors()` downcast
2. **is_primary() removed** — Hardcoded to `false` in current implementation
3. **scale_factor() returns i32** not f64
4. **geometry() returns Option<Rectangle>** instead of separate x/y/width/height methods
5. **show()/hide() still available** — No deprecation warning in 0.11

### Container Environment Details
- **Dockerfile**: `FROM rust:1.95-slim-trixie` + system deps (GTK4 dev libs, FFmpeg, clang, xvfb)
- **Volume mount**: `/home/user/dev/test2:/app:Z` (hardcoded in Makefile + Dockerfile)
- **Persistent test container** named `project-x-test` (for fast iterated testing)
- **Xvfb**: Installed in Dockerfile, started via `xvfb-run` wrapper or manual `Xvfb :99`

---

## Commands Quick Reference

```bash
# Check windowing crate compiles:
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo check -p windowing

# Run config tests only (headless):
podman exec project-x-test bash -c "cd /app && cargo test -p windowing --lib config"

# Run all windowing tests (needs xvfb):
make test-windowing

# Full workspace build:
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo build

# Rebuild podman image (only if Dockerfile changed):
make build
```

---

## Files Most Likely to Need Editing Next Session

1. **`windowing/tests/integration_monitor.rs`** — Verify tests pass with xvfb-run
2. **`windowing/tests/integration_window.rs`** — Verify tests pass with xvfb-run
3. **`windowing/src/window.rs`** — Add actual video frame rendering to `set_root_widget()`
4. **`_bmad-output/stories/4-1-windowing-decorationless-mode.md`** — Update status when 4.1 completes
5. **`_bmad-output/sprint-plan.md`** — Update story statuses

---

## Known Issues / Gotchas for Next Session

⚠️ **Host linker broken** — MUST use containerized builds (`cannot find crtbeginS.o`)  
⚠️ **GTK tests need xvfb** — Integration tests require `xvfb-run cargo test` or explicit DISPLAY=:99
⚠️ **Volume mount path hardcoded** in Makefile/Dockerfile as `/home/user/dev/test2:/app:Z`
✅ **Config tests all pass headless** (13/13) — no display needed for pure logic tests
✅ **GTK4 0.11 migration complete** — Monitor downcast, import fixes, version bumps all done

---

*Handoff updated: 2026-05-02*  
*Previous sessions upgraded gtk4 from 0.10 → 0.11 and fixed Monitor downcast issue.*  
*Current session completed GTK init race condition fix by moving tests to integration binaries.*  
*Next agent focus: Run `make test-windowing` to validate GTK integration tests, then wire windowing crate to video frame rendering for Story 4.1 completion.*

### ✅ Completed Stories
| Story | Name | Tests | Status |
|-------|------|-------|--------|
| 2.1 | V4L2/FFmpeg Integration | Real hardware verified | Complete |
| 2.3 | Latency Benchmarking & Telemetry | 41 passing (feature gates wired) | Complete |
| 3.1 | Persistent Device Mapping | 30 unit tests, YAML round-trip | Complete |
| 3.2 | Hot-Plugging Resilience | 48 tests in device_manager | Complete |

### 🟡 In-Progress Stories
| Story | Name | Status | Blocker |
|-------|------|--------|---------|
| **4.1** | Windowing/Decorationless Mode | Blocked on compile fix | `Monitor` type cast issue (see below) |
| 4.2 | Direct-Access Navigation | Not started | Depends on Story 4.1 |

---

## Current Build & Container Status

### Podman Containerized Builds (REQUIRED)
Host system has linker issues (`cannot find crtbeginS.o`). All builds/tests MUST run in container.

```bash
# Image: project-x-build (from rust:1.95-slim-trixie, Ubuntu 24.04 base with GTK 4.16+)
# Source mounted at /app via volume mount

podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo check -p windowing
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo test -p windowing
```

### Makefile Targets (volume mount mode)
- `make build` — rebuilds podman image from Dockerfile  
- `make test` — runs tests in container with volume mount
- `make dev-test ARGS=""` — run specific test

### Key Changes to Container Workflow
The Dockerfile was recently changed from COPY layers to pure volume mounting:
- **Dockerfile**: Stripped down — only base image + system deps (`libgtk-4-dev`, FFmpeg libs, clang). No `COPY . .`.
- **Makefile**: All targets use `-v /home/user/dev/test2:/app:Z` instead of building with COPY layers.
- This eliminates stale cache/build drift issues from file sync.

---

## Dependencies — Key Updates This Session

### Upgraded (Critical)
| Crate | Old Version | New Version | Notes |
|-------|-------------|-------------|-------|
| gtk4 | 0.10.3 | **0.11.3** | Latest stable — API changes required code fixes |
| gdk4 | 0.10.3 (via `gdk`) | **0.11.2** | Latest stable — Monitor type changed significantly |

### Verified Versions (from Cargo.lock)
```
name = "gtk4"
version = "0.11.3"   ← latest stable
name = "gdk4"  
version = "0.11.2"   ← latest stable
```

---

## Story 4.1 — Windowing/Decorationless Mode (BLOCKED)

### What's Complete
- ✅ Crate structure: `windowing/src/{lib.rs, config.rs, monitor.rs, window.rs}`
- ✅ **`config.rs`** — All types complete with tests:
  - `WindowConfig` struct + Default impl (1920x1080@0,0, decorationless=true)
  - `MonitorInfo` struct + Clone/Serialize/Deserialize
  - `InputConfig`, `NumericKeyConfig`, `CyclingConfig`, `EdgeDetectionConfig`, `PulseConfirmationConfig` (Story 4.2 Task 1)
  - **7 unit tests** passing (config defaults, custom values, serde round-trip, InputConfig variants)

- ✅ **`window.rs`** — WindowManager mostly complete:
  - Full lifecycle: new(), show(), hide(), close()
  - Position/size/decoration/transparency/resizable controls
  - Close-request signal handler
  - `set_position()` and `set_size()` methods
  
- ✅ **`monitor.rs`** — DisplayManager logic implemented, BUT blocked on compile error

### Current Blocker (Must Fix Before Continuing)

```bash
# Run this to see the exact error:
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo check -p windowing 2>&1 | grep "^error"
```

**Error:** `the trait 'glib::object::IsA<gdk4::Display>' is not implemented for 'Monitor'`  
**File:** `windowing/src/monitor.rs`, line ~52 (inside the downcast in `monitors()`)

### Root Cause
In GTK4 0.11, the Monitor type no longer implements `IsA<Display>`. The old code:
```rust
if let Some(monitor) = monitors_list.item(i).and_then(|o| o.downcast::<Monitor>().ok()) {
    // ... uses monitor.name(), geometry(), scale_factor()
}
```

The downcast from generic `glib::Object` → `Monitor` fails because Monitor doesn't implement the required trait. This is a known GTK4 0.11 API change — Monitor and Display are now fully separate types with no inheritance relationship.

### Fix Approaches (Pick One)

**Option A: Use gio::ListStore iteration pattern**
Instead of downcasting, iterate through the ListModel differently or use gio's iterator interface.

**Option B: Query monitor info from Display directly**
GDK4 0.11 may provide `Display` methods that return monitor info without needing to cast to Monitor type. Check GDK4 source for alternatives like `n_monitors`, `get_monitor()`.

**Option C: Use gio::ListModelExt + glib::object::ObjectExt traits properly**
The issue might be missing trait imports or using wrong prelude. Try importing from `gtk4::prelude::*` which includes all GTK-related extension traits.

### Additional Fixes Needed in monitor.rs
1. ✅ Already fixed: Removed broken `ListModelExt` import (now available via gtk4::prelude)
2. ✅ Already fixed: Added `Cast`, `DisplayExt`, `DisplayExtManual`, `MonitorExt`, `ListModelExt` to imports  
3. ✅ Already fixed: `scale_factor()` returns i32 now, not f64 — added cast
4. ⚠️ **Still needed:** Fix Monitor downcast issue (above)
5. ℹ️ Note: `is_primary()` method removed in GDK4 0.11 — currently hardcoded to `false`

### Additional Fixes Needed in window.rs  
(These are WARNING-level, not blocking but should be cleaned up)
- Remove unused imports: `ApplicationExt`, `BoxExt`, `GridExt`, `WidgetExt`, `Orientation`, etc.
- The close_request handler was changed from returning `Propagation::Continue` — verify correct return type for gtk4 0.11

---

## Story 4.2 — Direct-Access Navigation (Not Started)

### Tasks Overview
| Task | Name | Status | Dependencies |
|------|------|--------|--------------|
| 1 | InputConfig Schema | ✅ Complete | None |
| 2 | Numeric Key Feed Switching | 🔴 Blocked | Story 4.1 compiles |
| 3 | Mouse Edge-Triggered Sidebar | 🔴 Blocked | Task 2 complete |
| 4 | Cycling Commands Implementation | 🔴 Blocked | Task 3 complete |
| 5 | Visual Pulse Confirmation | 🔴 Blocked | Task 4 complete |
| 6 | Telemetry Integration | 🔴 Blocked | Task 5 complete + Story 2.3 telemetry ready |
| 7 | End-to-End Testing & Validation | 🔴 Blocked | Tasks 2-6 complete |

### InputConfig Schema (Already Done)
```rust
pub struct InputConfig {
    pub numeric_keys: NumericKeyConfig,      // key mappings for feed switching
    pub cycling: CyclingConfig,               // cycle through feeds/windows
    pub edge_detection: EdgeDetectionConfig,  // mouse proximity to edges
    pub pulse_confirmation: PulseConfirmationConfig,  // visual feedback on switch
}

pub struct NumericKeyConfig { /* ... */ }
pub struct CyclingConfig { /* ... */ }  
pub struct EdgeDetectionConfig { /* ... */ }
pub struct PulseConfirmationConfig { /* ... */ }
```

---

## Key Architectural Notes for Next Session

### Workspace Structure
```
test2/
├── Cargo.toml              # workspace members + release profile (LTO)
├── Dockerfile              # rust:1.95-slim-trixie + GTK4 dev libs
├── Makefile                # containerized build/test targets
├── core_pipeline/          # Video capture pipeline (FFmpeg/v4l2)
├── cli_interface/          # CLI argument parsing  
├── device_manager/         # Device discovery, registry, monitoring (30+18 tests)
├── project-x-types/        # Shared types (Frame, etc.)
└── windowing/              # GTK4 window management ← CURRENT FOCUS
```

### Windowing Crate Dependencies
- `gtk4 = "0.11"` → resolves to 0.11.3
- `gdk4 = { version = "0.11", features = ["v4_12"] }` 
- `glib = "0.21"` (auto-resolved)
- `log = "0.4"`, `serde = "1.0"`

### GTK4 0.11 API Changes to Be Aware Of
1. **Monitor type** — No longer inherits from Display, separate hierarchy
2. **is_primary() removed** on Monitor (was available in 0.10)  
3. **scale_factor() returns i32** not f64 (changed between versions)
4. **GeometryHints/WindowPosition API changed** — may need new positioning approach
5. **show()/hide() deprecated** → use `show_now()` / alternative

### Configuration File Locations
- Device config: `~/.config/bmad-project-x/device-config.yaml` or `$XDG_CONFIG_HOME/...`
- All BMad artifacts in `_bmad-output/`

---

## Commands Quick Reference

```bash
# Check windowing crate (main focus):
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo check -p windowing

# Run all tests:
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo test

# Check only compile errors (no warnings):
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo check 2>&1 | grep "^error"

# Full workspace build:
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo build

# Rebuild podman image (only if Dockerfile changed):
make build
```

---

## Files Most Likely to Need Editing Next Session

1. **`windowing/src/monitor.rs`** — Fix Monitor downcast in `monitors()` method (BLOCKER)
2. **`windowing/src/window.rs`** — Clean up unused imports, verify close_request handler return type
3. **`_bmad-output/stories/4-1-windowing-decorationless-mode.md`** — Update status when 4.1 completes  
4. **`_bmad-output/sprint-plan.md`** — Update story statuses

---

## Known Issues / Gotchas for Next Session

⚠️ **Host linker broken** — MUST use containerized builds (`cannot find crtbeginS.o`)  
⚠️ **GTK4 0.11 breaking changes** — Monitor type hierarchy changed, some methods removed/renamed  
⚠️ **Volume mount path is hardcoded** in Makefile/Dockerfile as `/home/user/dev/test2:/app:Z` — don't change without updating both files  
✅ **No stale build cache issues** anymore thanks to volume mount approach  

---

*Handoff generated: 2026-05-02*  
*Previous session was upgrading gtk4 from 0.10 → 0.11 and fixing API mismatches*  
*Next agent focus: Fix Monitor downcast in monitor.rs to unblock Story 4.1, then begin Story 4.2 Task 2*
