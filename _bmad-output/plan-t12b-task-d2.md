---
title: 'T12b task D2: the wish cancels (other actions stop auto-control)'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: '419e8b5'
route: oneshot
route_source: auto
risk: medium
review: ''
review_source: ''
lenses_ran: []
review_loop_iteration: 0
context: ['AGENTS.md', '_bmad-output/plan-t12b-auto-control.md']
---

# Task D2 — cancelling the wish (second half of plan task D)

Parent plan: `_bmad-output/plan-t12b-auto-control.md` (task D, the case table is
the rule). D1 (`plan-t12b-task-d1.md`) built the wish; this task makes every
other user action and state change CANCEL it. Safety rule: when in doubt,
control must NOT start.

## Items

### Item 1 — user input cancels

- `WindowManager::cancel_auto_wish()` in `window/auto_control.rs`: clears
  `auto_wish`.
- Called from `window_event` in `window.rs` BEFORE the event is handled, for:
  - a mouse button PRESS (any button; releases and moves do not cancel),
  - a mouse wheel event,
  - a key press that is not a repeat and not synthetic.
- winit's `KeyEvent` cannot be built in a test, so the key decision lives in
  `auto_control::key_cancels_wish(pressed, repeat, synthetic) -> bool`
  (plain values, tested directly). The `KeyboardInput` arm now matches every
  event and ignores synthetic ones exactly as before (they fell through to the
  catch-all arm previously).
- The pick itself arrives later as `WindowCommand::PickFeed` through the event
  loop proxy, so the click or Enter that made the pick does not cancel it.
- Focus: in `set_focused(false)`, cancel only when the wish has
  `had_focus == true` (a new window that never had focus keeps waiting).
  `set_focused(true)` while a wish exists sets `had_focus = true`, so focus
  gained and lost again before the next poll also cancels.

### Item 2 — other state cancels

The wish is cleared by:

- opening a list (feeds or apps) — the `ListAction::Open` arm of
  `apply_list_action` (the only path that calls `list_menu.open`),
- opening the settings panel — top of `open_settings_panel` (covers every
  caller, key and bar alike),
- opening the welcome page — `show_welcome` in `welcome_flow.rs`,
- `set_kvm_state` with any new state (after the same-state early return), so
  when the user stops control it stays off until they pick again,
- `apply_sources` (source list changed),
- `set_network_status(Some(NetworkFeedStatus::PasswordNeeded))` — cancel at
  once, so control does not start after the password is typed.

In `apply_sources`, when the active source changed OR its endpoint changed
(the existing `active_changed` / `endpoint(...)` checks), also set
`picture_live = false`, so an old computer's picture can never count for a
later pick.

### Cleanup

`poll_auto_control` called `runtime_devices` (allocates) on every tick while a
network source is not yet streaming. `AutoWish` now stores `local_device`
(whether the source is a local device) captured at arm time; the poll reads
the flag instead.

## Tests (`window/window_tests.rs`, next to the D1 tests, `now` passed in,
no sleeping)

One per trigger; each shows the wish WOULD have started control without the
trigger (re-pick after the trigger starts control at the same state):

1. `a_mouse_button_press_cancels_the_wish` (via `cancel_auto_wish`, the seam
   `window_event` uses; the event itself needs winit).
2. `a_mouse_wheel_cancels_the_wish` (same seam).
3. `only_a_real_key_press_cancels_the_wish` (truth table of
   `key_cancels_wish`).
4. `losing_focus_after_having_it_cancels_the_wish`.
5. `a_window_that_never_had_focus_survives_losing_focus` (and focus gained
   marks `had_focus`, so a later loss cancels).
6. `opening_a_list_cancels_the_wish`.
7. `opening_the_settings_panel_cancels_the_wish`.
8. `opening_the_welcome_page_cancels_the_wish`.
9. `a_new_kvm_state_cancels_the_wish` (user toggles control by hand, stops
   it: stays off until picked again).
10. `apply_sources_cancels_the_wish` (same list).
11. `an_apply_that_moves_the_source_invalidates_its_picture` (endpoint
    changed: re-pick does not start on the old picture; a new frame does).
12. `a_password_request_cancels_the_wish`.

## Verification

In the build container only:

```
sh <scratchpad>/pc.sh 'cargo test -p windowing --lib -- --test-threads=1'
cargo check --all --all-targets   # no new warnings
```

No `.unwrap()` in production code; never `cargo fmt`; no new packages; commit
locally, do not push.

## Implementation Notes

- `window/auto_control.rs`: `AutoWish` gains `local_device` (captured at arm
  time from `source.caps().local_device`); new `cancel_auto_wish()` and the
  free function `key_cancels_wish(pressed, repeat, synthetic)`. The
  `runtime_devices` allocation per poll tick is gone — the poll reads the
  stored flag.
- `window.rs`: `set_focused` cancels on focus loss only when the wish has
  `had_focus`, and marks `had_focus` on focus gain; `set_kvm_state` (after the
  same-state early return), `open_settings_panel` (top), the `ListAction::Open`
  arm of `apply_list_action`, `apply_sources` and
  `set_network_status(Some(PasswordNeeded))` all cancel. `apply_sources`
  additionally sets `picture_live = false` when `active_changed` or the
  endpoint changed. `window_event` cancels on mouse-button PRESS (any button),
  on every wheel event, and on a real key press via `key_cancels_wish`; the
  `KeyboardInput` arm now matches synthetic events too and ignores them exactly
  as before (they fell through to the catch-all arm previously).
- `welcome_flow.rs`: `show_welcome` cancels.
- One compile fix during verification: an unused `mut` in a new test (warning
  removed; no behaviour change).

## Review Triage Log

- None: route `oneshot`, review `none`.

## Verification

In the build container only (`pc.sh`):

- `cargo test -p windowing --lib -- --test-threads=1`: **970 passed,
  0 failed**, including all 12 new Task D2 tests (`a_mouse_button_press_cancels_the_wish`,
  `a_mouse_wheel_cancels_the_wish`, `only_a_real_key_press_cancels_the_wish`,
  `losing_focus_after_having_it_cancels_the_wish`,
  `a_window_that_never_had_focus_survives_losing_focus`,
  `opening_a_list_cancels_the_wish`, `opening_the_settings_panel_cancels_the_wish`,
  `opening_the_welcome_page_cancels_the_wish`, `a_new_kvm_state_cancels_the_wish`,
  `apply_sources_cancels_the_wish`,
  `an_apply_that_moves_the_source_invalidates_its_picture`,
  `a_password_request_cancels_the_wish`).
- `cargo check --all --all-targets`: **0 warnings from `windowing`** (the
  pre-existing backlog warnings in other crates are untouched).
- Production code: no `.unwrap()`; `cargo fmt` was not run; no new packages.

Every case of the parent plan's cancel row ("any key, mouse press or wheel in
the window; focus lost; list, settings, welcome open; another source; password
needed; 15 s pass") is covered by a test, except the winit-level event wiring
itself (mouse press/wheel and the key path are tested through the seams the
existing tests use: `cancel_auto_wish` and `key_cancels_wish`; a winit
`KeyEvent`/`WindowEvent` cannot be built in a test). The 15 s pass and
"another source" (rejected switch / cycling) rows were covered by D1.