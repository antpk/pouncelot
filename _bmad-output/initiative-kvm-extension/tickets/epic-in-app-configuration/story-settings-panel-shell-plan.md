---
title: 'Settings panel shell'
type: feature
ticket: '1'
created: '2026-12-17'
status: done
baseline_revision: 'b3516cf'
route: full
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context:
  - _bmad-output/initiative-kvm-extension/tickets/epic-in-app-configuration/epic-in-app-configuration.md
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** R1, R4 (epic 8), ticket 1 "Settings panel shell".

Users edit `config.yaml` by hand. Add a modal egui settings panel (windowing) reachable from `input.settings_key` (F12), a clickable "Settings F12" top-bar hint and a last "+ Add or edit sources..." row in the F2 list. Opening pauses KVM forwarding like a feed switch; while open every key belongs to egui.

**Scope of this build (branch feat/settings-panel-shell):** everything in ticket 1 EXCEPT saving to disk and "Restart now" (finished on feat/settings-save-sources). Save is a `PanelAction::SaveRequested` that the caller only logs.

## Boundaries

- Do not touch `ConfigDevice`, `device_manager/src/config.rs`, `input_forwarder` or any CH9329 code.
- No `.unwrap()` in production code; the panel renders only while open; no per-frame work on the winit hot path when closed.

</frozen-after-approval>

## Code Map

- `project-x-config/src/lib.rs` `InputConfig.settings_key` (default "F12"); `windowing/src/input.rs` runtime mirror; `cli_interface/src/main.rs` wiring + `wm.set_app_config`.
- `windowing/src/settings_panel.rs` (new): `SettingsPanel` state machine, render, `settings_key_opens`, `classify_panel_key`, `egui_key`.
- `windowing/src/feed_menu.rs`: `Pick::OpenSettings`, `settings_section()`; `overlay.rs`: `BarHits.settings`, Settings hint; `window.rs`: entry points, KVM pause, key routing.

## Tasks & Acceptance

- [x] `settings_key` config field, default F12, parsed like `feed_menu_key`; in `sample_config.yaml`.
- [x] `SettingsPanel`: open/close, dirty working copy, confirm Save / Discard / Keep editing, six sections; Display has a TextEdit (empty = None) and a cursor_dot checkbox; other sections "coming soon".
- [x] Entry points: settings key (KVM off only), top-bar hint click, F2 list last row.
- [x] Open pauses KVM (`set_kvm_state(Passive)`: ToggleForward(false) + ReleaseAll, mouse reset), close restores.
- [x] Key routing while open: Esc requests close, Ctrl+S requests save, all else to egui; no local shortcut, gesture or sink call.
- [x] Tests (config, input, panel state machine, window KVM/keys/list row, overlay hint) and `overlay_gpu_render` PNG of the open panel.
- [x] Save on a worker thread (`windowing/src/config_save.rs`: `spawn_save`/`run_save`) via `save_config`, inline `validate_all` errors mapped to sections (Save disabled while any), "Overwrite / Cancel" prompt when `changed_since` fires, footer "Saved · Restart now" (re-exec `$APPIMAGE` else `current_exe` after the normal shutdown, in `cli_interface/src/main.rs`), `state.yaml` remapped with `remap_active_feed` + `save_state`. Done on branch feat/settings-save-sources.

## Verification

- `make native-check`, `make native-test` (single-threaded).
- `OVERLAY_SNAPSHOT_DIR=<dir> make native-test` writes `settings-panel.png`; reviewed.

## Design Notes

Panel keys bypass the repeat filter so text fields get key repeats. Dirty is recomputed (YAML fingerprint) only after an edit. `list_open()` now also covers the panel, so wheel/click/cursor/redraw logic treats it as a modal.
