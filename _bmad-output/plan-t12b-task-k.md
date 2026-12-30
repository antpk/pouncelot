---
title: 'T12b task K: click outside an open list closes it (item 6.8)'
type: feature
ticket: ''
created: '2026-12-30'
status: done
baseline_revision: '69d9190'
route: oneshot
route_source: auto
risk: low
review: none
review_source: auto
lenses_ran: []
review_loop_iteration: 0
context: ['AGENTS.md', '_bmad-output/plan-t12b-auto-control.md']
---

## Intent

Item 6.8 from `_bmad-output/plan-t12b-auto-control.md`: a click outside an open list closes it.
Lists are sources (F2) and apps (F3).

## Behaviour (rule 6.8)

- Left, right or middle press outside the list panel (not on the top bar): the list closes; the
  click does nothing else. Press AND release are used up: not forwarded, no drag/resize, no hold
  gesture (both buttons), no double-click full screen, nothing reaches egui. Release is swallowed
  even after the list is closed. No button left "held" anywhere, also if focus is lost between
  press and release.
- Click on the top bar: buttons act at once. The button that opened the list closes it (not close+
  reopen); the other list's button switches; other bar buttons do their job.
- Click inside the panel on no row (title, headings, hint row, scroll bar, empty space): stays open.
- Drag starting inside ending outside: stays open.
- Wheel: stays open.
- Settings page, welcome page, questions (password, certificate): unchanged.
- Closing this way is not a pick: auto-control wish must not arm.
- With no list open: mouse behaviour exactly as today.

## Approach

1. A small pure function classifying a press point: `PanelZone` (InsidePanel / OnBar / Outside),
   so it is testable without a winit event.
2. Route press and release through one WindowManager method tests can call (e.g.
   `handle_list_dismissal` / extend the existing mouse-input path), so tests exercise the full
   bookkeeping without building `WindowEvent`.
3. In `WindowManager`: when a press lands in `Outside` with a list open, close the list, set a
   "dismissal pending" flag that swallows the matching release (per button), and reset button
   state so nothing stays held. The flag must clear on the release or on focus loss.
4. Bar exception: keep existing bar-button handling (it already acts at once).
5. The dismissal must not arm the auto-control wish (it goes through the close path, not a pick).

## Tasks

- [x] K1. Pure classifier function + tests (inside/outside/bar, drag-out, wheel).
- [x] K2. WindowManager: press outside closes list, swallows press+release for all three buttons,
      resets held buttons, clears on focus loss; bar exception kept; settings/welcome/questions
      untouched; no wish armed.
- [x] K3. Tests: each rule above; press+release used up for left/right/middle; bar exceptions;
      inside-without-row; drag out; no control starts.
- [x] K4. Build + test in container; commit only item 6.8.

## Code Map

- `crates/windowing/src/window/window.rs` -- `WindowEvent::MouseInput`, `handle_list_click`,
  `apply_list_action`, `bar_button_at`, `release_egui_buttons`, `hold_gesture`.
- `crates/windowing/src/menus/feed_menu.rs` -- `ListClick`, panel rect (egui Area response).

## Verification

- `cargo test -p windowing --lib -- --test-threads=1` in the container (long output to file).
- `cargo check --all --all-targets` with no new warnings.

## Implementation Notes

- `feed_menu.rs`: `render_list` now also returns the panel's outer rect
  (computed from the same layout values the Area/Frame draw: content +
  inner margin, title/hint rows + item spacing, pivot-aware min corner).
  `ListMenu` stores it (`panel_rect`, cleared on open/close) and exposes
  `panel_rect()`.
- `window.rs`: pure `press_zone(pos, panel, bar) -> PressZone`
  (OnBar / InPanel / Outside; bar wins overlaps; `None` rects never
  contain). `WindowManager::handle_list_mouse_button(button, pressed,
  pos)` routes press and release: a press classified Outside with a list
  open closes it (`close_list`, no pick, no wish) and sets
  `dismiss_pending[button]`; the matching release is swallowed wherever it
  lands; a fresh press clears a stale swallow. Unknown pointer position or
  undrawn panel: nothing closes. The `WindowEvent::MouseInput` arm calls
  it right after `cancel_auto_wish`, before the hold gesture, KVM
  forwarding, bar tracking and egui — a consumed click reaches nothing.
  The winit→egui button map moved into `egui_button_for`, reused by the
  existing egui forwarding.
- Bar exception untouched: bar presses follow the normal path, where the
  existing `handle_list_click`/`route_toggle` closes the list's own button,
  switches lists, and runs the other bar buttons.
- Tests: 9 new (7 window, 1 feed_menu rect, 1 press_zone classifier).
  `cargo test -p windowing --lib -- --test-threads=1`: 1001 passed,
  0 failed. `cargo check --all --all-targets`: no windowing warnings.

## Plan Change Log

## Auto Run Result