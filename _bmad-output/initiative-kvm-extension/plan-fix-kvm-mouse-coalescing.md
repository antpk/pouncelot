---
title: 'Fix KVM mouse coalescing regression and hot-path allocation'
type: bugfix
ticket: ''
created: '2026-12-16'
status: built
baseline_revision: 'bba0c41'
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

**Problem:** The KVM mouse coalescing added in commit 8784f51 (`WindowEvent::CursorMoved` handler in `windowing/src/window.rs`) has two bugs:

1. `kvm_mouse_in_flight` is set to `true` after a successful `try_send` and is never cleared, so after the first mouse report no further mouse motion is ever sent to the target.
2. On `TrySendError::Full` the code first replaces `pending` with the clamp remainder and then adds the remainder again, so the clamped part is lost and the remainder is doubled.

Separately, `about_to_wait` allocates a `Vec<DeviceStateRequest>` every tick on the event-loop hot path, which the project conventions forbid (no per-frame/per-tick allocation outside buffer pools).

**Approach:** Replace the in-flight-flag logic with:

- A pure helper `fn next_mouse_report(pending_dx: i32, pending_dy: i32) -> Option<(i8, i8, i32, i32)>` returning the clamped `(dx, dy)` to send plus the remainders (or `None` when both deltas are zero), reusing the existing `clamp_to_i8_with_remainder`.
- A `fn flush_kvm_mouse(&mut self)` method on `WindowManager`: when KVM is active and pending is non-zero, attempt a send only when the channel has headroom for must-deliver commands (`tx.len() < tx.capacity().unwrap_or(32) / 2`); on `Ok` pending becomes the remainders; on `Full` pending is left unchanged (full original totals); on `Disconnected` set `kvm_target_unavailable` and clear pending.
- `CursorMoved` accumulates the delta into pending, then calls `flush_kvm_mouse()`.
- `about_to_wait` also calls `flush_kvm_mouse()` next to the existing must-deliver retry block, so leftover remainders and deferred motion get sent.
- The `kvm_mouse_in_flight` field is deleted entirely.
- Toggling KVM to Passive or switching the target clears pending dx/dy and `kvm_last_mouse_pos`; `kvm_target_unavailable` is reset to `false` when KVM is (re)activated or the target changes, so one disconnect cannot disable KVM forever.
- `about_to_wait` processes device-state requests into a reused field buffer (`device_request_scratch`) instead of a per-tick `Vec`, so the hot path does not allocate.

Tests: `next_mouse_report` cases (zero → None, small values, positive/negative overflow with remainders, mixed axes) and a test that repeated flushes drain a large pending delta to zero in successive clamped steps without losing or doubling any part of it.

## Implementation Notes

Oneshot route, single-file regression fix (`windowing/src/window.rs`) plus unit tests; review loop pinned to none.

Implemented as planned: `next_mouse_report` pure helper reuses `clamp_to_i8_with_remainder`; `flush_kvm_mouse` on `WindowManager` gates sends on `tx.len() < tx.capacity().unwrap_or(32) / 2`, leaves pending unchanged on `Full`, and marks `kvm_target_unavailable` + clears pending on `Disconnected`. `kvm_mouse_in_flight` deleted. `CursorMoved` accumulates then flushes; `about_to_wait` flushes after the must-deliver retries. Toggle-to-Passive and `switch_feed` clear pending deltas and `kvm_last_mouse_pos`; the disconnect latch resets on (re)activation (`set_kvm_active`, `toggle_to_active`) and on target change. Device-state requests drain into a reused `device_request_scratch` field instead of a per-tick `Vec`. Six new unit tests (five for `next_mouse_report`, one drain test); all 46 windowing lib tests pass.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**

- `make native-check` -- expected: `cargo check --all` succeeds with no errors.
- `make test-windowing` -- expected: all windowing tests pass single-threaded under Xvfb, including the new `next_mouse_report` and flush-drain tests.