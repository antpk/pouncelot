---
title: 'KVM: FIFO queue for undelivered mouse button reports'
type: bugfix
ticket: ''
created: '2026-12-16'
status: in-progress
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

## Review Triage Log

## Verification

**Commands:**
- `make native-check` -- expected: SUCCESS (no errors)
- `DISPLAY=:99 make native-test` -- expected: ALL windowing tests pass, 0 failed