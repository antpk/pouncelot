---
title: 'T12 task D: control on a lost connection (waiting and coming back)'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: '261289fc8db4955a7fd74f8074cbf3f41683c69f'
route: oneshot
route_source: pinned
risk: high
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/plan-t12-system-keys.md
  - AGENTS.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** When the controlled source's connection is lost, Pouncelot keeps control on and the pointer hidden; nothing ever brings control back cleanly (T12 plan, task D, section 6.5).

**Approach:** No third control state. On a loss, control goes off (`set_kvm_state(KvmState::Passive)` — releases, pointer free, gates closed) and the window remembers `resume_until`. Within the waiting time (`input.kvm_lost_timeout_seconds`, default 5, 0..=60, invalid → 5), if the source is back and the user did nothing else, control returns with `release_everything` first; otherwise the wait ends and control stays off. A control gesture while waiting means "leave control".

Preconditions already committed: A `input.kvm_lost_timeout_seconds` (e25459c), B settings input (9c7074f), C `InputSink::connected()` (261289f). This change touches only `crates/windowing/src/window/window.rs` and `crates/windowing/src/window/window_tests.rs`.

Design (from the T12 plan, binding):

1. New `WindowManager` fields: `resume_until: Option<Instant>`, `network_streaming: Option<bool>`, and the sanitized waiting seconds; taken from `input.kvm_lost_timeout_seconds` where `kvm_hold_seconds` is taken — in `new_with_toggle_window` (~line 386) and `apply_input_config` (~line 514). A value that is not finite or outside `0..=60` counts as 5.
2. `set_network_status` (~line 1961): `network_streaming = status.map(|s| s == NetworkFeedStatus::Streaming)`; keep the existing code.
3. `fn source_connected(&self) -> bool`: `match self.get_kvm_sink().and_then(|s| s.connected()) { Some(c) => c, None => self.network_streaming != Some(false) }`.
4. `fn lose_control(&mut self, now: Instant)`: `set_kvm_state(Passive)`; then `overlay.show_control_lost(&self.device_name)` (after, replacing the "off" notice); then, only if the waiting time > 0, `resume_until = Some(now + Duration::from_secs_f64(t))`.
5. `fn poll_control_connection(&mut self, now: Instant)`, called from `about_to_wait` BEFORE `poll_hold_gesture`:
   - control on and `!source_connected()` → `lose_control(now)`; return.
   - else if `resume_until` is None → return.
   - `now > deadline`, or `!focused`, or `list_open()`, or `modal_open()` → `resume_until = None`; return.
   - `source_connected() && can_control()` → `resume_until = None`; `hold_gesture.cancel()`; `set_kvm_state(Active)`; then `release_everything("connection back")` — before any new input.
6. The wait also ends (`resume_until = None`) in: `set_kvm_state` when the state really changes (before the transition; `lose_control` sets `resume_until` after it); `set_focused(false)`; `open_settings_panel`; where a feeds/apps list opens (`apply_list_action`, `list_menu.open`); `change_feed_state`; `apply_sources`. `change_feed_state` and `apply_sources` also set `network_streaming = None`.
7. Control gesture while waiting = "leave control": in `finish_hold` and `triple_ctrl_press`, when control is off and `resume_until.is_some()`, set `resume_until = None` and do NOT turn control on (`finish_hold` returns false; `triple_ctrl_press` returns true). In `hold_progress`, while waiting the action is `StopControl`. The bar's Control button stays as it is (it starts control).

Tests (in `window_tests.rs`, made-up `Instant`s, never sleep; `wm_with_fake_sink`, `fake.set_connected(Some(..))`, `wm.set_focused(true)`, control on from Passive via `set_kvm_state`):

- lost: control off, pointer not captured, sink got ReleaseAll; a key forwarded during the wait does not reach the sink.
- back within 5 s: control on again; ReleaseAll is the first release/press call the sink sees after coming back.
- back after 5 s: stays off; also on later polls.
- setting 0: off and never comes back.
- while waiting, each keeps control off after the source returns: switch feed; open settings; list open; focus lost and regained before the next poll; control gesture (triple Right Ctrl via `triple_ctrl_press`); apply of a changed source list.
- GameStream-like sink (`connected` None): `set_network_status(Some(HostUnreachable))` loses control, `Some(Streaming)` brings it back.
- CH9329-like case (`connected` None, no network status) is never lost.

**Acceptance criteria:**

- WHEN the controlled source's connection is lost, control is off and every held key and button released within one tick, and no key sent meanwhile reaches the source.
- IF the source returns within the waiting time and the user did nothing else, control comes back with releases first; OTHERWISE it stays off.

</intent-contract>

## Implementation Notes

Oneshot route: the design is fully pinned by `_bmad-output/plan-t12-system-keys.md` (task D) and the invocation brief; no open questions. The T12 plan itself stays untouched.

Built as designed (items 1–7 above), TDD order: the 13 tests were written first against the reverted `window.rs` and seen failing (compile errors: `no method named poll_control_connection`, `no field resume_until`, `no field kvm_lost_timeout`, `no method source_connected`), then the production patch was re-applied and everything passed.

- `crates/windowing/src/window/window.rs`: fields `resume_until`, `network_streaming`, `kvm_lost_timeout` (+ `sanitize_lost_timeout_seconds`, used in `new_with_toggle_window` and `apply_input_config`); `source_connected`, `lose_control`, `poll_control_connection` (called from `about_to_wait` before `poll_hold_gesture`); wait ends in `set_kvm_state` (on a real change, before the transition), `set_focused(false)`, `open_settings_panel`, `apply_list_action` (list open), `change_feed_state` and `apply_sources` (both also clear `network_streaming`); `set_network_status` records the Streaming flag; `finish_hold`/`triple_ctrl_press` treat a control gesture while waiting as "leave control"; `hold_progress` shows `StopControl` while waiting.
- `crates/windowing/src/window/window_tests.rs`: 13 new tests — loss releases and gates, return within/after the wait, zero wait, timeout sanitising, the six wait-ending actions (feed switch, settings, list open, focus lost+regained, triple-Ctrl gesture, changed source list), GameStream-like sink via network status, CH9329-like sink never lost. Made-up `Instant`s only, no sleeps.
- The "key during the wait" acceptance is covered by the gate assertion: forwarding is gated on `kvm_active && focused` in `handle_keyboard_input`, and during the wait control is off while focused (winit `KeyEvent` is crate-private, so the gate inputs are asserted directly, matching the existing test convention).

## Verification

**Commands:**
- `/tmp/claude-1000/-home-ant--t3-worktrees-pouncelot-feat-windows-system-key-bacc889925b79af0/3fd7ab03-268f-4908-9ab4-32fdbd7a9a4b/scratchpad/t8.sh 'cargo test -p windowing --lib -- --test-threads=1'` -- expected: all windowing lib tests pass, including the new lost-connection tests.
- `/tmp/claude-1000/-home-ant--t3-worktrees-pouncelot-feat-windows-system-key-bacc889925b79af0/3fd7ab03-268f-4908-9ab4-32fdbd7a9a4b/scratchpad/t8.sh 'cargo clippy -p windowing --all-targets'` -- expected: no new errors (warnings backlog allowed).