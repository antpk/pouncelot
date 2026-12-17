---
title: 'Sources list'
type: feature
ticket: '2'
created: '2026-12-17'
status: done
route: full
risk: medium
review: none
context:
  - _bmad-output/initiative-kvm-extension/tickets/epic-in-app-configuration/epic-in-app-configuration.md
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** epic 8 (in-app configuration), ticket 2 "Sources list".

The settings panel's Sources section lists every configured source in config order (the F2 and number-key order) and lets the user reorder, enable, duplicate, remove (with undo), rename and add sources. Card settings come in ticket 3.

## Boundaries

- Do not touch `input_forwarder` or any CH9329 code.
- No `.unwrap()` in production code; the panel only does work while open.

</frozen-after-approval>

## Code Map

- `windowing/src/sources_list.rs` (new): pure model: `move_up/down`, `duplicate`, `remove`/`undo_remove`, `toggle_enabled`, `add_placeholder`, `rename` (+ `rename_audio_key`), `enabled_number`, `tag`, `state_remap`.
- `windowing/src/settings_panel.rs`: `SourcesUi` state, `apply_sources_action`, `render_sources*` (list rows, buttons, detail pane), `commit_name`, `section_for_path`.
- `windowing/src/window.rs`: `refresh_panel_presence` feeds the green/grey dots from `FeedTable`.

## Tasks & Acceptance

- [x] Row: number among enabled sources, presence dot (green only when enabled and Up in the FeedTable), name, Card/Remote tag, enabled checkbox; disabled rows dimmed.
- [x] Move up/down buttons and Alt+Up/Alt+Down; Up/Down selects; click selects.
- [x] Duplicate ("Name (copy)", unique, inserted after); Remove with confirm; one-level Undo until Save or Discard.
- [x] Name field in the detail pane (commits on Enter, focus loss, any list action and Save) with `rename_audio_key` migration; empty/duplicate names are refused with an inline message.
- [x] Detail pane placeholder "Card settings — coming in the next story"; "+ Add source" adds a disabled "New source" with empty `by_id`, which `validate_all` flags.
- [x] Unit tests (sources_list, panel, window) and GPU snapshot `settings-sources.png` (`overlay_gpu_render::settings_sources_section_reaches_pixels`).

## Verification

- `make native-check`, `make native-test`.
- `OVERLAY_SNAPSHOT_DIR=/tmp/claude-1000/png make native-test` writes `settings-sources.png`; reviewed.

## Design Notes

Row clicks and buttons only queue a `SourcesAction`; the list is mutated after the widgets are laid out. A pending rename is committed against the row it was loaded for before any action mutates the list, so reordering while the field has focus cannot rename the wrong source. Duplicating a capture source copies its `by_id`, which validation flags until ticket 3 can edit it.
