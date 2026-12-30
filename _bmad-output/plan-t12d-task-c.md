---
title: 'T12d Task C: close the review test gaps around the Right Ctrl hold block'
type: feature
ticket: ''
created: '2026-12-30'
status: built
baseline_revision: 'aa52e717f06471ee6aa5daae872ac41a0cccfef8'
route: oneshot
route_source: pinned
risk: low # tests only; no production code changes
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

**Problem:** The Helium review of T12d (Right Ctrl counts only when pressed alone) found test gaps: no test that lost hook keys are forgotten, none that the hook path counts keys while a list is open, and none for Right Ctrl already noted down, unnamed physical keys, repeated notes, a late second release, or the quit hold under the block.

**Approach:** Add tests only — six in the `kvm_gesture.rs` test module and two in `window_tests.rs` — covering exactly those gaps. Production code stays untouched; a test that exposes a real bug stops the run and reports it instead of changing code or the expectation.

</intent-contract>

## Implementation Notes

Oneshot: the feature plan (`plan-t12d-right-ctrl-alone.md`) already fixes the design; Tasks A and B are built and committed. This run does only its Task C as re-scoped by the invocation: TESTS ONLY in `crates/windowing/src/input/kvm_gesture.rs` (test module) and `crates/windowing/src/window/window_tests.rs`. The docs half of the original Task C is already committed (`1d63f87`, `aa52e71`).

Tests to add (review findings V1–V5, V7):

1. `crates/windowing/src/input/kvm_gesture.rs`:
   - (a) a `ControlRight` already noted down does not block its own hold (the block check skips Right Ctrl itself);
   - (b) `PhysicalKey::Unidentified(NativeKeyCode::Xkb(99))` noted down blocks the hold (unnamed physical keys count);
   - (c) noting KeyA down three times and up once leaves it not counted (notes dedupe; one release removes);
   - (d) a Right Ctrl press with `may_start` false while KeyA is down, then a Right Ctrl release after the hold time, forgets nothing — the next hold is still blocked (no `blocked` mark was set);
   - (e) after a short blocked tap, a later second Right Ctrl release after the hold time forgets nothing (the block mark was consumed by the first release);
   - (f) with KeyA down, the Esc/Q quit hold (`start_quit`) still ends in `LetGo::Quit` (the block never touches quit holds).
2. `crates/windowing/src/window/window_tests.rs`, next to `collect_reporting_lost_keys_releases_everything`: a key noted down is forgotten when the hook reports lost keys, so the next Right Ctrl hold switches (V1).
3. `crates/windowing/src/window/window_tests.rs`, next to `an_open_list_does_not_forward_hook_records`: with the feeds list open, a swallowed Windows key press record still counts as down (after closing the list Right Ctrl is blocked), and its release record arriving while the list is open stops counting it (next hold switches) (V2).

Result: all 8 tests added and passing, no production code changed, no test exposed a bug.

- `crates/windowing/src/input/kvm_gesture.rs` (test module): `right_ctrl_already_noted_down_does_not_block_its_own_hold`, `an_unnamed_physical_key_counts_as_down`, `repeated_notes_of_one_key_are_counted_once`, `a_press_that_could_not_start_needs_no_forgetting`, `a_second_release_after_a_short_tap_forgets_nothing`, `a_key_down_does_not_block_the_quit_hold`.
- `crates/windowing/src/window/window_tests.rs`: `lost_hook_keys_are_forgotten_and_the_next_hold_switches` (after `collect_reporting_lost_keys_releases_everything`), `hook_keys_are_counted_while_a_list_is_open` (after `an_open_list_does_not_forward_hook_records`).

Verification run: `CARGO_TARGET_DIR=target/host DISPLAY=:99 cargo test -p windowing --lib -- --test-threads=1` — 1026 passed, 0 failed. The full `cargo test -p windowing -- --test-threads=1` also passes (lib + all integration tests). The 8 new tests run 30 times through the built test binary — 0 failures.

## Plan Change Log

## Review Triage Log

Review: none (pinned by the invocation). No lenses launched.

## Verification

**Commands:**
- `CARGO_TARGET_DIR=target/host DISPLAY=:99 cargo test -p windowing --lib -- --test-threads=1` -- expected: all windowing lib tests pass single-threaded under Xvfb (per AGENTS.md `make test-windowing`).

**Manual checks:** none beyond the tests; the run must not change production code, must not commit or push, and must never run `cargo fmt`.

## Auto Run Result

Status: built

Implemented Task C of `plan-t12d-right-ctrl-alone.md` as re-scoped by the invocation: tests only. Eight new tests close the Helium review's test gaps (V1, V2, V3, V4, V5, V7) around the Right Ctrl hold block. No production code changed; no test exposed a bug.

**Summary of implemented change:** six detector-level tests in the `kvm_gesture.rs` test module (Right Ctrl noted down does not block its own hold; an unnamed `PhysicalKey::Unidentified(Xkb(99))` blocks; repeated notes count once and one release removes; a press with `may_start` false sets no block mark so a late release forgets nothing; a second release after a short tap forgets nothing; the Esc/Q quit hold still ends in `LetGo::Quit` with KeyA down) and two window-level tests in `window_tests.rs` (hook-reported lost keys are forgotten so the next hold switches; the hook path counts a swallowed key while the feeds list is open and its release record counts out).

**Files changed:**
- `crates/windowing/src/input/kvm_gesture.rs` — six tests added to the existing test module.
- `crates/windowing/src/window/window_tests.rs` — two tests added next to `collect_reporting_lost_keys_releases_everything` and `an_open_list_does_not_forward_hook_records`.
- `_bmad-output/plan-t12d-task-c.md` — this plan file (new).

**Review:** none, no lenses launched.

**Verification performed:**
- `CARGO_TARGET_DIR=target/host cargo check -p windowing --tests` — clean.
- `CARGO_TARGET_DIR=target/host DISPLAY=:99 cargo test -p windowing --lib -- --test-threads=1` — 1026 passed, 0 failed.
- `CARGO_TARGET_DIR=target/host DISPLAY=:99 cargo test -p windowing -- --test-threads=1` — lib plus every integration test passed (7 + 4 + 7 + 23 + 3 + 1).
- The 8 new tests run 30 times through the built test binary — 0 failures.

**Residual risks:** none found. Left uncommitted on purpose: the invocation forbade committing, pushing and `git stash`, so the changes above sit in the working tree for the orchestrator to review and commit. The pre-existing untracked `moonlight_sys/` clone at the repo root (a stray before the move to `crates/moonlight_sys/`) was not touched.
