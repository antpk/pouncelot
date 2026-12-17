---
title: 'Grab System Shortcuts While KVM Is Active'
type: bugfix
ticket: '4'
created: '2026-12-17'
status: built
baseline_revision: 'd1000860468fc339d72b0be0fafd2f29fa4054e4'
route: full
route_source: auto
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
followup_review_recommended: false
context: []
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Traces:** R4

**Problem:** With KVM forwarding on, Meta/Super reaches both the remote target and the local KDE Plasma session (the local launcher opens), because nothing asks the compositor to stop handling its own shortcuts.

**Approach:** A new `windowing/src/shortcut_inhibit.rs` holds a `zwp_keyboard_shortcuts_inhibitor_v1` on the Project X surface exactly while KVM is Active AND the window is focused, bound on winit's own Wayland connection. `window.rs` only calls it at KVM-state, focus and shutdown points.

## Boundaries & Constraints

**Always:** Inhibit iff the active target's KVM state is Active and the window is focused. Release on KVM off, focus loss, feed switch to a Passive target, and exit. Idempotent: never create a second inhibitor for a live surface+seat (that is a fatal `already_inhibited` protocol error on the connection shared with winit). Any failure logs a warning via `log` and leaves KVM working as before. No `.unwrap()`/`.expect()` in production code; no blocking per toggle; deps only in `windowing/Cargo.toml`.

**Never:** Touch CH9329 config-write code or the triple-Right-Ctrl gesture. Open a second Wayland connection. Poll the inhibitor from the per-tick hot path (`about_to_wait`, `render`). App menu (5.2) and packaging/docs (5.3) are out of scope. Do not grab on X11: winit 0.30.13 turns the `NotifyGrab` FocusOut/FocusIn that `XGrabKeyboard` generates into `Focused(false/true)`, which would feed back into this state machine; X11 gets a one-time warning.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| R4 | KVM on, focused | Active + focused | one acquire | No error expected |
| R4 | KVM off | Active -> Passive, focused | one release | No error expected |
| R4 | Focus loss / regain | Active, focused -> unfocused -> focused | release, then acquire | No error expected |
| R4 | KVM on, unfocused | Active + unfocused | no acquire | No error expected |
| R4 | Repeated sync | same inputs twice | no extra backend calls | No error expected |
| R4 | Feed switch | Active target -> Passive target | release | No error expected |
| R4 | Exit while held | Shutdown with inhibit held | release, backend dropped, later syncs no-op | No error expected |
| R4 | No protocol / X11 / acquire fails | backend absent or `Err` | KVM unaffected, not engaged | `warn!` |

</intent-contract>

## Code Map

- `windowing/src/window.rs` -- `WindowManager` struct (~L82) and `new_with_toggle_window` initializer (~L209). State-change points: `set_kvm_active` (L348), `set_kvm_state` (L389, has an early return when unchanged), `switch_feed` (~L1365; KVM state is per target, so sync after `manager.switch_target`). `kvm_active_state()` (L302) is the source of truth, `self.focused` the focus flag. `init_renderer` (~L1746) creates the `Arc<Window>`: attach there once it is stored. Focus handler L2577 sets `self.wm.focused` at L2608. Exit paths: `WindowEvent::Destroyed` L2624, `WindowCommand::Shutdown` L2781, and winit's `ApplicationHandler::exiting` (not implemented yet).
- `windowing/src/lib.rs` -- module list.
- `windowing/Cargo.toml` -- add `wayland-client` 0.31, `wayland-backend` 0.3 (`client_system`), `wayland-protocols` 0.32 (`client`, `unstable`); all three already in `Cargo.lock` through winit 0.30.13.
- winit re-exports `winit::raw_window_handle` (0.6): `RawDisplayHandle::Wayland` / `RawWindowHandle::Wayland` give the `wl_display` and `wl_surface` pointers.
- `windowing/src/input_sink.rs`, `gamestream_sink.rs`, `kvm_manager.rs` -- no change: CH9329 and GameStream targets share the `WindowManager` KVM state, and neither path had any grab before (same leak on both).

## Tasks & Acceptance

**Execution:**
- [x] `windowing/Cargo.toml` -- add the three Wayland dependencies, Linux-only.
- [x] `windowing/src/shortcut_inhibit.rs` -- backend trait, state struct (`attach`, `sync(kvm_active, focused)`, `shutdown`), Wayland backend on `Backend::from_foreign_display`, X11/other one-time warning, unit tests of the matrix with a fake backend.
- [x] `windowing/src/lib.rs` -- register the module.
- [x] `windowing/src/window.rs` -- own the struct in `WindowManager`; attach after window creation; sync after KVM-state changes, feed switch and `Focused`; shut down on `Shutdown`, `Destroyed` and `exiting`; a `WindowManager`-level test that the hooks drive the fake backend.

**Acceptance Criteria:**
- R4: WHILE KVM is Active and the window is focused on KWin Wayland, the system shall hold a shortcuts inhibitor so Meta and Alt+Tab reach only the target.
- R4: WHEN KVM turns off, focus is lost, or the app quits, the system shall destroy the inhibitor.
- R4: IF the protocol cannot be bound, THEN the system shall log a warning and keep forwarding input as before.

## Implementation Notes

- Focus is now set through `WindowManager::set_focused`, which syncs the inhibitor, so the hook is testable without an `ActiveEventLoop`.
- `native-check` and `native-test` pass (705 passed, 0 failed, 5 ignored).
- Live on my-workstation against a private `kwin_wayland --virtual` with `WAYLAND_DEBUG=client` and a temporary (reverted) probe driving KVM and focus: one `inhibit_shortcuts` or `destroy` per transition, none on a repeated sync, inhibitor and manager destroyed on Shutdown while held, no protocol error. Under its Xwayland: one warning, no grab.
- Not verified: that Meta and Alt+Tab physically reach the target (no keys were injected) - that is the manual check.

## Plan Change Log

## Review Triage Log

### 2026-12-17 — Review pass
- verdicts: 4 findings — high 0, medium 2, low 2, false 0, maybe-false 0
- findings:
  - `[medium]` `[reject]` Inhibitor is acquired on a see-only feed toggled to Active (no `enabled` check) — confirmed in `set_kvm_state_for_active`; rejected as out of scope because the dispatch intent fixes the condition as "ON exactly while KVM is active AND the window is focused". Reported as a residual risk.
  - `[medium]` `[reject]` Inhibitor stays held after the sink disconnects (`kvm_target_unavailable` is not a sync input) — confirmed; same exclusion by the dispatch intent. Triple Right Ctrl releases it. Reported as a residual risk.
  - `[low]` `[patch]` `surface.is_alive()` guard can never fire for a foreign proxy — deleted the guard.
  - `[low]` `[patch]` Module description written as `///` attached to a `use` — changed to `//!`.

## Design Notes

- Bind once at window creation (one registry roundtrip, next to the already-blocking wgpu init). A toggle is then only `inhibit_shortcuts`/`destroy` + non-blocking `flush` + `dispatch_pending` on a private event queue (winit does the socket reads).
- Bind every advertised `wl_seat` at version 1; hold one inhibitor per seat.
- The backend keeps a clone of `Arc<Window>`, declared as its last field, so the display and surface outlive the foreign proxies. `shutdown` drops the backend, so a late `Focused(true)` cannot re-acquire during exit. Process death also releases it compositor-side.

## Verification

**Commands:**
- `make native-check` -- expected: exit 0
- `make native-test` -- expected: all tests pass, including `shortcut_inhibit` tests
- `make native-build` then `PROJECT_X_CONFIG=<test yaml> timeout -s INT 10 target/host/debug/project-x` -- expected: log shows the inhibit manager bound, no protocol error

**Manual checks:**
- User-run on my-desktop (KDE Plasma, kwin_wayland): the ticket's `verify` line.

## Auto Run Result

Status: built

**Summary:** Compositor shortcuts are inhibited through `zwp_keyboard_shortcuts_inhibit_manager_v1`, on winit's own Wayland connection, exactly while the active target's KVM state is Active and the window is focused. X11 logs a one-time warning and takes no grab.

**Files changed:**
- `windowing/src/shortcut_inhibit.rs` — new: state struct, Wayland backend, unit tests.
- `windowing/src/window.rs` — sync hooks on KVM state, feed switch and focus; release on exit paths; hook test.
- `windowing/src/lib.rs` — module registration.
- `windowing/Cargo.toml`, `Cargo.lock` — Linux-only Wayland dependencies, versions already locked through winit.

**Review:** quick lens, 4 findings. 2 patches applied (both low: dead guard deleted, module doc comment). 0 deferred. 2 rejected as excluded by the dispatch intent's explicit condition: inhibit on a see-only feed; inhibit held after the target disconnects.

**Follow-up review recommended:** false (patched: high 0, medium 0, low 2).

**Verification:**
- `make native-check` — exit 0.
- `make native-test` — 705 passed, 0 failed, 5 ignored (10 new tests).
- `make native-build`, then 10 s on the real KDE Plasma Wayland session of my-workstation with the GameStream test config — `Bound zwp_keyboard_shortcuts_inhibit_manager_v1 (1 seat(s))`, no protocol error, `Shutdown complete (exit code 0)`.
- Private `kwin_wayland --virtual` with a temporary probe build (not committed) and `WAYLAND_DEBUG=client`: KVM on + focus, focus loss, focus regain, KVM off, KVM on then quit each produced the expected single `inhibit_shortcuts` or `destroy`; KWin sent `active`; no protocol error.

**Residual risks:**
- No physical Meta or Alt+Tab was pressed. The ticket's `verify` on my-desktop is user-run and still open.
- A see-only feed, or a target that disconnected, still holds the inhibitor while KVM is Active: local shortcuts stay blocked until triple Right Ctrl or a focus change.
- On X11/XWayland shortcuts still leak (warning only).
- Seats added after window creation are not covered.
- Container build and AppImage were not run.
