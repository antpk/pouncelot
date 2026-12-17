---
title: 'Global settings sections'
type: feature
ticket: '6'
created: '2026-12-17'
status: done
route: full
review: none
context:
  - _bmad-output/initiative-kvm-extension/tickets/epic-in-app-configuration/epic-in-app-configuration.md
---

## Intent

Ticket 6 (epic 8): Display, Input & hotkeys, Audio and Advanced sections of the settings panel, editing the working `AppConfig` and reporting changes so the panel marks itself dirty. Branch `feat/settings-global-sections`.

## Boundaries

- All section UI lives in `windowing/src/settings_sections.rs`; `settings_panel.rs` only dispatches. Sources, Save/Restart and the footer belong to another branch.
- No `input_forwarder` or CH9329 changes. No `.unwrap()` in production code.

## Code Map

- `windowing/src/settings_sections.rs` (new): `render_display/input/audio/advanced`, `Binding`, `SectionsState`, pure `binding_string`, `classify_capture`, `binding_conflicts`, `set_edge`, `set_optional_text`, `section_errors`.
- `project-x-config/src/lib.rs`: `normalize_key_binding`, `KEY_BINDING_KEYS`, `InputConfig::validate_key_bindings`, hooked into `validate_all` (path `input.<field>`, cycling keys `input.cycling.next_key`/`prev_key`).
- `windowing/src/settings_panel.rs`: dispatch, `is_capturing`, `capture_key`, `arm_capture`; `window.rs` `route_panel_key`: armed capture takes every key first.

## Design Notes

- Parser: `parse_key_name` stays in windowing. The config crate cannot depend on windowing, so it gets its own minimal syntax check (`normalize_key_binding`, also canonicalizing aliases for conflict detection); a windowing test asserts the two agree.
- Key capture: while a field is armed, `route_panel_key` hands the raw winit `KeyCode` and modifiers to `SectionsState::capture_key` and returns, so F-keys and Tab (unmapped or focus-moving in egui) bind instead of acting. Esc cancels only the capture, Backspace restores the default; one modifier max (the syntax allows one).
- Validation errors come from `validate_all`, filtered by path prefix per section, hotkey errors inline under the field.
- Numeric ranges mirror `PipelineConfig::validate` and `AudioConfig::validate`.
- The config path row of Advanced is skipped: the panel does not know it yet (render_advanced takes `Option<&Path>`).

## Tasks

- [x] Config: hotkey validation in `validate_all` + tests.
- [x] Sections file, panel dispatch, capture routing.
- [x] Tests: key-to-string round trip, conflicts, capture state, unchanged-render change detection, window routing, GPU snapshots (`settings-input.png`, `settings-advanced.png`).

## Verification

`make native-check`, `make native-test`; `OVERLAY_SNAPSHOT_DIR=/tmp/claude-1000/png make native-test` writes the PNGs.
