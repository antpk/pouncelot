---
title: 'T12d Task B: wire the hold detector into window.rs and cover it with tests'
type: feature
ticket: ''
created: '2026-12-30'
status: built
baseline_revision: '02b48caf9fdc9f80e3f090c3cf21c51e40e7c10d'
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

**Problem:** `HoldGesture` already blocks a Right Ctrl hold when another key is down (Task A), but nothing in `window.rs` tells it which keys are down, so the block never fires in the real app (feature plan T12d, scenarios M2, M4, M7).

**Approach:** `window.rs` reports every key to the detector — real, synthetic and repeated keyboard events, plus keys the Windows hook swallowed — and forgets the counted keys when focus is lost or the hook says keys were lost. Four tests cover both block directions, the forget-after-a-full-blocked-hold recovery, focus loss, and the hook path.

</intent-contract>

## Implementation Notes

Oneshot: the feature plan (`plan-t12d-right-ctrl-alone.md`) already fixes the design; this run does only its Task B, two files, no review (pinned by the invocation). Task A (`kvm_gesture.rs`) is committed and unchanged.

- `crates/windowing/src/window/window.rs`:
  - `WindowEvent::KeyboardInput` arm: `note_key(event.physical_key, pressed)` runs before the `is_synthetic` guard and before `handle_keyboard_input`, so synthetic events and repeats are counted and still never reach `handle_keyboard_input`.
  - `forward_hook_record`: `note_key(PhysicalKey::Code(code), record.down)` runs right after the scan-code match and before the control-off/list/modal early return and before `on_key`, so a swallowed Windows key is counted even though winit never sees it.
  - `set_focused(false)`: `forget_keys()` after the existing `reset()`, so keys held across a focus loss are not counted on refocus.
  - `collect_hook_keys`: `forget_keys()` in the branch where the inhibitor reports keys were lost. Not added to `reset()` or to the bar-drag path.
- `crates/windowing/src/window/window_tests.rs`: 4 new tests next to the existing Right Ctrl hold and hook tests — block in both directions (off→on, on→off), forget-after-a-full-blocked-hold then switch, focus loss forgets, and a swallowed hook record blocks until its release record unblocks.

## Plan Change Log

## Review Triage Log

Review: none (pinned by the invocation). No lenses launched.

## Verification

**Commands:**
- `CARGO_TARGET_DIR=target/host cargo check -p windowing --tests` -- expected: clean, no errors.
- `CARGO_TARGET_DIR=target/host DISPLAY=:99 cargo test -p windowing -- --test-threads=1` -- expected: all lib and integration tests pass under Xvfb, single-threaded per AGENTS.md.
- The 4 new tests run 30 times via the built test binary -- expected: no flaky runs.

## Auto Run Result

Status: built

Implemented Task B of `plan-t12d-right-ctrl-alone.md`: `window.rs` now tells the hold detector every key (real, synthetic, repeat, and Windows-hook-swallowed) and forgets the counted keys on focus loss or when the hook reports keys were lost, so the Task A block actually fires and recovers.

Files changed:
- `crates/windowing/src/window/window.rs` -- `note_key` in the `KeyboardInput` arm (before `handle_keyboard_input`, covers synthetic + repeat), `note_key` in `forward_hook_record` (before the early return), `forget_keys` in `set_focused(false)` and in the lost-keys branch of `collect_hook_keys` (+12/-1).
- `crates/windowing/src/window/window_tests.rs` -- 4 new tests (+83).

Review: none, no lenses launched.

Verification: `cargo check -p windowing --tests` clean. Full suite `cargo test -p windowing -- --test-threads=1` under `DISPLAY=:99` -- lib 1018 passed 0 failed; integration_input 7, integration_state 4, integration_window 7, overlay_gpu_render 23, overlay_states_render 3, doc-tests 1 -- all ok. The 4 new tests ran 30 times, 0 failures: `a_key_already_down_blocks_the_right_ctrl_hold_in_both_directions`, `a_full_blocked_hold_forgets_a_lost_key_release`, `losing_focus_forgets_a_counted_key`, `a_swallowed_hook_key_blocks_and_its_release_unblocks`.

Residual risks: none within Task B. Changes are left uncommitted per the invocation's instruction (no commit, no push). Pre-existing uncommitted README.md and docs/configuration.md edits (Task C content) were present in the working tree and left untouched.