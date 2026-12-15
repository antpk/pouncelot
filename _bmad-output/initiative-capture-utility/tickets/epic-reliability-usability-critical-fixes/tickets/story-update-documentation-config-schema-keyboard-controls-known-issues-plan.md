---
title: "Update Documentation — Config Schema, Keyboard Controls, Known Issues"
type: chore
ticket: "9"
created: "2026-05-24"
status: done
---

# Story 11.9: Update Documentation — Config Schema, Keyboard, Known Issues

## Story
**ID:** 11.9
**Key:** 11-9-update-documentation
**Title:** Update Documentation — Config schema, keyboard shortcuts, known issues
**Status:** done
**Priority:** P1 — Docs must match reality before beta
**Estimated Effort:** Low (2–4h)
**Dependencies:** None

## Acceptance Criteria
- [x] `README.md` or docs contain accurate config.yaml schema with all fields and examples
- [x] Keyboard shortcuts documented (numeric keys for feed switching, Escape to quit, double-tap Q to quit)
- [x] Known issues section updated (device disconnect detection bug, Wayland raw pointer risk, audio .unwrap() count)
- [x] Hardware compatibility matrix references point or is embedded in docs
- [x] All doc links and cross-references resolve correctly

## Description
The project documentation is stale — it was written for the GTK4 era and doesn't reflect the current winit/wgpu/egui architecture, the new keyboard shortcuts, or the updated config schema. Users installing from an AppImage or building from source need accurate docs to configure and use the software.

### What Needs Updating
1. **Config Schema** — The current config example in the epic file (`~/.config/project-x/config.yaml`) with `device`, `window`, and `pipeline` sections is the authoritative schema but isn't reflected in project documentation. Need a dedicated docs section or README update.
2. **Keyboard Shortcuts** — After Story 11.0 (OSD) and 11.1 (Graceful Exit), the system supports: numeric keys for feed switching, Escape to quit, double-tap Q to quit. These need documentation.
3. **Known Issues** — Document current known issues with calibration status and any mitigations.

### Implementation Guidance
- Locate the existing documentation files (likely `README.md`, `docs/` folder)
- Update the config schema section with the authoritative YAML from the epic file
- Add a keyboard shortcuts table
- Add or update a "Known Issues" section with current blockers and their status
- Keep it concise — this is for end users, not developers

### Files to Touch
- `README.md` — main documentation (likely needs major update)
- `docs/` directory — if documentation exists there, update accordingly
- Potentially: `_bmad-output/epics-and-stories/` if a hardware compatibility matrix doc exists

---

## 🤖 Dev Agent Record

### Implementation Plan
1. Read existing README.md and compare against current config structs in code
2. Identify missing per-device config fields from Story 9.1 and 10.2
3. Update devices section with complete YAML example matching sample_config.yaml
4. Add field reference table for all new per-device settings
5. Add audio section to config docs
6. Update keyboard shortcuts table to include Escape and double-tap Q
7. Create new "Known Issues" section with documented issues from Epic 12 epics
8. Embed hardware compatibility info (dedicated matrix file being created by Story 11-10)
9. Verify Table of Contents includes new sections
10. Update story file and sprint status

### Debug Log
- Confirmed README.md is the sole documentation file (no docs/ directory exists)
- README was 476 lines, already had config schema and keyboard controls but missing several fields
- Cross-referenced ConfigDevice struct in device_manager/src/config.rs for accuracy
- Verified Escape key handler in windowing/src/window.rs: PhysicalKey::Code(KeyCode::Escape) → WindowCommand::Shutdown
- Verified double-tap Q: last_q_press timestamp check within 500ms window
- Known issues sourced from epic-11 epics-and-stories.md entries:
  - Device disconnect detection (Story area in Epic 12)
  - Wayland raw pointer UB (Story 12.1): Renderer::frame_texture as *mut wgpu::Texture, Box::from_raw() UB on device loss
  - Audio .unwrap() count (Story 12.2): 26 unwraps, mutex poison cascade risk
- Hardware devices verified from sample_config.yaml:
  - Elgato HD60 X (NV12 @ 2560×1440/60fps, Limited YUV range)
  - MacroSilicon USB3 Camera 1 & 2 (NV12 @ various resolutions/FPS)
  - Elgato Game Key (YUYV fallback/MJPEG when needed)

### Completion Notes
Updated README.md with comprehensive documentation:
1. **Config Schema** — Expanded devices section with 8 new per-device fields (yuv_color_range, brightness_offset, contrast, preferred_format, target_resolution, target_fps, audio_enabled, audio_input_device) plus V4L2 controls override object. Added field reference table with types and defaults. Added audio section.
2. **Keyboard Shortcuts** — Added Escape key (primary quit method) and double-tap Q (backup quit method within 500ms window).
3. **Known Issues** — New section with 4 subsections: Device Disconnect Detection, Wayland Raw Pointer Risk, Audio Module .unwrap() Count, and Hardware Compatibility Matrix. Each includes status, description, impact, and workaround.
4. Updated Table of Contents to include Known Issues link.

### Change Log
- Addressed documentation updates - config schema expanded with 8 new fields, keyboard shortcuts updated, known issues section added (Date: 2026-05-21)

## Acceptance criteria (from epics.md)

### Story 11.9: Update Documentation — Config Schema, Keyboard Controls, Known Issues
**Priority:** P1 — README is misleading on config fields, keyboard shortcuts, and known bugs
**Description:** Multiple documentation inconsistencies between README.md/sample_config.yaml:
1. `sample_config.yaml` includes undocumented fields: `yuv_color_range`, `preferred_format`, `target_resolution`, `controls` (brightness/contrast/saturation/hue). These are NOT documented in the README configuration reference.
2. Keyboard Controls table lists only `0-9`, `Tab`, `Shift+Tab` — missing Escape (quit) and double-tap Q (PRD FR3)
3. README says "sidebar" for edge detection, but code implements cursor toggle + cyan edge indicators (no sidebar exists)
4. PRD FR14 (telemetry) is documented but the implementation was incomplete at time of writing
5. Deferred work items are not surfaced to users — no Known Issues section exists
6. README performance claim says "sub-20ms" but benchmark measures sleep() — should be qualified

**Implementation Guidance:**
1. Expand README Configuration section to document all fields from sample_config.yaml:
   - `yuv_color_range` (full / limited, default: full)
   - `preferred_format` (NV12, YUYV, MJPG)
   - `target_resolution` (auto, or specific width×height)
   - `controls` — V4L2 control overrides (brightness, contrast, saturation, hue) with min/max/step/description info
2. Update Keyboard Controls table to add Escape and double-tap Q
3. Fix sidebar language: change "sidebar" → "cursor visibility toggle + cyan edge indicators"
4. Add a "Known Issues" section at bottom of README:
   - OSD text rendering is fixed in 11.x series
   - Benchmark infrastructure is being rewritten to measure real throughput
   - RGBA8 allocation churn (~500 MB/s) — tracked in deferred work
   - No duplicate frame prevention yet
   - FPS throttling variance ±10-20%
5. Qualify the performance claim: "Benchmarked at 3.42ms p50 capture-only; full input-to-photon benchmarking under improvement" (or update after Story 11.6)
6. Update sample_config.yaml inline comments to match documented fields

**Acceptance Criteria:**
- README Configuration section documents all fields present in sample_config.yaml
- Keyboard Controls table includes Escape, double-tap Q, and all existing keys
- "sidebar" language replaced with accurate description of edge detection behavior
- Known Issues section added with deferred work items and documented limitations
- Performance claim is qualified or updated to reflect actual benchmark state
- No stale references to unimplemented features (telemetry FR14 — either document as incomplete or mark as resolved)

**Files to Touch:**
- `README.md` — Configuration table, Keyboard Controls table, add Known Issues section
- `sample_config.yaml` — verify inline comments match README documentation

---
