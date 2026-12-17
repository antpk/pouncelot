---
title: 'Overlay Top Bar with Feeds and Apps Lists'
type: feature
ticket: 5
created: '2026-12-17'
status: built
baseline_revision: 'acf6e1e67db36eb035d40cb42d226b5a308b842d'
route: 'full'
route_source: 'auto'
risk: 'medium'
review: 'none'
review_source: 'auto'
lenses_ran: []
review_loop_iteration: 0
context:
  - '_bmad-output/initiative-remote-stream/architecture-remote-stream.md'
  - 'AGENTS.md'
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** R6

**Problem:** The overlay's info panel is a small top-right box that is hard to read, there is no list of feeds, and the app menu is an unstyled centred window on F9.

**Approach:** Replace the OSD panel with a full-width top status bar ("option C") that keeps the OSD's triggers, timeout and fade; add an F2 feeds drop-down under its left end and move the apps list to an F3 drop-down under its right end, both sharing one list widget and one open-list state. Overlay sizes grow about 1.6x.

## Boundaries & Constraints

**Always:** AGENTS.md rules. No HTTP/TCP/DNS/disk on the winit thread; feed names/kinds are passed in at startup, presence and reachability arrive over a channel. Only one list open. Pointer clicks reach egui through `pending_egui_events`. With KVM forwarding active a list hotkey never opens a list. Missing config fields fall back to defaults.

**Never:** No change to CH9329 code, to the capture thread's feed or app switch lifecycle, or to KVM forwarding rules. No new dependencies. No AppImage, no runs against real hosts (the real-host check is the user's). Packaging and docs belong to 5.3.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| R6-01 | Grouping | feeds [card A, net B, card C] | "Capture cards": 1 A, 3 C; "Network (Sunshine)": 2 B; empty groups get no header | n/a |
| R6-02 | Active row | active feed index 1 | only the row of feed 2 is active; it is the initial selection | stale index: no active row, first row selected |
| R6-03 | Open | KVM off, F2 (or F3 on a GameStream feed with an app list) | that list opens, the other closes | F3 without an app list is consumed, nothing opens |
| R6-04 | KVM on | no list open, F2/F3 | key is forwarded to the target | n/a |
| R6-05 | KVM on, list open | F2/F3 | the open list closes; no list opens | n/a |
| R6-06 | Navigate | list open, ↑/↓/Enter/Esc | selection wraps; Enter picks; Esc closes without quitting the app | empty list: Enter does nothing |
| R6-07 | Pick feed | Enter or click on row n | list closes, `WindowCommand::SwitchFeed(n)` (1-based) is sent | proxy missing: log, no panic |
| R6-08 | Pick app | Enter or click on another app | list closes, title goes over `app_switch_tx`; picking the current app only closes | send failure logged |
| R6-09 | Dots | card present / absent; host probe ok / refused or timed out | green / grey; no result yet: hollow grey ring | DNS failure = unreachable |
| R6-10 | Config | fields omitted / custom | `feed_menu_key` = F2, `app_menu_key` = F3 / custom name incl. `Shift+F6` honoured | unknown name: warn, hotkey disabled |
| R6-11 | Bar visibility | trigger, 3 s idle / list open | shows then fades as the OSD did / stays opaque until the list closes | n/a |

</frozen-after-approval>

## Code Map

- `windowing/src/overlay.rs` -- `Overlay`, `render_osd_panel` (replaced by the bar), `osd_alpha`/`show_osd` (kept as is), pills, flash, error panel, telemetry. `OsdInfo` keeps resolution/format; the feed name becomes a setter so it is right before the first frame of a new feed.
- `windowing/src/app_menu.rs` -- `AppMenuState` keeps list data only; `open`/`toggle` move to the shared menu state; `render_menu` goes away. `filter_and_order` unchanged (used by cli_interface).
- `windowing/src/window.rs` -- hotkey block at the top of `handle_keyboard_input`; `MouseInput` KVM gate and `pending_egui_events`; `MouseWheel` (egui path pushes via `input_mut`, which is lost — queue it while a list is open); `render()` `run_ui` closure; `about_to_wait` repaint-while-open and channel draining; `update_cursor_visibility`; `switch_feed`; `SetAppList` arm; `key_to_egui_event` becomes unused.
- `windowing/src/input.rs` -- runtime `InputConfig`, `from_app`, `parse_key_name` (already parses F1–F12 and `Shift+` prefixes; `Modifier::matches`).
- `project-x-config/src/lib.rs:737` -- YAML `InputConfig` and `default_app_menu_key`.
- `device_manager/src/monitor.rs` -- `DeviceMonitor::start` records initial states silently and calls `on_state_change` only on transitions; the window needs initial states too.
- `cli_interface/src/main.rs:1554-1654` -- builds `input_config`, `WindowManager`, registry and monitor. `GameStreamConfig { host, port (default 47989), codec }` supplies probe targets and codec labels.
- `windowing/tests/overlay_gpu_render.rs` -- offscreen wgpu render + PNG pattern.

## Tasks & Acceptance

**Execution:**
- [x] `project-x-config/src/lib.rs` -- add `feed_menu_key` (default "F2"), change `app_menu_key` default to "F3", default tests -- R6-10
- [x] `windowing/src/input.rs` -- carry `feed_menu_key` through the runtime config -- R6-10
- [x] `device_manager/src/monitor.rs` -- `on_presence` callback: every device's state once at start, then each transition; test -- R6-09
- [x] `windowing/src/feed_menu.rs` -- new: feed info, status store, grouping, open-list state, hotkey routing, navigation, list renderer, per-host probe workers; unit tests -- R6-01..R6-09
- [x] `windowing/src/app_menu.rs` -- reduce to app-list data + row building; adapt tests -- R6-03, R6-08
- [x] `windowing/src/overlay.rs` -- top bar replacing the OSD panel, scale factor, bigger pills/flash/error, toggle pill below the bar, fps meter, pinned state; unit tests -- R6-11
- [x] `windowing/src/window.rs`, `windowing/src/lib.rs` -- wire feeds, status channel, hotkeys, nav, picks, clicks on the bar hints, wheel, cursor visibility -- R6-03..R6-08
- [x] `cli_interface/src/main.rs` -- build the feed list from config, create the status channel, hook the monitor's presence callback into it -- R6-01, R6-09
- [x] `windowing/tests/overlay_gpu_render.rs` -- PNG dumps of bar, feeds list, apps list at 1920x1080 -- visual review

**Acceptance Criteria:**
- R6: WHEN the OSD would have been shown before this change, the system shall show the top bar with the same timeout, fade and KVM edge suppression.
- R6: WHEN a list opens, the system shall request reachability probes without blocking and shall perform DNS and TCP connect on worker threads only.
- R6: WHEN the render tests run with a wgpu adapter and `OVERLAY_SNAPSHOT_DIR` set, the system shall write `top-bar.png`, `feeds-list.png` and `apps-list.png`.
- Real-host check on my-desktop (user, deferred).

## Implementation Notes

- Implemented directly: this session was itself the delegated implementation sub-agent, so no coding subagent was launched.
- The bar's feed-name and "Apps" areas are clickable and go through the same routing as the hotkeys.
- `key_to_egui_event` was removed; no keyboard events go to egui any more.
- `make native-test`: 757 passed, 0 failed, 5 ignored. PNGs written to `target/host/overlay-snapshots/` and inspected.
- Not exercised: a live window, real capture cards or a real Sunshine host (user's real-host check).
- Noticed, unchanged (present since 5.2): when switching from one GameStream feed to another, the previous feed's app list stays published until the new session's `SetAppList` arrives, so F3 can show it briefly.

## Plan Change Log

## Review Triage Log

- No independent review lens ran: this session was a delegated sub-agent and was not authorised to spawn reviewers. Only the tests and the PNG inspection above back this change.

## Design Notes

- **One open-list state** (`feed_menu::ListMenu { open: Option<OpenList> }`) replaces `AppMenuState::open`, so "one list at a time" holds by construction. Hotkey routing is a pure function of (pressed key, modifiers, KVM state, open list) and is unit-tested without a window.
- **Keyboard navigation is handled in the window**, not through egui focus: ↑↓/Enter/Esc act on `ListMenu` directly. Only pointer and wheel events go to egui.
- **Probes:** one long-lived worker per network feed, woken by `try_send` on a bounded(1) channel when the feeds list opens; results and monitor presence share one bounded status channel drained with `try_recv` in `about_to_wait`. A hung DNS lookup stalls only its own host's worker. The probe uses the feed's configured HTTP `port` (default 47989).
- **Scale:** one factor `clamp(height_points / 1080, 0.75, 2)` applies to bar, lists, pills, flash and error panel. Carets are painted triangles, so no glyph coverage is assumed for "▾".
- **fps** is measured from frames received by the window over one-second windows. Codec shows only when the feed config pins one; `auto` falls back to the pixel format.

## Verification

**Commands:**
- `make native-check` -- expected: builds
- `make native-test` -- expected: all tests pass single-threaded
- `OVERLAY_SNAPSHOT_DIR=<dir> make native-test` -- expected: the three PNGs exist and look right

**Manual checks:**
- Real-host check on my-desktop is the user's: bar show/hide, F2 feed switch, F3 app switch, mouse in both lists.
