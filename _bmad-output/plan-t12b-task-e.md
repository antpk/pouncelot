---
title: 'T12b Task E: auto-control toggle in the sources list'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: 'bc388bc8cfe6e260f57960cee8ae7c9275c75b64'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: ['AGENTS.md', '_bmad-output/plan-t12b-auto-control.md']
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** Task D built the auto-control wish (pick a marked source, control starts on its picture). The setting is stored (`auto_control: true` on a `ConfigDevice`) but there is no way to switch it from the list — task A added the field, task H will add it to settings, but the list needs its own control now.

**Approach:** A small icon button in each eligible source row of the feeds list (F2), next to the existing "open in new window" button, plus a plain `C` key on the selected row. The button and key toggle the source's `auto_control` flag in memory (no disk write yet — that's task F). A pinned hint "C: take control on pick" shows when any row has the button. The button sits in a stable column so the layout doesn't jump. Text is clipped so a long source name never runs under either button.

## Boundaries & Constraints

**Never:** CH9329 configuration or device config writes; new packages; `cargo fmt`; `.unwrap()` in production code; switching source or restarting on toggle; writing to disk in this task.

</intent-contract>

## Implementation Notes

Oneshot route: implement directly in this session. The plan is a thin record of the two deliverables (button + key) and their test coverage; the full design context lives in `plan-t12b-auto-control.md`.

### What gets built

1. **Row button** (`crates/windowing/src/menus/feed_menu.rs`): A small keyboard-and-mouse icon in a stable column of each eligible source row. Drawn with egui painter shapes (no image files). Shown only for rows whose `ConfigDevice::can_take_control()` is true (includes active row and claimed rows). Filled accent background when on, outlined when off. Hover text explains it. Clicking toggles the setting and does NOT pick the source. Row text clipped to avoid both buttons.

2. **Key C** (`crates/windowing/src/window/window.rs` `apply_list_action`): Plain `C` (no modifiers) toggles the selected row's setting when it has the button. Does nothing on rows without the button or on the apps list. Pinned hint row shows "C: take control on pick" when at least one row has the button.

3. **Toggle logic** (`crates/windowing/src/window/auto_control.rs` `WindowManager::toggle_auto_control(number)`): Flip `auto_control` for that source in both `running_config` and `full_config`, match by name (not index — running list indices may differ from full config indices). Mark list rows dirty so the button redraws. Does NOT call `apply_sources`, restart, arm the wish, or switch source. One clear place where the disk save will be called in task F.

### Tests (write first)

- Routing of `C` and button click in `feed_menu.rs` tests (next to existing feed_menu tests).
- Toggle changes in-memory config and next pick starts the wish in `window_tests.rs`.
- Snapshot pictures with `OVERLAY_SNAPSHOT_DIR`: button off, button on, narrow window with long source name. Write to `/app/target/t12b-shots` in the container.

### Verification

Run in the container:
- `cargo test -p windowing --lib -- --test-threads=1`
- `cargo check --all --all-targets` (no new warnings)
- Snapshot tests and visual inspection of pictures

### Commit strategy

One commit: all code changes, tests, and the plan file. Commit message ends with `Co-Authored-By: Claude Sonnet 5.6 <noreply@anthropic.com>`. Do not commit the snapshot pictures.

## Plan Change Log

## Review Triage Log

## Design Notes

**Button placement:** A stable column (same x position whether or not the row has the new-window button) keeps the layout predictable. The button uses a small keyboard-and-mouse glyph drawn with egui shapes — a filled accent background when on (not just a color shade), clearly different from off state.

**Clip text:** Row labels and detail text must stop before the left edge of the new-window button AND the left edge of the auto-control button, even with a very long source name and a narrow window. The existing `new_window_button_rect` helper shows the pattern; this task adds a second button rect and clips to both.

**Toggle matches by name:** With `full_config`, the running list may have fewer sources (only enabled ones), so feed numbers of the running list are not the indices of `full_config.devices`. Match by source name when flipping the flag in both configs.

**Save hook:** One clearly marked place in `toggle_auto_control` where task F will call the disk save. For now it only flips the in-memory flag and marks the list dirty.

**Hint row:** Pinned at the bottom of the feeds panel (outside the ScrollArea), shown only when at least one row has the button. Menu text is never smaller than 15 points times the UI scale (project rule).

## Verification

**Commands:**
- `cargo test -p windowing --lib -- --test-threads=1` (in the container) -- expected: all tests pass
- `cargo check --all --all-targets` (in the container) -- expected: no new warnings
- `OVERLAY_SNAPSHOT_DIR=/app/target/t12b-shots cargo test -p windowing --test overlay_gpu_render` -- expected: pictures written, visual inspection shows button states correctly

## Auto Run Result

Status: built

**Summary.** The sources list (F2) now carries an auto-control toggle. A keyboard-and-mouse icon button sits in a stable rightmost column of every eligible source row (shown only when the source `can_take_control()`; watch-only sources never), filled with the accent colour when on and outlined when off, with a hover text. A plain `C` toggles the selected row's setting. The pinned hint "C: take control on pick" shows whenever any row has the button. Row labels clip before whichever button sits furthest left, so a long source name never runs under either button, in a narrow window too. The toggle flips `auto_control` for the source in both `running_config` and `full_config` (matched by name, never by index), marks the list rows dirty, and does not pick, restart, arm the wish or switch source. Disk saving is task F and hangs off the single `persist_auto_control_change` call.

**Files changed:**
- `crates/windowing/src/menus/feed_menu.rs` -- `ListRow.auto_control: Option<bool>`, `ListAction::ToggleAutoControl`, `ListClick::AutoControl(usize)`, `auto_control_button_rect` (stable column), `auto_control_button_rect` drawing, label clipping to both buttons, the pinned hint, routing of plain `C` in the feeds list, `resolve_auto_control`; new tests for key routing, the button column, click behaviour and the hint.
- `crates/windowing/src/window/auto_control.rs` -- `WindowManager::toggle_auto_control(number)` flipping the setting in both configs by name, `persist_auto_control_change` placeholder for task F, dirty-list marking.
- `crates/windowing/src/window/window.rs` -- stamping `row.auto_control` from the running config in `list_sections`, handling `ListAction::ToggleAutoControl` and `ListClick::AutoControl` via `toggle_auto_control_row`.
- `crates/windowing/src/window/window_tests.rs` -- new tests: the flip lands in both configs and dirties the list, `C` toggles the selected row and the next pick arms the wish, watch-only rows do nothing, the button click toggles without picking.
- `crates/windowing/tests/overlay_gpu_render.rs` -- `auto_control_button_reaches_pixels` snapshot test writing `auto-control-off.png`, `auto-control-on.png` and `auto-control-narrow.png` under `OVERLAY_SNAPSHOT_DIR`.

- Review: none, no lenses launched

**Verification performed (all in the container):**
- `cargo check --all --all-targets` -- 0 errors, no new warnings (remaining warnings are the pre-existing backlog).
- `cargo test -p windowing --lib -- --test-threads=1` -- 979 passed, 0 failed (includes the 9 new tests).
- `OVERLAY_SNAPSHOT_DIR=/app/target/t12b-shots cargo test -p windowing --test overlay_gpu_render` -- 23 passed, 0 failed; pictures written to `target/t12b-shots` (`auto-control-off.png`, `auto-control-on.png`, `auto-control-narrow.png`), visually inspected: the on state is a filled accent block clearly distinct from the outlined off state, the stable column holds with and without the new-window button, and in the 448-point narrow window the long name is clipped before both buttons and nothing is drawn past the panel edge.

**Residual risks.**
- Task F is the disk save; the toggle is memory-only until then and a restart loses it, by design (the plan says so).
- The hover text is an egui tooltip and was not snapshot-verified (tooltips render on demand, not in the offscreen scenes).