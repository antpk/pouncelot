---
title: 'T12b task D1: the auto-control wish (pick starts control)'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: 'f6f3288'
route: oneshot
route_source: auto
risk: medium
review: ''
review_source: ''
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: ['AGENTS.md', '_bmad-output/plan-t12b-auto-control.md']
warnings: []
deferred: []
---

# Task D1 — the wish (first half of plan task D)

Parent plan: `_bmad-output/plan-t12b-auto-control.md` (task D). This file is the
D1 plan; the parent plan is not edited. Cancelling the wish (keys, clicks, focus
loss, another source) is task **D2** and is NOT done here.

## Intent

When the user **picks** a source whose config has `auto_control: true`, control
starts by itself once that source's picture is on screen and it accepts input.
A pick is: a number key, a click/Enter on a feeds-list row, "open in new window"
(later, task G). Tab cycling and stdin `feed N` are **not** picks.

## Working notes

### State (in `WindowManager`, `window/window.rs`)

- `auto_wish: Option<AutoWish>` — `AutoWish { deadline: Instant, had_focus: bool }`,
  defined in the new `auto_control.rs`.
- `picture_seq: u64` — the `switch_seq` of the newest stored frame (task C).
- `feed_seq: u64` — the `switch_seq` the newest switch to the active source
  carried; a picture counts only at or above it.
- `picture_live: bool` — a picture of the active source is on screen.

Wiring:

- `handle_frame`: `picture_seq = frame.switch_seq`, `picture_live = true`.
- `picture_stopped()` and the `last_frame = None` site in `apply_saved_config`:
  `picture_live = false`.
- `change_feed_state`: `auto_wish = None`, `feed_seq = 0`.
- `switch_feed`: when the index really changed, after `send_capture_command`,
  `feed_seq = self.switch_seq`. Re-picking the shown source leaves it.

### New file `window/auto_control.rs`

Declared in `window.rs` with `#[path = "auto_control.rs"] mod auto_control;`,
same style as `forward_flow` / `clipboard_flow` / `welcome_flow`. Holds
`impl WindowManager` methods and `pub(crate) const AUTO_CONTROL_WAIT: Duration =
Duration::from_secs(15);`.

- `pick_feed(number, now)` — ignore an out-of-range number; `switch_feed(number)`;
  `arm_auto_control(now)`.
- `arm_auto_control(now)` — clear the wish first; arm only when control is not
  active, no modal is open, and the active running source
  (`crate::live_apply::runtime_devices(&self.running_config)[self.active_feed]`)
  has `auto_control` and `can_take_control()`. Deadline `now + AUTO_CONTROL_WAIT`,
  `had_focus = self.focused`.
- `poll_auto_control(now)` — called in `about_to_wait` right after
  `poll_control_connection`. No wish → return. Drop the wish when control is
  already active, a list/settings/welcome is open, the window is being dragged
  (`bar_press == BarPress::Dragging`), `now > deadline`, or the overlay waits for
  a password. Not focused → keep waiting. Otherwise `had_focus = true` and start
  only when **all** hold: `picture_live`, `picture_seq >= feed_seq`,
  `source_connected()` and `can_control()`, and — for a source that is not a
  local device (`caps().local_device == false`) — `network_streaming ==
  Some(true)`. Then clear the wish and `set_kvm_state(KvmState::Active)`.

### Command and senders

- New `WindowCommand::PickFeed(usize)` (1-based, like `SwitchFeed`), dispatched
  in `handle_window_command` to `pick_feed(n, Instant::now())`.
- Number keys (`InputEvent::FeedSwitch` in `handle_keyboard_input`) and the list
  row (`pick_list_row`, `Pick::Feed`) send `PickFeed`.
- `CycleNext` / `CyclePrev` (Tab, Shift+Tab) and stdin keep `SwitchFeed`.

### Tests (`window/window_tests.rs`, `now` passed in, never sleep)

1. Pick of a marked source starts control only after a frame with a new enough
   `switch_seq`; a frame of the old switch number does not start it.
2. An unmarked source never starts it.
3. A watch-only source (no `can_take_control()`) never starts it.
4. Re-pick of the shown marked source: live picture → starts at once; stopped
   picture → waits.
5. A network source waits for `Streaming`.
6. `SwitchFeed` (cycling/stdin path) and a rejected switch never start it.
7. After 15 s + 1 ms nothing starts.
8. An unfocused window waits and starts after focus.
9. After the user stops control it stays off until picked again.
10. The number key and the list row really send `PickFeed` (tested through the
    seams the existing tests use: `input_manager.process_key` → `InputEvent`,
    and the command dispatch).

## Verification

In the build container only:

```
<run in the build image> 'cargo test -p windowing --lib -- --test-threads=1 && cargo check --all --all-targets'
```

No `.unwrap()` in production code; no `cargo fmt` over whole files; production
code under ~120 lines.

## Implementation Notes

- New `crates/windowing/src/window/auto_control.rs` (98 lines): `AUTO_CONTROL_WAIT`
  (15 s), `AutoWish { deadline, had_focus }`, `pick_feed`, `arm_auto_control`,
  `poll_auto_control` exactly as planned; declared in `window.rs` as
  `#[path = "auto_control.rs"] mod auto_control;`.
- Wiring in `window.rs`: fields `auto_wish` / `picture_seq` / `feed_seq` /
  `picture_live` (initialised in `new()`); `handle_frame` records
  `picture_seq = frame.switch_seq` and `picture_live = true`; `picture_stopped()`
  and the `last_frame = None` site of `apply_saved_config` set `picture_live =
  false`; `change_feed_state` clears the wish and `feed_seq`; `switch_feed` sets
  `feed_seq = self.switch_seq` only when the index really changed; new
  `WindowCommand::PickFeed(usize)` dispatched to `pick_feed(n, Instant::now())`;
  the number keys (`InputEvent::FeedSwitch`) and the feeds-list row
  (`Pick::Feed`) send `PickFeed`; `CycleNext`/`CyclePrev` (Tab) and stdin keep
  `SwitchFeed`; `about_to_wait` calls `poll_auto_control` right after
  `poll_control_connection`.
- Test seams: the number key is driven through `input_manager.process_key` and
  the list row through `feed_menu::resolve_pick` over `wm.list_sections`
  (winit's `KeyEvent` and `EventLoopProxy` cannot be built in a test), and both
  senders' shared command through `WindowAppHandler::handle_window_command`
  (`PickFeed`) — the seams the existing keyboard and list tests use. All 10
  tests pass `now` in; no sleeping.

## Plan Change Log

- 2026-12-29: one compile fix, no behaviour change —
  `runtime_devices(&self.running_config)` returns a temporary
  `Vec<&ConfigDevice>`, so `.get()` on it was E0716; the vector is now bound to
  a local in `arm_auto_control` and `poll_auto_control`.

## Review Triage Log

- None: route `oneshot`, review `none`.

## Design Notes

## Verification

In the build container only:

```
<run in the build image> 'cargo test -p windowing --lib -- --test-threads=1 && cargo check --all --all-targets'
```

- `cargo test -p windowing --lib`: **958 passed, 0 failed**, including all 10
  new Task D tests (`pick_of_a_marked_source_starts_control_on_its_own_picture`,
  `an_unmarked_source_never_starts_control`,
  `a_watch_only_source_never_starts_control`,
  `repicking_the_shown_source_starts_at_once_or_waits_for_a_picture`,
  `a_network_source_waits_for_its_stream`,
  `plain_switches_and_rejected_switches_never_start_control`,
  `the_wish_expires_after_the_wait_and_nothing_starts`,
  `an_unfocused_window_waits_and_starts_after_focus`,
  `stopped_control_stays_off_until_picked_again`,
  `number_keys_and_list_rows_send_a_pick_feed`).
- `cargo check --all --all-targets`: finished; **0 warnings from `windowing`**
  (the pre-existing backlog warnings in `pouncelot-config` / `cli_interface`
  are untouched).
- Production code: 98 lines, no `.unwrap()`; `cargo fmt` was not run.