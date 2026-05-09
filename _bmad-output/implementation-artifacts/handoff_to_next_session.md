# Project X — Handoff to Next Session

**Date:** 2026-05-04
**Session Focus:** Story 4.2 Task 4 — Cycling Commands implementation
**Status:** Story 4.2 Task 4 complete. FeedRouter with wrapping logic implemented, 14 new unit tests passing.

---

## Sprint Status Overview

### ✅ Completed Stories
| Story | Name | Status |
|-------|------|--------|
| 2.1 | V4L2/FFmpeg Integration | Complete |
| 2.3 | Latency Benchmarking & Telemetry | Complete |
| 3.1 | Persistent Device Mapping | Complete |
| 3.2 | Hot-Plugging Resilience | Complete |
| **4.1** | **Windowing/Decorationless Mode** | **Mostly complete** (compiles, 15 integration tests, gaps identified) |

### 🟡 In-Progress Stories
| Story | Name | Status |
|-------|------|--------|
| **4.2** | **Direct-Access Navigation** | **Task 4 complete** (Cycling Commands) — Tasks 5-7 pending |

---

## Story 4.1 — Windowing/Decorationless Mode

### What's Complete

#### `config.rs` — All types with 13 passing unit tests
- `WindowConfig` — Default (1920x1080@0,0, decorationless=true), custom values, serde round-trip
- `MonitorInfo` — Clone, Serialize, Deserialize
- `InputConfig`, `NumericKeyConfig`, `CyclingConfig`, `EdgeDetectionConfig`, `PulseConfig` — Defaults, YAML parsing, round-trip
- `Edge` enum — `to_string()` format

#### `window.rs` — WindowManager mostly complete
- Full lifecycle: `new()`, `show()`, `hide()`, `close()`
- Position/size/decoration/transparency/resizable controls
- Close-request signal handler (hides instead of closing)
- `set_root_widget()` — root widget accessor exists, ready for video frame integration
- `backend_name()` — delegates to DisplayManager

#### `monitor.rs` — DisplayManager logic implemented, GTK4 0.11 migration complete
- Monitor enumeration using type name checking pattern (GdkMonitor)
- Backend detection (wayland/x11)
- Thread-safe GTK init via `std::sync::Once`

#### Integration Tests — 15 tests total (all pass under xvfb-run)

**`integration_window.rs` — 8 tests:**
| Test | Validates |
|------|-----------|
| `window_manager_creates_with_custom_config` | Construction without panic |
| `window_manager_show_and_hide` | Visibility toggle via `AtomicBool` |
| `window_manager_set_position` | Position call doesn't panic |
| `window_manager_set_size` | Resize call doesn't panic |
| `window_manager_window_accessor` | `window()` returns valid `ApplicationWindow` with correct title |
| `window_manager_decorated_toggle` | `set_decorated(true/false)` |
| `window_manager_opacity` | `set_opacity()` with clamping (0.5, 1.5→1.0, -0.5→0.0) |
| `window_manager_resizable_toggle` | `set_resizable(true/false)` |

**`integration_monitor.rs` — 7 tests:**
| Test | Validates |
|------|-----------|
| `monitors_returns_at_least_one_monitor` | Enumerates without panicking (relaxed for headless) |
| `monitor_info_has_valid_properties` | Name, width, height, scale_factor non-empty/positive |
| `primary_monitor_returns_option` | Returns `Option<MonitorInfo>` without panic |
| `monitor_at_index_returns_none_out_of_range` | Out-of-bounds returns `None` |
| `backend_name_is_nonempty` | Returns "wayland" or "x11" |
| `is_wayland_returns_bool` | No panic |
| `is_x11_returns_bool` | No panic |

### What's Pending

| Item | Description | Priority |
|------|-------------|----------|
| 🔲 **Root widget rendering** | `set_root_widget()` exists but needs actual video frame rendering integration with `core_pipeline` | High |
| 🔲 **Integration with core_pipeline** | Connect windowing crate to V4L2/FFmpeg capture pipeline | High |

### Gaps — Missing Integration Tests

These tests do NOT exist yet. Adding them would strengthen Story 4.1 coverage:

| Missing Test | What it validates |
|-------------|-------------------|
| `close_lifecycle` | `wm.close()` destroys window, `WindowManager` no longer usable |
| `set_root_widget` | Setting a child widget on the window works |
| `close_request_signal` | `connect_close_request` hides window instead of closing |
| `monitor_positioning` | `position_on_monitor()` clamps position to monitor bounds |
| `wm_backend_name` | `WindowManager::backend_name()` returns correct string |

### Known Issues / Warnings

1. ⚠️ **`primary_monitor()` returns `None`** — GTK4 0.11 removed `is_primary()` from Monitor type. Currently hardcoded to `false` in `MonitorInfo`. Should be replaced with compositor query in future.

2. ⚠️ **`set_position()` is a no-op** — Wayland doesn't support programmatic positioning for non-fullscreen windows. The method is a placeholder that logs intent but doesn't move the window.

3. ⚠️ **`integration_monitor.rs` has a dangling `main()` function** — Line ~47: `fn main() { ensure_gtk(); }`. This is a test file but contains a `main()`. It compiles because `cargo test` only compiles test functions, but it's suspicious and should be cleaned up.

4. ℹ️ **Unused variable warning** in `primary_monitor()` test — suppress with `_primary`.

5. ⚠️ **GTK show()/hide() deprecated** — Both methods trigger deprecation warnings in GTK4 0.11+. Consider migrating to `show_now()` in future.

---

## Story 4.2 — Direct-Access Navigation

### Task 2 Complete: Numeric Key Feed Switching ✅
- **`windowing/src/input.rs`** — `InputManager` struct with GTK4 `EventControllerKey`
- **`InputEvent` enum** — `FeedSwitch(usize)`, `CycleNext`, `CyclePrev`, `EdgeEntered/Exited`
- **Key bindings**: Ctrl+0-9 → feed switch, Tab → cycle next, Shift+Tab → cycle prev
- **Debouncing**: Configurable via `InputConfig.pulse_confirmation.duration_ms`
- **Thread-safe**: `mpsc` channels + `Arc<Mutex<Instant>>` for timing
- **1 unit test** passing in `input.rs` (creation succeeds, try_recv returns Err)
- **Exports** in `lib.rs`: `InputManager`, `InputEvent`, `Edge`

### Tasks Overview

| Task | Name | Status | Dependencies |
|------|------|--------|--------------|
| 1 | InputConfig Schema | ✅ Complete | None |
| 2 | Numeric Key Feed Switching | ✅ Complete | None |
| 3 | Mouse Edge Detection | 🔴 Blocked | Story 4.1 completion |
| 4 | Cycling Commands | ✅ Complete | Task 3 complete |
| 5 | Visual Pulse Confirmation | 🔴 Blocked | Task 4 complete |
| 6 | Telemetry Integration | 🔴 Blocked | Task 5 complete + Story 2.3 telemetry ready |
| 7 | End-to-End Testing | 🔴 Blocked | Tasks 2-6 complete |

### InputConfig Schema (Already Done)
```rust
pub struct InputConfig {
    pub numeric_keys: NumericKeyConfig,      // key mappings for feed switching
    pub cycling: CyclingConfig,               // cycle through feeds/windows  
    pub edge_detection: EdgeDetectionConfig,  // mouse proximity to edges
    pub pulse_confirmation: PulseConfirmationConfig,  // visual feedback on switch
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge { Top, Bottom, Left, Right }
```

---

## Build & Container

All builds/tests MUST run in container (host linker broken — `cannot find crtbeginS.o`).

### Makefile Targets
| Target | Description |
|--------|-------------|
| `make build` | Rebuilds podman image (`podman build -t project-x-build .`) |
| `make check` | Quick compilation check (all crates) |
| `make test` | Runs ALL tests (uses Xvfb for GTK display, `--test-threads=1`) |
| `make test-windowing` | Runs only windowing crate tests |
| `make dev-test ARGS="..."` | Run specific test with host device mounts |
| `make clean` | Removes podman image and target/ |

### Container Details
- **Image:** `project-x-build` (from `rust:1.95-slim-trixie`, 2.96 GB)
- **Volume mount:** `/home/user/dev/test2:/app:Z` (hardcoded in Makefile + Dockerfile)
- **Xvfb:** Installed in Dockerfile, started via `xvfb-run` wrapper

### Quick Commands
```bash
# Check windowing crate compiles:
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo check -p windowing

# Run windowing integration tests (uses Xvfb internally, --test-threads=1):
make test-windowing

# Run ALL tests:
make test

# Full workspace build:
podman run --rm -v /home/user/dev/test2:/app:Z project-x-build cargo build

# Rebuild podman image (only if Dockerfile changed):
make build
```

### Known Issue: Stale Containers
`xvfb-run` inside the container can leave stale containers if tests are interrupted. Clean them up:
```bash
podman rm -f $(podman ps -qa)
```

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

## Workspace Structure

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
    │   ├── lib.rs          # pub exports: WindowManager, InputManager, InputEvent, FeedRouter, CycleDirection, Edge
    │   ├── config.rs       # All config types (13 unit tests passing)
    │   ├── monitor.rs      # DisplayManager (GTK init via Once)
    │   ├── window.rs       # WindowManager (lifecycle, position, decoration, cycling state)
    │   └── input.rs        # InputManager + InputEvent + FeedRouter (Task 4 complete)
    └── tests/              # Integration tests (need xvfb-run)
        ├── integration_monitor.rs  # 7 tests
        └── integration_window.rs   # 8 tests
```

---

## GTK4 0.11 Breaking Changes Reference

1. **Monitor type** — No longer inherits from Display, separate hierarchy. Use type name checking pattern: `obj.type_().name() == "GdkMonitor"`
2. **is_primary() removed** on Monitor — Hardcoded to `false` in current implementation
3. **scale_factor() returns i32** not f64 — Added cast in `monitor.rs`
4. **geometry() returns Option<Rectangle>** instead of separate x/y/width/height methods
5. **show()/hide() deprecated** — Still available in 0.11 but trigger deprecation warnings

---

## Files Most Likely to Need Editing Next Session

1. **`windowing/tests/integration_monitor.rs`** — Clean up dangling `main()` function
2. **`windowing/tests/integration_window.rs`** — Add missing tests (close lifecycle, root widget, close-request signal, monitor positioning)
3. **`windowing/src/window.rs`** — Add video frame rendering to `set_root_widget()`
4. **`windowing/src/monitor.rs`** — Fix `primary_monitor()` to use compositor query (optional, low priority)
5. **`_bmad-output/stories/4-1-windowing-decorationless-mode.md`** — Update status when 4.1 completes

---

## Known Issues / Gotchas for Next Session

⚠️ **Host linker broken** — MUST use containerized builds (`cannot find crtbeginS.o`)  
⚠️ **integration_monitor.rs has dangling `main()`** — Compiles but is suspicious
⚠️ **Stale containers** — Interrupted tests can leave hanging containers; run `podman rm -f $(podman ps -qa)` to clean
✅ **FFmpeg 7.x compatible** — Upgraded ffmpeg-next + ffmpeg-sys-next to 8.1.0
✅ **Config tests all pass headless** (13/13) — no display needed for pure logic tests
✅ **GTK4 0.11 migration complete** — Monitor downcast, import fixes, version bumps all done
✅ **109 tests pass** across all crates (32 windowing unit + 15 core_pipeline + 2 core_pipeline integration + 48 device_manager + 7 project-x-types + 7 monitor integration + 8 window integration + 1 doc-test)

---

## Next Steps for Resuming Session

1. **Run `make test-windowing`** to confirm all 15 integration tests pass (uses Xvfb, `--test-threads=1`)
2. **Clean up `integration_monitor.rs`** — remove the dangling `main()` function
3. **Add missing integration tests** for Story 4.1:
   - `close_lifecycle` — verify `close()` destroys window
   - `set_root_widget` — verify child widget can be set
   - `close_request_signal` — verify close request hides window
   - `monitor_positioning` — verify position clamping
4. **Complete Story 4.1** — wire `set_root_widget()` to video frame rendering
5. **Begin Story 4.2 Task 3** — Mouse Edge Detection (unblocked once 4.1 is complete)

## FFmpeg Upgrade (2026-05-04)

**ffmpeg-next** and **ffmpeg-sys-next** upgraded from 6.x → 8.1.0 to match system FFmpeg 61.19.101 (FFmpeg 7.x) on Debian trixie.

Old 6.x bindings referenced removed/renamed symbols (`channel_layout` → `ch_layout`, `swr_alloc_set_opts` → `swr_alloc_set_opts2`, etc.) and missed new enum variants.

- Updated: `project-x-types/Cargo.toml`, `core_pipeline/Cargo.toml`
- Removed stale `Cargo.lock` and regenerated
- `make check` and `make test` now pass with 105 tests across all crates

---

*Handoff generated: 2026-05-04*
*Previous sessions: Upgraded gtk4 from 0.10 → 0.11, fixed Monitor downcast, completed GTK init race condition, implemented Story 4.1 windowing layer, completed Story 4.2 Task 2 (InputManager), completed Story 4.2 Task 4 (Cycling Commands).*
*Next agent focus: Complete Story 4.1 gaps (root widget rendering, integration tests), then begin Story 4.2 Task 3 (Mouse Edge Detection).*