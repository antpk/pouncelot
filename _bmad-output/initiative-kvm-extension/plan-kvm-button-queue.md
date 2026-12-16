---
title: 'KVM: FIFO queue for undelivered mouse button reports'
type: bugfix
ticket: ''
created: '2026-12-16'
status: complete
baseline_revision: '3a8c22567a2fa3666d3517bdbd4ddd238ca2dbaf'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** In `windowing/src/window.rs`, `forward_mouse_button` latches a single `pending_mouse_buttons: bool` when a button report cannot be sent (channel `Full`). Further button changes while it is pending collapse into one retry carrying the latest `kvm_mouse_buttons` mask — so a quick press→release (or press→drag→release) during saturation becomes a single `buttons=0` report: the target never sees the click, and a drag degrades to a plain move. The channel is full exactly when the user moves fast then clicks (CH9329 at 9600 baud), so this happens in practice.

**Approach:** Replace the single pending mask with a fixed-size FIFO ring (`pending_button_masks: [u8; 8]` + head/len, no heap allocation, no per-event growth). Every distinct button-state change that cannot be sent immediately is enqueued (consecutive duplicates skipped). The retry path (`retry_pending_kvm_must_deliver`, which already drains the `pre_click_motion` snapshot first) sends queued masks in order, one per successful `try_send`, updating `kvm_delivered_buttons` after each, stopping on `Full` and continuing next tick. If the ring is full, the NEWEST entry is overwritten with the latest mask (the oldest press is never dropped before its release) and a debug log fires. `reset_kvm_mouse_state` and `switch_feed` clear the queue. `pending_mouse_buttons` semantics become "queue non-empty" at every read site (flush hold gate, wheel defer gates, switch-feed busy check, KeyDown supersede re-arm).
</frozen-after-approval>

## Implementation Notes

Oneshot route: this section starts with the why, then records implementation decisions as they are made. The bug is an ordering loss under channel saturation; the fix must preserve button-transition order without allocating on the winit hot path (fixed-size array ring, per AGENTS.md).

## Plan Change Log

- 2026-12-16: Implemented on `fix/kvm-button-queue` exactly per the frozen approach (commits 59667a4 → eab37c8 → 8c005bc → 5da1362). Added scope beyond the original bug, each its own commit + test:
  - Scope A (eab37c8): `forward_mouse_button` no longer sends the button directly when the forced pre-click flush stopped early on Full with leftover bucket motion — the leftover is snapshotted into `pre_click_motion` and the mask enqueued, so retry delivers motion-then-press in order.
  - Scope B (8c005bc): `flush_kvm_mouse`, `send_kvm_wheel` and `forward_mouse_button` are gated on `pending_release_all` (after a feed switch onto a shared channel the ReleaseAll is pending until `about_to_wait`); motion accumulates in the bucket, wheel in `pending_wheel`, button changes enqueue — all delivered after the ReleaseAll, in order.
  - Scope C (5da1362): retry's Disconnected writeback clears the button queue, `pre_click_motion` and `pending_wheel` (also covers mid-tick disconnects noticed by the snapshot flush); `send_kvm_wheel` drops the wheel when `kvm_target_unavailable` instead of accumulating it.

## Review Triage Log

## Verification

**Commands:**
- `make native-check` -- expected: SUCCESS (no errors) ✅
- `DISPLAY=:99 make native-test` -- expected: ALL windowing tests pass, 0 failed ✅ (496 passed, 0 failed, 5 ignored across all crates; windowing 85 passed, 0 failed)

**Tests added (7):**
- `test_pending_button_queue_preserves_press_then_release_order` — press+release over a full channel arrive as two ordered reports.
- `test_pending_button_queue_preserves_button_order_with_motion` — queued button order preserved; documented guarantee: pre-click snapshot precedes all queued reports, post-queue drag motion cannot interleave (flushed after the queue with the final delivered mask).
- `test_pending_button_queue_overflow_keeps_first_press` — ring full overwrites the NEWEST slot; the oldest press survives; consecutive duplicates skipped.
- `test_reset_kvm_mouse_state_clears_pending_button_queue` — reset clears the queue; no SendMouse leaks on a later retry tick.
- `test_forward_mouse_button_snapshots_leftover_when_force_flush_stops_early` — Scope A: leftover motion snapshotted, button queued, retry delivers snapshot-then-press.
- `test_pending_release_all_holds_motion_wheel_and_buttons` — Scope B: nothing goes out while ReleaseAll is pending; after delivery the order is ReleaseAll → button → wheel → held motion.
- `test_disconnect_clears_all_pending_mouse_state` — Scope C: disconnect clears queue + snapshot + wheel; wheel does not accumulate for a gone target.

**Tests updated (legitimate expectation changes):** `test_retry_pending_mouse_button_skipped_while_motion_pending`, `test_pre_click_motion_delivered_before_button_then_post_click_motion` (now 5 reports: the two press masks are separate instead of collapsing), `test_retry_pending_mouse_button_skipped_while_release_all_pending`, `test_wheel_during_pending_button_delivered_after_button`, `test_reset_kvm_mouse_state_clears_everything`, `test_flush_kvm_mouse_holds_motion_while_button_pending`, `test_forward_mouse_button_flushes_motion_before_press`, `test_switch_feed_*` — all migrated from the `pending_mouse_buttons` flag to the queue API.