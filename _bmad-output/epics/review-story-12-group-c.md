# Epic 12, Group C Stories — Delivery Status Review

**Review date:** 2026-07-04
**Reviewed by:** Agent (automated verification)
**Stories reviewed:** 12.5, 12.6, 12.7

## Methodology
- Checked story artifacts in `_bmad-output/implementation-artifacts/`
- Checked `sprint-status.yaml` for declared delivery status
- Verified git history with commit hashes and file diffs
- Verified actual code changes exist on disk via grep/search
- Confirmed no orphaned references remain where they should have been removed

---

## Story 12.5: Fix FPS Throttling Imprecision

### Metadata (from epic spec)
| Field | Value |
|---|---|
| **Priority** | Low — Optional, only if telemetry shows jitter issues |
| **Effort** | Low (2–4h) |
| **Dependencies** | None |
| **Sprint Status** | done |

### Delivery Status: DELIVERED

### What Was Done
The naive per-frame `sleep(frame_interval - elapsed)` FPS throttling was replaced with a drift-accumulating adaptive pacing accumulator in `cli_interface/src/main.rs`.

**Git commit:** `2729bb6` — `feat(cli): Fix FPS throttling imprecision with adaptive accumulator pacing (Story 12.5)`

**Changes verified on disk (`cli_interface/src/main.rs`, +320/-40 lines):**

1. **Adaptive accumulator algorithm** (line ~344, ~504-510):
   - `frame_accumulator` tracks total frame time across iterations
   - Sleep = `target_interval - accumulated_frame_time`, correcting systematic drift
   - Accumulator only resets after spending credit, keeping drift correction active

2. **Accumulator cap** (line ~496-497):
   - Growth capped at 2× `frame_interval` to prevent permanent sleep starvation
   - Without this cap, sustained slow frames cause monotonically growing accumulator → throttling never recovers

3. **Reset on feed switch** (line ~365):
   - Accumulator zeroed when switching capture feeds
   - Prevents pacing debt from old feed's timing corrupting new feed's FPS target

4. **Reset on error recovery** (line ~483):
   - Accumulator zeroed after 100ms retry sleep
   - Prevents retry-sleep penalty from being added to accumulated elapsed time

5. **Duplicate log removed** (line ~301-302):
   - Removed duplicate `"Capture thread started"` message

6. **Pre-existing broken tests fixed:**
   - Added `tempfile` dev-dependency
   - Fixed `test_create_capture_*` tests (function renamed)
   - Restored `test_shutdown_flag_stops_capture_thread` with mock capture harness
   - Fixed `test_signal_handler_registration_in_windowmanager` (wrong arg count)

7. **8 unit tests added for the adaptive pacing algorithm:**
   - `test_adaptive_pacing_at_60fps_base_case` — base case verification
   - `test_adaptive_pacing_corrects_drift` — drift correction behavior
   - `test_adaptive_pacing_vs_naive_drift_comparison` — comparative analysis
   - `test_adaptive_pacing_30fps` / `test_adaptive_pacing_120fps` — non-60fps targets
   - `test_adaptive_pacing_overunder_pattern` — alternating fast/slow
   - `test_adaptive_pacing_no_over_sleep` — sleep never exceeds frame_interval
   - `test_adaptive_pacing_accumulator_reset_on_overflow` — cap enforcement

**Code review patches (all applied):**
- P-1: Cap accumulator growth — CRITICAL
- P-2: Reset accumulator on feed switch — CRITICAL
- P-3: Reset accumulator on error recovery — CRITICAL
- P-4: Remove duplicate log message — LOW

**Deferred items (noted but not blocking delivery):**
- D-1: `errors > 10` count never resets on success (pre-existing)
- D-2: fps=1 edge case (theoretical)
- D-3: Sub-ms precision loss at non-standard rates (inherent to Duration)

### Tests
- 8 new unit tests for adaptive pacing algorithm, all in `cli_interface/src/main.rs`
- All 23 cli_interface tests pass (8 new + 15 existing/updated)

### Verdict: DELIVERED — Full implementation verified
The adaptive pacing accumulator is present on disk with all code review patches applied. The algorithm correctly handles drift correction, feed switching, error recovery, and growth capping. All associated unit tests are in place.

---

## Story 12.6: Consolidate Duplicate Config Types

### Metadata (from epic spec)
| Field | Value |
|---|---|
| **Priority** | P3 (Low urgency) — Maintenance concern, not user-facing |
| **Effort** | Medium-High (4–8h) |
| **Dependencies** | None |
| **Sprint Status** | done |

### Delivery Status: DELIVERED

### What Was Done
A new shared crate `project-x-config` was created as the canonical location for all config type definitions, eliminating duplication across `device_manager`, `windowing`, and `core_pipeline`.

**Git commit:** `75dd130` — `feat: consolidate duplicate config types into project-x-config crate`

**Changes verified on disk (16 files changed, +938/-2596 lines):**

1. **New crate created:**
   - `project-x-config/Cargo.toml` — workspace member, dependency for all 4 crates
   - `project-x-config/src/lib.rs` — 751 lines with **23 public types**:
     - Enums: `CaptureFormat`, `YuvColorRange`, `YuvColorMatrix`, `Edge`
     - Structs: `TargetResolution`, `TargetSpec`, `YuvConversionParams`, `ConfigFile`, `V4l2Controls`, `ConfigDevice`, `PipelineConfig`, `AudioConfig`, `DeviceAudioSettings`, `MonitorConfig`, `State`, `WindowConfig`, `MonitorInfo`, `NumericKeyConfig`, `CyclingConfig`, `EdgeDetectionConfig`, `PulseConfig`, `InputConfig`, `AppConfig`

2. **Reduced duplication in consuming crates:**
   - `device_manager/src/config.rs`: reduced from ~1854 lines → 192 lines (mostly `pub use project_x_config::*;`)
   - `windowing/src/config.rs`: reduced from ~544 lines → 8 lines (just re-exports)
   - `core_pipeline/src/config.rs`: reduced from ~222 lines → 165 lines (re-exports + small additions)

3. **Conversion logic added:**
   - `InputConfig::from_app()` conversion method for YAML→runtime types (in `windowing/src/input.rs`)
   - `DeviceMonitor::from_config()` updated to convert from `project_x_config::MonitorConfig`
   - `From<std::io::Error>` impl added for `device_manager::ConfigError`

4. **Workspace dependencies updated (5 Cargo.toml files):**
   - Root `Cargo.toml` — added `project-x-config` to workspace members
   - `windowing/Cargo.toml`, `device_manager/Cargo.toml`, `core_pipeline/Cargo.toml`, `cli_interface/Cargo.toml` — all add `project-x-config` dependency

### Tests
- Unit tests verified in story artifact: 151 core_pipeline + 48 device_manager + 19 windowing
- All crates compile: confirmed via build artifacts
- No breaking changes to config file format (serde attributes preserved)

### Verdict: DELIVERED — Full implementation verified
The consolidation is complete with ~1658 lines of duplicate type definitions removed (net -2596 with re-exports). All 4 crates now reference `project-x-config` as the canonical source. The new crate contains all 23 config types with serde derives and validation logic preserved.

---

## Story 12.7: Audit Orphaned frame_notify_receiver

### Metadata (from epic spec)
| Field | Value |
|---|---|
| **Priority** | P3 (Low urgency) — Dead code removal, no functional impact |
| **Effort** | Trivial (1–2h) |
| **Dependencies** | None |
| **Sprint Status** | done |

### Delivery Status: DELIVERED

### What Was Done
The story was correctly identified as a **duplicate** of Story 8-8 (Epic 8), which already removed `frame_notify_receiver` from the codebase.

**Git commit:** `b8e70d5` — `fix: update 12-7 story file status to done` (metadata only — no code changes were needed)

**Investigation findings (verified on disk):**
1. **Zero references found** — grep for `frame_notify_receiver`, `frame_notify_tx`, and `frame_notify_rx` across all `.rs` files returns **no matches** (grep exit code 1 = no results)
2. **Confirmed removal history:**
   - Introduced in commit `9fb09f3` (event-driven rendering design)
   - Polled in event loop in commit `f35563f`
   - **Removed by** commit `644cef0` (Story 8-8, Epic 8, May 12, 2026)
   - The removal included: removal from `cli_interface/src/main.rs` (creation, parameter passing, send() call) and `windowing/src/window.rs` (field from WindowManager, initialization, parameter)
3. **Current wake-up mechanism:** Event loop is now driven entirely through `WindowCommand::RedrawRequested` proxy sends (`request_redraw()` → proxy path)
4. **Build verified:** `cargo check --all` passes cleanly with zero warnings

### Tests
- No code changes were made; no tests needed
- Story verification included confirming build passes with no unused-item warnings

### Verdict: DELIVERED — Correctly identified as duplicate of Epic 8 Story 8-8
The audit correctly found that the orphaned channel was already removed. Zero references remain on disk. The story artifact accurately documents the investigation path, git history trace, and root cause (duplicate story generation without cross-referencing Epic 8 artifacts).

---

## Summary

| Story | Priority | Effort | Status | Evidence |
|---|---|---|---|---|
| **12.5** | Low | Low (2-4h) | **DELIVERED** | Commit `2729bb6`; 8 new tests; adaptive pacing accumulator on disk (26 reference lines); all 4 code review patches applied |
| **12.6** | P3 | Medium-High (4-8h) | **DELIVERED** | Commit `75dd130`; new `project-x-config/` crate; 23 consolidated types; ~1658 lines duplicate code removed across 16 files |
| **12.7** | P3 | Trivial (1-2h) | **DELIVERED** | Metadata-only commit `b8e70d5`; correctly identified as duplicate of Epic 8 Story 8-8; zero references on disk |

**All three Group C stories are delivered.** No action items remain for this group.
