---
title: 'Window tests in their own file, old single-target KVM fields gone (T1: 4.3, 7.1)'
type: refactor
ticket: ''
created: '2026-12-26'
status: built
baseline_revision: '536bd86551857fa12f300477c52d3d21e0379692'
route: full
route_source: auto
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
context: ['_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md', 'AGENTS.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** INV-1, INV-2, INV-3

**Problem:** Half of `windowing/src/window.rs` is tests, and `WindowManager` still carries a single input sink and two KVM state fields from before `KvmManager`. Production always installs a `KvmManager`, so only tests use the old path, and about 24 of them test it instead of the real one.

**Approach:** Move the tests to `window_tests.rs` unchanged (4.3). Then move the tests to `KvmManager`, and only after that remove the old fields and their fallbacks (7.1).

**Success signal:** the old names are gone from `windowing/`, and the same tests pass as before.

## Boundaries & Constraints

**Always:**
- INV-1: no CH9329 configuration is sent and that code path is not changed; `input_forwarder` is not touched.
- INV-2: nothing changes for the user.
- INV-3: the move is a commit of its own.
- Decision, no `KvmManager`: `WindowManager` behaves like a manager with no active target. State is Passive, there is no sink, and control cannot be taken (`can_control()` is false; it was true). `kvm_manager` stays an `Option`.
- Decision: `set_kvm_sender` and `set_kvm_active` are removed, as neither has a production caller.

**Never:** `cargo fmt`; deleting or weakening a test whose subject still exists; other parts of `window.rs` (7.3); changes in `kvm_manager.rs` production code.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| INV-2 | Manager with enabled target | toggle, keys, mouse | as before | as before |
| INV-2 | Manager, view-only target | input | no sink, no control | as before |
| INV-2 | No manager (tests only) | hold gesture, state query | Passive, no sink, `can_control()` false | none |

</frozen-after-approval>

## Code Map

- `windowing/src/window.rs:6162-6163` -- `#[cfg(test)] mod tests {`, to the end of the file (11781). No multi-line strings in it; every non-empty line is indented by at least 4 spaces. 202 `#[test]`.
- `window.rs:192-200, 262-267, 441-442, 460` -- the old fields and their start values.
- `window.rs:1676-1815` -- `set_kvm_sender`, the fallbacks, `set_kvm_active`, `set_kvm_state`.
- `window.rs:2926-2931` -- `can_control`: `map_or(true, ..)`.
- `kvm_manager.rs:868` -- `KvmManager::with_sinks(sinks)`: test helper, one enabled target per sink, feed 0 active, all Passive. Reuse.
- `kvm_manager.rs:923` -- `set_active_kvm_state`: sets the state without the window's transitions, like writing the old field.
- `cli_interface/src/main.rs:1252-1263` -- the only production set-up; the manager is always installed.
- Test fixtures: `wm_with_fake_sink`, `wm_kvm_active`, `app_with_bar`, `wm_with_status`, `wm_with_devices`, `wm_running`.

## Tasks & Acceptance

**Execution:**
- [x] T1 `window.rs`, `window_tests.rs` -- pure move, one commit (about 5,600 moved lines)
- [x] T2 `window_tests.rs` -- helpers `set_kvm` and `wire_ch9329`; the 24 `set_kvm_sender` places use a `KvmManager` (about 150 lines)
- [x] T3 `window_tests.rs` -- the fake-sink fixtures and all other uses of the old fields go through the manager; hold tests without a manager get one (about 120 lines)
- [x] T4 `window.rs`, `window_tests.rs` -- remove the fields, `set_kvm_sender`, `set_kvm_active` and the fallbacks; a test for the no-manager case (about 130 lines)
- [x] T5 plan and initiative -- tick 4.3 and 7.1

**Acceptance Criteria:**
- INV-3: WHEN the move commit is compared with indentation ignored, the moved text shall be identical, with 202 `#[test]`.
- INV-2: WHEN T2 and T3 are done, all tests shall pass with production code untouched.
- INV-2: WHEN T4 is done, `grep -rnE "kvm_sender|set_kvm_active"` in `windowing/` shall find nothing, and `WindowManager` shall have no `kvm_active` or `kvm_state` field.

## Implementation Notes

- The move (f42a252) was compared line by line with the original: identical apart from 4 leading spaces.
- 23 tests called `set_kvm_sender`, not 24. No test was deleted; one was added (`without_a_kvm_manager_control_cannot_be_taken`), so 903 library tests.
- Assertions removed, because what they checked is gone: `legacy.take()` is empty in two tests (the old single sink), and two on `set_kvm_active` in `shortcut_inhibit_follows_kvm_state_focus_feed_switch_and_shutdown`.
- `a_source_change_cancels_the_hold` ran without a manager and would have passed without testing anything, because no hold can start there now. It has a manager, and checks that the hold runs before the change and not after it.
- Seven hold tests relied on the two old state fields disagreeing; they now start with control off.

## Plan Change Log

## Review Triage Log

- 2026-12-26, Gemini Helium (medium) and Qwen4 (medium), whole branch: no findings (high 0, medium 0, low 0, false 0, maybe-false 0). Both compared the old and new state, sink and control functions for each state of the manager, and checked the changed tests for ones that no longer test anything.
- Checks after the last code change: `make ci-local` 2023 tests passed, `make check-windows` and `make check-macos` passed.

## Design Notes

Tests move first, while the old fields still exist: a manager already wins over them, so each test shows that it holds on the real path before anything is removed.

The old test set-up used one channel for both feeds. Two targets that share one sink (`with_sinks` with a clone per feed) keep that meaning; it is also a real case, two feeds on one CH9329. State is per target, so after a feed switch the new target is Passive.

## Verification

**Commands:**
- `CARGO_TARGET_DIR=target/host cargo test -p windowing -- --test-threads=1` -- same tests pass
- `make ci-local`, `make check-windows`, `make check-macos` -- pass
