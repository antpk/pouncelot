---
title: 'Fix KVM click ordering: pre-click motion snapshot, gated retry flush, deferred wheel, CLI error shutdown'
type: bugfix
ticket: ''
created: '2026-12-16'
status: built
baseline_revision: '1325645'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: []
---

## Intent

**Problem 1 (S2, click starvation):** When a mouse button report cannot be sent
(`try_send` Full), `pending_mouse_buttons` is set and `retry_pending_kvm_must_deliver`
retries it — but only after ALL coalesced motion in the normal bucket is flushed
(the retry does `force_flush_kvm_mouse()` and then only sends the button report when
no motion remains). Motion that arrives AFTER the click accumulates into the same
bucket and keeps the channel busy, so on a slow link (9600 baud) a click made while
the mouse keeps moving is delayed until the mouse pauses — the click lands at the
wrong spot or a drag overruns the release.

**Problem 2 (Neon #3 / Opus N1):** In `retry_pending_kvm_must_deliver` the motion
flush (`force_flush_kvm_mouse`) runs whenever any must-deliver flag is set, even
while a ReleaseAll is still pending — motion can overtake a pending ReleaseAll.

**Problem 3 (Opus N2):** `send_kvm_wheel` force-flushes motion and sends the wheel
report immediately; a wheel tick can overtake a pending button report.

**Problem 4 (Opus N4):** `cli_interface/src/main.rs` calls `std::process::exit(1)`
directly when `WindowManager::run` returns Err, skipping the shutdown sequence
(capture-thread join, device monitor stop). Also `SIGNAL_PROXY.lock().unwrap()`
is used in production code (poison-unsafe).

## Approach

All changes in `windowing/src/window.rs` unless noted. No allocation on the hot
path: the new fields are a fixed-size tuple and an `i32`.

### Fix 1 — pre-click motion snapshot (`pre_click_motion: (i32, i32)`)

- New field `pre_click_motion` next to `pending_mouse_buttons`; new field
  `pending_wheel: i32` for fix 3. Both initialized to zero and cleared in
  `reset_kvm_mouse_state` and `toggle_to_active`.
- `flush_kvm_mouse` gains a gate: while `pending_mouse_buttons` is set it returns
  without sending. Post-click motion accumulates in the normal bucket and is held
  until the button report is delivered (the retry's trailing flush then releases
  it with the new delivered mask).
- `forward_mouse_button` reorders: update the local mask FIRST; if a button report
  is already pending (`pending_mouse_buttons` or a non-zero snapshot) return early —
  the pending retry sends `kvm_mouse_buttons` at delivery time, so multiple button
  changes while one is pending collapse into ONE report carrying the latest mask
  (documented choice; the KeyDown supersede path arms `pending_mouse_buttons`
  without a snapshot, and that stays valid: snapshot `(0,0)` means the retry just
  re-sends the button report). Then `force_flush_kvm_mouse()` as before, then the
  button `try_send`. On `Full`: set `pending_mouse_buttons` AND snapshot the
  pre-click motion `(kvm_pending_mouse_dx, kvm_pending_mouse_dy)` into
  `pre_click_motion`, clearing the normal bucket. On `Disconnected`: clear both.
- New `fn flush_pre_click_motion(&mut self)`: sends ONE clamped step of the
  snapshot with the OLD delivered mask (`kvm_delivered_buttons`). No headroom gate
  and NOT gated by `pending_mouse_buttons` (it is the delivery path for pre-click
  motion). Ok → snapshot becomes the remainders; Full → unchanged; Disconnected →
  latch unavailable, clear snapshot.
- `retry_pending_kvm_must_deliver` button retry: when armed and no ReleaseAll is
  pending and not disconnected, first drain the snapshot in a loop (break when
  empty or when a step made no progress), then — only if the snapshot is empty —
  send the button report. Order per tick: pre-click snapshot → button report.
  Post-click motion stays in the normal bucket behind the gate.

### Fix 2 — gated retry flush

The in-block motion flush is replaced by the snapshot drain (only when the button
retry is armed, no ReleaseAll pending, not disconnected). The trailing
`flush_kvm_mouse(false)` becomes `if !should_retry_release_all && !got_disconnected
{ self.flush_kvm_mouse(false); }` — motion is never sent ahead of a pending
ReleaseAll.

### Fix 3 — deferred wheel (`pending_wheel: i32`)

- `send_kvm_wheel`: while `pending_mouse_buttons` or a non-zero snapshot is set,
  accumulate `wheel_val` into `pending_wheel` and return (no flush, no send).
- New `fn send_pending_wheel(&mut self)`: gated on `pending_wheel != 0`, no button
  pending, no snapshot, active and available; sends one report clamped to ±127
  with `kvm_delivered_buttons`, subtracting the sent amount (excess carries over).
  Full → stays armed; Disconnected → latch unavailable, clear.
- Called from the retry's trailing section (after the ReleaseAll gate), before
  the trailing motion flush.

### Fix 4 — CLI error shutdown + poison-safe locks

- `cli_interface/src/main.rs`: `wm.run(...)` Err no longer calls `exit(1)`
  inline; it logs the error, sets a local `event_loop_failed` flag, and falls
  through to the normal shutdown sequence. The grace-period early exit and the
  final exit honour the flag (non-zero when the event loop failed).
- `windowing/src/window.rs` `run()`: both `redraw_proxy_holder.lock().unwrap()`
  and `super::SIGNAL_PROXY.lock().unwrap()` become
  `.lock().unwrap_or_else(|e| e.into_inner())` (poison-safe; a poisoned lock
  still carries a valid `Option<EventLoopProxy>`).
- `cli_interface/src/main.rs` signal thread: same poison-safe handling for
  `proxy_holder.lock().unwrap()`.

## Tests

Updated (legitimate expectation changes):
- `test_flush_kvm_mouse_carries_delivered_mask_while_button_pending` — the
  delivered-mask regression now lives in the snapshot path: while a button is
  pending `flush_kvm_mouse` sends NOTHING; `flush_pre_click_motion` carries the
  delivered mask.
- `test_wheel_report_flushes_motion_and_uses_delivered_mask` — with no button
  pending the wheel still flushes motion first and carries the delivered mask;
  the pending-button case moves to a new deferral test.
- `test_reset_kvm_mouse_state_clears_everything` — extended for the two new
  fields.

Added:
- pre-click snapshot delivered before the button, post-click motion after it
  (full sequence on a bounded channel),
- no motion sent while `pending_release_all` is set,
- wheel deferred while a button report is pending, delivered after it,
- second button change while one is pending keeps the latest mask (single report).

Unaffected (verified by analysis): `test_forward_mouse_button_flushes_motion_before_press`
(no pre-existing pending → unchanged), `test_retry_pending_mouse_button_skipped_while_motion_pending`
(channel Full → drain no-op, button send stays Full), `test_retry_pending_mouse_button_skipped_while_release_all_pending`
(block and trailing both gated), feed-switch and old-target-release tests.

## Verification

`DISPLAY=:99 make native-test` — all tests must pass. Build via `make native-check`
only (never plain cargo). No CH9329 config writes. One commit per fix.

## Implementation notes (post-build)

Commits (baseline `1325645` → head): `05f5806` Fix 1, `c72945a` Fix 2,
`a7f54c8` Fix 3, `2e69472` Fix 4. Deviations from the plan above:

- Fix 3: the field is `pending_wheel: i8` accumulated with
  `saturating_add` (not `i32` with a ±127 clamp-and-carry), and the helper is
  `flush_pending_kvm_wheel` (not `send_pending_wheel`): it sends one report with
  the whole accumulated `pending_wheel` and clears it on success. The wheel is
  also deferred while a ReleaseAll is pending (a SendMouse report carries the
  button mask and must not precede the release that clears it) — same class as
  the Fix 2 motion rule, not in the original plan.
- Fix 4: `redraw_proxy_holder.lock().unwrap()` in `run()` was also made
  poison-safe (`unwrap_or_else(|e| e.into_inner())`), as the plan stated; the
  capture-thread lock at `cli_interface/src/main.rs:465` was left as-is (out of
  scope — different mutex, not a SIGNAL_PROXY site).
- Test names as built: `test_flush_kvm_mouse_carries_delivered_mask_while_button_pending`
  was rewritten and renamed to `test_flush_kvm_mouse_holds_motion_while_button_pending`;
  `test_wheel_report_flushes_motion_and_uses_delivered_mask` was replaced by
  `test_wheel_during_pending_button_delivered_after_button` (the delivered-mask
  wheel behavior with no button pending is covered by the coalescing tests);
  `test_retry_pending_mouse_button_skipped_while_motion_pending` and
  `test_reset_kvm_mouse_state_clears_everything` were updated in place (setup
  now uses `pre_click_motion`); added `test_pre_click_motion_delivered_before_button_then_post_click_motion`
  and `test_retry_sends_no_motion_while_release_all_pending`.
- Final suite: `DISPLAY=:99 make native-test` — 488 passed, 0 failed, 5 ignored.