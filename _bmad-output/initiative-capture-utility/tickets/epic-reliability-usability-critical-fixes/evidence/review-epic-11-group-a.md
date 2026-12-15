# Epic 11, Group A Stories — Delivery Status Review

**Review Date:** 2026-07-04
**Stories Reviewed:** 11.0, 11.1, 11.2, 11.3 (Sprint 1: Internal Alpha)
**Source Epic:** `epic-11-reliability-and-usability-critical-fixes.md`

---

## Story 11.0 — Fix OSD Rendering

| Field | Detail |
|-------|--------|
| **Priority** | P0 |
| **Effort** | Low (2–4h) |
| **Dependencies** | None |
| **Delivery Status** | **Delivered** |
| **Git Commit** | `b9dca1e` — fix(11-0): Replace broken egui OSD rendering with OverlayRenderer pipeline + probe device disconnects (2026-05-19) |

### What Was Done

The story addressed the critical blocker where egui shapes were tessellated but never submitted to GPU, leaving users with zero visual feedback.

**Core Implementation:**
- Replaced unused `egui_ctx.tessellate()` call in `window.rs` with functional `OverlayRenderer::draw_rect()` calls
- Added 5 overlay types: feed info bar, feed switch flash, error overlay, telemetry strip, instability indicator
- Added getter methods to `Overlay` struct (`has_feed_flash`, `get_error_state`, `has_telemetry`, `get_instability`) for OSD state querying
- Upgraded device state and overlay debug logs from `debug!()` to `info!()` level
- Added MONITOR scan logging in device manager for diagnostics
- Used actual device probing (`File::open` + libc errno) instead of `PathBuf::exists()` for stale symlink detection
- Removed egui-wgpu and epaint dependencies (not used with new approach)

**Files Modified:**
| File | Changes |
|------|---------|
| `windowing/src/window.rs` | ~73 lines modified — replaced broken tessellation with OSD rendering pipeline |
| `windowing/src/overlay.rs` | +30 lines — added 4 public getter methods for OSD state |
| `device_manager/src/device.rs` | +72 lines — new probe-based `state()` using File::open + libc errno |
| `device_manager/src/monitor.rs` | +6 lines — MONITOR scan logging |
| `device_manager/Cargo.toml` | Added `libc` dependency |

**Total Impact:** 9 files, +686 insertions, −109 deletions.

### What Remains (Out of Scope / Deferred)

- **Device disconnect detection** — noted as blocked in the implementation artifact due to stale `/dev/v4l/by-id/` symlinks persisting after unplugging USB hub. Requires follow-up to check `/sys/bus/usb/devices/` power state or v4l2 ioctl probing. **This is a known limitation but does not block Alpha** per the epic's gate requirements.

### Tests

- No dedicated unit tests for OSD rendering were added (requires display server / integration tests)
- Pre-existing integration test `windowing/tests/integration_window.rs` includes one relevant check: `device_status_error_overlay_not_active_initially()` verifies error overlay starts inactive

### Verdict

**Delivered.** The core issue — egui tessellation without GPU submission — is fully resolved. The OverlayRenderer pipeline draws all 5 OSD overlay types on top of the video frame. Users now see feed info bars, status dots, switch flashes, error borders, and telemetry strips.

---

## Story 11.1 — Add Graceful Exit Mechanism (Escape + double-tap Q)

| Field | Detail |
|-------|--------|
| **Priority** | P0 |
| **Effort** | Trivial (1–2h) |
| **Dependencies** | None |
| **Delivery Status** | **Delivered** |
| **Git Commit** | `bd779c0` — feat(windowing): add graceful exit via Escape key + double-tap Q (2026-05-19) |

### What Was Done

Users were trapped in a decorationless window with only Ctrl+C from an invisible terminal. This story added two quit methods.

**Core Implementation:**
- Added **Escape key handler** as the primary quit method
- Implemented **double-tap Q detection** (500ms timing window) as backup quit mechanism
- Guarded against key release/auto-repeat with `event.state` checks
- Added egui keyboard input guard before quit handlers (prevents interference)
- Case-insensitive Q matching for Shift+Q support
- Upgraded shutdown event logging from `debug!()` to `info!()`
- Story went through adversarial code review — 4 fixes applied (1 critical, 3 medium)

**Files Modified:**
| File | Changes |
|------|---------|
| `windowing/src/window.rs` | +43 lines — Escape handler, double-tap Q detection, input guards |
| `_bmad-output/epics/implementation-artifacts/review-findings-11-1.md` | 194 lines — structured review findings with severity ratings |
| Story artifact doc | +32 lines — implementation notes and changelog |

**Total Impact:** 4 files, +258 insertions, −15 deletions.

### Tests

- No dedicated unit tests for exit behavior (key event handling requires GUI integration)
- Pre-existing `windowing/tests/integration_window.rs` covers window lifecycle operations

### Verdict

**Delivered.** Escape key and double-tap Q are both functional with proper debounce, event state guards, and case-insensitive matching. Code review found and fixed 4 issues (1 critical severity). Meets Sprint 1 gate: "Exit cleanly with Escape or double-tap Q."

---

## Story 11.2 — Config Scaffolding on First Run

| Field | Detail |
|-------|--------|
| **Priority** | P0 |
| **Effort** | Trivial (1–2h) |
| **Dependencies** | None |
| **Delivery Status** | **Delivered** |
| **Git Commit** | `e9ade19` — feat(11-2): add first-run config scaffolding on initial startup (2026-05-19) |

### What Was Done

The application silently exited with no guidance when `config.yaml` was missing. This story added automatic config generation.

**Core Implementation:**
- Embedded a full sample YAML config in `SAMPLE_CONFIG` constant — AppImage-safe, no file dependency
- Created `generate_sample_config()` with **atomic write** (temp file + rename) for crash safety
- Generic device placeholders instead of hardcoded serial IDs
- Explicit guard rejects paths with `parent() == None`
- Existing error handling retained as defensive safety net

**Files Modified:**
| File | Changes |
|------|---------|
| `cli_interface/src/main.rs` | +139 lines — SAMPLE_CONFIG constant, generate_sample_config(), first-run detection flow |
| Story artifact doc | +44 lines — implementation notes and changelog |

**Total Impact:** 3 files, +174 insertions, −11 deletions.

### Tests

- No dedicated unit tests for config scaffolding were added
- Pre-existing `windowing/tests/integration_state.rs` includes `e2e_first_run_defaults_to_feed_zero()` which covers first-run default behavior

### Verdict

**Delivered.** On first run with no config file, the application now generates a sample `config.yaml` with clear instructions and exits gracefully. The atomic write pattern ensures crash safety during generation. Meets Sprint 1 gate: "Run once → get a `config.yaml` with sample entries."

---

## Story 11.3 — Add --list-devices CLI Flag

| Field | Detail |
|-------|--------|
| **Priority** | P0 |
| **Effort** | Low (2–3h) |
| **Dependencies** | 11.2 (config scaffolding must exist first) |
| **Delivery Status** | **Delivered** |
| **Git Commit** | `96216ef` — feat(11-3): add --list-devices CLI flag with v4l2/by-id discovery (2026-05-20) |

### What Was Done

Users had no way to discover V4L2 hardware without external tools. This story added a comprehensive print-and-exit utility.

**Core Implementation:**
- **New module:** `core_pipeline/src/cli_discovery.rs` (595 lines) — full V4L2 device enumeration
  - Uses `/dev/v4l/by-id/` symlinks for stable, human-readable device names
  - Falls back to `v4l2-ctl --list-devices` if by-id not available
  - Parses `v4l2-ctl --list-formats-ext` output for format/resolution/framerate data
  - Displays both by-id path and kernel video node
  - Shows unavailable devices with error messages (no capture, permissions)
  - Groups resolutions by shared framerate sets, truncates long lines at 90 chars
  - NTSC framerate precision: millisecond scaling preserves 29.97 as 2997/100
- **Early-exit handler** in `main.rs`: `--list-devices` is checked before any config loading
- **4 code review fixes applied:**
  1. Devices failing format queries now show "Unavailable" (not silently dropped)
  2. Multi-interface by-id symlinks all enumerated (no silent dedup)
  3. Typo fix: `--list-devives` → `--list-devices`
  4. Device count header showing total + available/unavailable breakdown

**Files Modified:**
| File | Changes |
|------|---------|
| `core_pipeline/src/cli_discovery.rs` | **New file, ~595 lines** — V4L2 ioctl types, enumeration, format/size/framerate querying |
| `core_pipeline/src/lib.rs` | +1 line — `pub mod cli_discovery;` |
| `cli_interface/src/main.rs` | +11 lines — early flag check before config loading |
| Story artifact docs | +63 lines — implementation notes and changelog |

**Total Impact:** 6 files, +657 insertions, −18 deletions.

### Tests

- `cargo run --bin project-x -- --list-devices` tested in container: correctly outputs "No V4L2 devices detected." with clean exit (exit code 0)
- New cli_discovery unit tests cover FourCC naming, FPS fraction display, and empty device formatting
- All 111 `core_pipeline` tests pass

### Verdict

**Delivered.** The `--list-devices` flag provides comprehensive V4L2 discovery with stable device paths, format information, framerate data, and graceful handling of unavailable devices. Meets Sprint 1 gate: "Discover their V4L2 devices via `--list-devices`."

---

## Group A Summary

| Story | ID | Status | Commits | Lines Changed |
|-------|----|--------|---------|---------------|
| Fix OSD Rendering | 11.0 | **Delivered** | `b9dca1e` | +686 / −109 (9 files) |
| Graceful Exit Mechanism | 11.1 | **Delivered** | `bd779c0` | +258 / −15 (4 files) |
| Config Scaffolding on First Run | 11.2 | **Delivered** | `e9ade19` | +174 / −11 (3 files) |
| --list-devices CLI Flag | 11.3 | **Delivered** | `96216ef` | +657 / −18 (6 files) |

### Overall: Sprint 1 — Internal Alpha Gate Status: ✅ **All Stories Delivered**

All four stories (11.0–11.3) are marked `done` in `sprint-status.yaml` and verified through git history, source code inspection, and implementation artifacts.

**Sprint 1 Gate Checklist:**
| Requirement | Status |
|-------------|--------|
| Run once → get a `config.yaml` with sample entries | ✅ Story 11.2 |
| Discover V4L2 devices via `--list-devices` | ✅ Story 11.3 |
| Edit config with real device paths, re-run | ✅ Supported (no code change needed) |
| See video from configured feed | ✅ Pre-existing (Stories 6.x) |
| Switch feeds with numeric keys and see OSD confirm | ✅ Story 11.0 (feed flash + info bar) |
| Exit cleanly with Escape or double-tap Q | ✅ Story 11.1 |

**Known Limitation:**
- Device disconnect detection (story 11.0 blocked item) remains unimplemented — stale `/dev/v4l/by-id/` symlinks persist after unplugging hardware. This does not block Alpha per the epic gate requirements.

**Total Implementation Effort (Sprint 1): ~1,775 insertions across 19 file changes, reviewed and committed between May 19–20, 2026.**
