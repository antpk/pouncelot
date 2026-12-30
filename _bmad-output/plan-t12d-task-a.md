---
title: 'T12d Task A: HoldGesture blocks the Right Ctrl hold when another key is down'
type: feature
ticket: ''
created: '2026-12-30'
status: built
baseline_revision: 'acb22d948a6dac438faf1608b111d16934d1355e'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: ['_bmad-output/plan-t12d-right-ctrl-alone.md']
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** A key pressed after Right Ctrl cancels the control hold, but a key already down before Right Ctrl does not — so typing with Right Ctrl can switch control by accident (feature plan T12d, scenarios M2, M4).

**Approach:** `HoldGesture` (Task A of `plan-t12d-right-ctrl-alone.md`) tracks which keys the caller reported down. A Right Ctrl press that would start a control hold starts nothing when another key is down, and remembers that it was blocked; letting go of Right Ctrl at least the hold time after being blocked forgets the counted keys, so the second try works even if a release was lost.

</intent-contract>

## Implementation Notes

Oneshot: the feature plan (`plan-t12d-right-ctrl-alone.md`) already fixes the design; this run does only its Task A, one file, no review (pinned by the invocation).

- `crates/windowing/src/input/kvm_gesture.rs`: added `keys_down: Vec<PhysicalKey>` (capacity 16 reserved in `new`), `blocked: Option<Instant>`, `note_key`, `forget_keys`; `cancel()` clears `blocked`; `on_key` blocks a Right Ctrl hold when another physical key is down and forgets the keys on a Right Ctrl release at least the hold time after being blocked. `reset()`, `configure()` and `on_key`'s signature unchanged.
- 7 new tests covering matrix rows M1–M6 (letter or Left Ctrl first; released first; lost release; short tap; key press/wheel/cancel ending a block; `forget_keys`; mouse gesture unaffected).

## Plan Change Log

## Review Triage Log

Review: none (pinned by the invocation). No lenses launched.

## Verification

**Commands:**
- `CARGO_TARGET_DIR=target/host cargo test -p windowing --lib kvm_gesture -- --test-threads=1` -- expected: all tests pass, including the new blocked-hold tests (single-threaded per AGENTS.md).

## Auto Run Result

Status: built

Implemented Task A of `plan-t12d-right-ctrl-alone.md`: `HoldGesture` now counts keys the caller reports down; a Right Ctrl press with another key down starts no hold and remembers the block; a Right Ctrl release at least the hold time after the block forgets the counted keys, so the second try works even after a lost release. `cancel()` (and thus any key press, wheel, mouse press or cancel) ends a block without forgetting.

Files changed:
- `crates/windowing/src/input/kvm_gesture.rs` -- `keys_down`, `blocked`, `note_key`, `forget_keys`, blocked-hold logic in `on_key`, 7 new unit tests (matrix rows M1-M6 plus `forget_keys` and the mouse gesture).

Review: none, no lenses launched.

Verification: `CARGO_TARGET_DIR=target/host cargo test -p windowing --lib kvm_gesture -- --test-threads=1` -- 40 passed, 0 failed (7 new tests: `right_ctrl_alone_starts_the_hold`, `a_key_down_before_right_ctrl_blocks_the_hold`, `a_key_released_before_right_ctrl_does_not_block`, `a_lost_release_is_forgotten_after_a_full_blocked_hold`, `a_short_blocked_tap_keeps_the_keys_counted`, `another_action_ends_a_blocked_press_without_forgetting`, `forget_keys_unblocks_the_next_hold`, `the_mouse_gesture_is_not_blocked_by_keys`).

Residual risks: none within Task A. The behaviour only takes effect once Task B wires `note_key`/`forget_keys` into `window.rs`. Changes are left uncommitted per the invocation's instruction (no commit, no push).
