---
title: 'Overlay App Menu'
type: feature
ticket: 2
created: '2026-12-17'
status: built
baseline_revision: 'd1000860468fc339d72b0be0fafd2f29fa4054e4'
route: 'full'
route_source: 'auto'
risk: 'medium'
review: ''
review_source: ''
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - '_bmad-output/initiative-remote-stream/architecture-remote-stream.md'
  - 'AGENTS.md'
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Traces:** R6

**Problem:** There is no way to pick which app a GameStream feed streams; switching apps requires editing config and restarting. The overlay has no menu at all.

**Approach:** A hotkey-toggled egui window lists the host's apps (fetched off-thread at feed start via the existing `/applist` call in `NetworkFeed::start`, cached, filtered/ordered by config `apps`). Selecting an app sends the title to the capture thread over a new channel, which `/cancel`s the running app and restarts the session through the existing feed lifecycle with the chosen app. While the menu is open, keyboard/mouse go to the menu, not KVM.

## Boundaries & Constraints

**Always:** INV-1 keep the winit event-loop hot path non-blocking (no HTTP/disk on the event-loop thread; no per-frame allocation beyond what egui needs for the open menu); AGENTS.md rules (no `.unwrap()` in production, `log` not `println!`, one file per module, deps in member Cargo.toml); missing config fields fall back to defaults (app_menu_key default F9; config changes need app restart).

**Never:** No config write for the chosen app (in-memory per-feed override only). No HTTP on the event-loop thread. Do not touch CH9329 config-write code. Do not mock the Sunshine protocol for verification — real-host check is the user's. Do not implement app-list refresh-on-menu-open (feed-start fetch satisfies the story; cached until next feed start).

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| R6-01 | Filter/order given | host [A,B,C], filter ["C","A"] | kept [C,A] in filter order; skipped [] | n/a |
| R6-02 | Filter empty | host [A,B], filter [] | kept [A,B] in fetched order | n/a |
| R6-03 | Unknown filter name | host [A,B], filter ["B","Zz"] | kept [B]; skipped ["Zz"] logged by caller | skipped names logged via `log`, never fatal |
| R6-04 | Toggle gating | menu closed, feed not gamestream | hotkey press is a no-op; menu stays closed | n/a |
| R6-05 | Toggle open/close | gamestream feed active | hotkey (default F9) opens; press again closes | n/a |
| R6-06 | Input routing | menu open, KVM active | keys/mouse go to menu; no KVM forwarding, no local shortcuts (Escape closes menu, does not quit) | n/a |
| R6-07 | App switch | select app X while Y streams | capture thread: `/cancel` Y, restart session launching X; X marked current after restart | `/cancel` failure logged, restart still attempted |
| R6-08 | Per-feed stickiness | switch feed away and back | previously chosen app relaunches (in-memory override per device name) | n/a |
| R6-09 | Non-gamestream feed | activate V4L2 feed | `SetAppList{active:false}` published; menu forced closed | n/a |
| INV-1 | Event loop | menu open / app list arrives | list arrives via `WindowCommand::SetAppList` from capture thread; render does no I/O | n/a |

</intent-contract>

## Code Map

- `cli_interface/src/network_feed.rs` -- `NetworkFeed::start(gs, name, identity_dir, status_tx)` (~:100) already does identity → `/serverinfo` → `app_list()` → `select_app(&apps, &gs.app)` (~:34, case-insensitive) → resume/launch → `Session::start`. Add: `app_override: Option<&str>` param; store `pub apps: Vec<App>`, `pub app: App`, `identity`, `host`, `port`; add `pub fn cancel_current(&self) -> Result<(), NetworkFeedError>` (build `HostClient::new(&self.identity, &self.host, self.port)`, call `.cancel(self.app.id)` — host.rs:332).
- `cli_interface/src/main.rs` -- `try_start_gamestream` (:407) takes+stops previous session, calls `NetworkFeed::start`; add `app_override: Option<&str>` param + publish app list after Ok. Capture loop: `feed_switch_rx` drain (:684); `reconnect_network_feed` (:592, called :862) re-runs the lifecycle; `create_capture_for_feed` (~:500 area) branches gamestream vs not; channel creation `feed_switch_tx/rx` :1505; `wm.set_feed_switch_tx` :1508; `publish_network_status` (:461) is the poison-safe proxy-send pattern to copy; `spawn_capture_thread` (:592 area) test call sites :2083/:2101 with `bounded(1)` rx created :2061.
- `windowing/src/window.rs` -- `WindowCommand` enum :60 (add `SetAppList { active: bool, apps: Vec<AppMenuItem>, current: Option<String> }`); `handle_window_command` :2198; `handle_keyboard_input` :2281 (repeat check :2283; triple-Ctrl gesture; `local_shortcut_allowed` gate incl. Escape→shutdown; KVM forwarding at end); `MouseInput` arm ~:2679 (`if self.wm.kvm_active_state() { ... return; }` — add `&& !menu open`); `CursorMoved` arm ~:2635 (KVM tracking block — same gate); `update_cursor_visibility` :2909 (force visible while menu open); render `run_ui` closure :1992 (overlay drawn there; add menu window; disjoint field borrows of `self.wm.*` are OK in the closure); `about_to_wait` ~:2799 (16 ms WaitUntil loop; set `frame_dirty |= menu open`); `WindowManager` fields ~:86-105 (`input_manager`, `feed_switch_tx`, setters ~:270); `WindowManager::new` :220 builds `InputManager::new(crate::input::InputConfig::from_app(input_config))`.
- `windowing/src/input.rs` -- `parse_key_name` :267 (add `"F1"..="F12"` → `KeyCode::F1..F12`); runtime `InputConfig` :79 + `from_app` :~106 (add `app_menu_key: String`); `ParsedKey` :240.
- `project-x-config/src/lib.rs` -- `InputConfig` :737 (add `#[serde(default = "default_app_menu_key")] pub app_menu_key: String`, default `"F9"`; struct is `#[serde(default)]` so missing field falls back).
- `windowing/src/app_menu.rs` -- NEW module: `AppMenuItem { app_id: u32, title: String }` (Clone), `AppMenuState { open, feed_active, apps, current }`, `filter_and_order(host: &[AppMenuItem], filter: &[String]) -> (Vec<AppMenuItem>, Vec<String>)`, `render_menu(ctx, &mut AppMenuState) -> Option<String>` (egui::Window, selectable rows, current marked). Register in `windowing/src/lib.rs` (`pub mod app_menu;` + re-export next to `network_status` :17/:40).
- `windowing/src/overlay.rs` -- reference only: pill/status render patterns; do not change.

## Tasks & Acceptance

**Execution:**
- [ ] `project-x-config/src/lib.rs` -- add `app_menu_key` (default "F9") to `InputConfig` -- configurable hotkey, missing field falls back
- [ ] `windowing/src/app_menu.rs` -- new module: `AppMenuItem`, `AppMenuState`, `filter_and_order`, `render_menu` + unit tests for R6-01..R6-05 -- pure logic, testable without a window
- [ ] `windowing/src/lib.rs` -- register/re-export `app_menu`
- [ ] `windowing/src/input.rs` -- F1–F12 in `parse_key_name`; `app_menu_key` in runtime `InputConfig` + `from_app`
- [ ] `windowing/src/window.rs` -- `WindowCommand::SetAppList`; `WindowManager` state (`app_menu`, `app_switch_tx`, parsed `app_menu_key`) + setters; keyboard hotkey + menu-open input gating (keys→egui queue, Escape closes); MouseInput/CursorMoved KVM gates; cursor force-visible; render menu in `run_ui`; `about_to_wait` dirty-while-open; `handle_window_command` arm
- [ ] `cli_interface/src/network_feed.rs` -- `app_override` param; store `apps`/`app`/identity/host/port; `cancel_current()`
- [ ] `cli_interface/src/main.rs` -- `app_switch` channel + drain in capture loop; `app_overrides: HashMap<String,String>` per device name; publish `SetAppList` (filtered via `filter_and_order`, skipped names logged) on gamestream start / `active:false` on non-gamestream or error; thread override through `create_capture_for_feed` + `reconnect_network_feed`; update test call sites
- [ ] `windowing/src/app_menu.rs`, `windowing/src/input.rs`, `cli_interface/src/main.rs` (tests) -- unit tests for I/O matrix rows R6-01..R6-05, R6-09 state behavior, F9 parsing

**Acceptance Criteria:**
- R6-06: WHEN the menu is open, the system shall route keyboard and mouse to the menu and shall not forward them to KVM or trigger local shortcuts (Escape closes the menu instead of quitting).
- R6-07: WHEN the user selects an app, the capture thread shall `/cancel` the running app, restart the session launching the chosen app, and mark it current.
- R6-08: WHEN the user switches feeds and back, the system shall relaunch the previously chosen app for that feed without any config write.
- INV-1: WHEN the app list is fetched or an app is switched, the system shall perform all HTTP off the winit event-loop thread and deliver results only via `WindowCommand`.
- Real-host check (user, deferred): F9 opens/closes the menu, list matches host apps, selecting another app cancels the current and streams the new one.

## Implementation Notes

<!-- Agent-owned. Append-only during implementation. -->

## Plan Change Log

## Review Triage Log

## Design Notes

- **App list source:** `NetworkFeed::start` already fetches `/applist` for selection; cache it on the feed and publish `SetAppList` right after start — no second fetch, no menu-open request channel. Filter/order (`filter_and_order`) is a pure function in `windowing::app_menu` so cli_interface and tests share one implementation; it returns kept + skipped so the caller can log skipped names.
- **Switch flow:** window → `app_switch_tx: Sender<String>` (app title) → capture-loop drain next to the `feed_switch_rx` drain (:684). Handler: record `app_overrides[device.name] = title`, `feed.cancel_current()` (best effort, log on error), then `try_start_gamestream(..., Some(&title))` — it already takes+stops the old session; after `/cancel`, `decide_resume` sees `currentgame != app_id` and launches fresh. On success swap `capture`, reset accumulator/errors, publish new `SetAppList`. On failure log + leave the loop to the existing EndOfStream/reconnect path (reconnect passes the same override, so recovery keeps the chosen app).
- **Hotkey:** parse `app_menu_key` once in `WindowManager::new` via `parse_key_name` (extended with F1–F12); compare `event.physical_key` in `handle_keyboard_input` right after the repeat check, before the triple-Ctrl gesture; only when `app_menu.feed_active` (set true solely by `SetAppList{active:true}`, which cli_interface publishes only for gamestream feeds).
- **Menu-open input routing:** early return in `handle_keyboard_input` while open: Escape → close; characters/arrows/Enter → push `egui::Event` into a `pending_egui_events: Vec<egui::Event>` drained into `raw_input.events` at render (empty when closed — no steady-state allocation); everything else (local shortcuts, KVM forwarding) skipped. `MouseInput`/`CursorMoved` KVM blocks get `&& !menu_open` so clicks/hover reach egui. `update_cursor_visibility` returns visible while open.
- **Selection:** `render_menu` returns the clicked title; after `run_ui` the App sends it on `app_switch_tx` and closes the menu (`frame_dirty = true`). If the closure borrow-checker fights the disjoint fields, snapshot `apps`/`current` before `run_ui` and apply the selection after — prefer whichever compiles cleanly.
- **Stickiness:** `app_overrides: HashMap<String, String>` lives in the capture thread for the app's lifetime; keyed by device name so feed switches preserve each feed's choice; never written to config.

## Verification

**Commands:**
- `make native-check` -- expected: SUCCESS, no warnings in changed crates
- `make native-test` -- expected: all tests pass single-threaded, including new `app_menu` filter/order/toggle tests and F9 parse test

**Manual checks (if no CLI):**
- Real-host check deferred to the user (requires their Sunshine host): F9 opens/closes the menu over a gamestream feed; list matches host apps with config `apps` filter applied; selecting another app cancels the current one and streams the new one; V4L2 feeds never show the menu.