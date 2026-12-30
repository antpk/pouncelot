---
title: 'T12b task C: frames carry the newest carried-out switch number'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: 'ca074155d5a7c1f88f1e8aeac135f6cafa75ddba'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: ['AGENTS.md', '_bmad-output/plan-t12b-auto-control.md']
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** After a source switch the window cannot tell a picture of the previous source still in the channel from a picture of the source just switched to, so auto-control (task D) cannot know when the picture it waits for is really of the picked source.

**Approach:** Every `IncomingFrame` carries `switch_seq`: the newest `CaptureCommand::Switch` number the capture thread has carried out. The capture loop keeps a local counter that only moves up — a switch counts when the source now running (or starting) is the one it asked for: a successful `switch_capture_for_feed`, a no-op re-pick of the live current source, a switch folded into an ApplySources whose feed then runs, or a switch that chose a feed while idle whose source then opens. A rejected or out-of-range switch leaves the old number; the value is never reset, never lowered, and survives restarts, retries and ApplySources. Nothing in the window reads it yet (task D does).

</intent-contract>

## Implementation Notes

Oneshot route: the intent comes from the dispatch brief (task C and design note 5 of `_bmad-output/plan-t12b-auto-control.md`), which fixes the files, the rule and the test expectations, so no further plan structure is needed.

Rule detail from the code investigation (capture_loop.rs):
- Three places take `CaptureCommand::Switch`: the main-loop `for (new_feed, seq) in switches` loop (~1612), the apply fold-in `switches.iter()...last()` (~1530, folded into `ApplySources`' active feed; the Recreate arm skips the switch loop), and the idle loop `switches.into_iter()...last()` (~1320, no capture running yet).
- Carry the seq on: successful switch; no-op (`new_feed == current.feed` with a live session, the `continue`); a folded switch when the step is `Retarget(i)` (the pipeline already runs feed i) or when a `Recreate(i)`/idle-chosen source successfully opens on i. Never on `SwitchRejection` or an out-of-range feed.
- `done_switch_seq` is declared in the thread closure before `'run: loop` (next to `current_epoch` ~1253) so it survives `continue 'run`; a `pending_switch: Option<(usize, u64)>` carries a switch whose source has not opened yet and is adopted (max) when `create_capture_for_feed`/card-return succeeds on that feed.
- Pure rule function `carried_switch_seq(done, seq, SwitchOutcome)` with `SwitchOutcome::{Switched, NoOp, Rejected, OutOfRange}` in capture_loop.rs, tested for all four outcomes plus never-lowers.
- `IncomingFrame` literals to extend with `switch_seq: 0`: `crates/windowing/src/window/window_tests.rs:4671,4704`, `crates/cli_interface/src/feeds/capture_loop.rs:2047,2053`.
- Existing `TestLoop`/`spawn_mock_capture_thread` harness drives the real loop with mock capture and `CaptureCommand::Switch` — integration test: frames after a switch carry the new seq, and after re-picking the same source (no-op) the later seq; poll with `recv_timeout`, no sleeps.
- At most 200 changed lines; no `.unwrap()` in production code; no `cargo fmt`.

Run result (2026-12-29, oneshot, review none):
- `crates/windowing/src/window/window.rs`: `IncomingFrame.switch_seq: u64` added with the doc comment; nothing reads it in the window yet (task D).
- `crates/cli_interface/src/feeds/capture_loop.rs`: `SwitchOutcome` enum + pure `carried_switch_seq(done, seq, outcome)`; `done_switch_seq` (starts 0) and `pending_switch: Option<(usize, u64)>` declared in the thread closure before `'run`; stamped into every `IncomingFrame` sent (~1890). Carry points: successful `switch_capture_for_feed` (Switched), the no-op `continue` (NoOp), out-of-range `continue` (OutOfRange, no change), apply fold-in on `Retarget(i)` (Switched when the folded feed is i) and on `Recreate(i)` (pending), the idle loop's chosen feed (pending), and adoption (max) when a source opens on the pending feed. Never reset, never lowered.
- Test literals extended with `switch_seq: 0`: `crates/windowing/src/window/window_tests.rs:4671,4704`, `crates/cli_interface/src/feeds/capture_loop.rs` (frame_a/frame_b).
- Tests: 5 `carried_switch_seq_*` unit tests (success, no-op, rejected, out of range, never lowers) + `test_frames_carry_the_switch_number` driving the real loop via `spawn_mock_capture_thread` (switch to feed 1 → seq 7 on frames; re-pick feed 1 → seq 9; switch back → seq 11), polled with `recv_until_switch_seq` (no sleeps). Tests were written first and seen to fail (missing field/function) before the code.
- Verification (container): `cargo test -p cli_interface -- --test-threads=1` 218+2+3 passed; `cargo test -p windowing --lib -- --test-threads=1` 948 passed; `cargo check --all --all-targets` clean. Changed lines: exactly 200.
- Surprise: the dispatch command's filter `window_tests` matches 0 tests — the module is declared `mod tests` at `crates/windowing/src/window/window.rs:5437` (`#[path = "window_tests.rs"]`), so the working filter is `window::tests`; the full `--lib` run (948) was used instead.

## Plan Change Log

## Review Triage Log

## Auto Run Result

Status: built

Every `IncomingFrame` now carries `switch_seq`, the newest `CaptureCommand::Switch` number the capture thread has carried out, so the window can ignore a picture of the previous source still in the channel (design note 5; task D reads it).

Files changed:
- `crates/windowing/src/window/window.rs` -- `IncomingFrame.switch_seq: u64` with doc comment.
- `crates/cli_interface/src/feeds/capture_loop.rs` -- `SwitchOutcome` + pure `carried_switch_seq`; `done_switch_seq`/`pending_switch` in the thread closure; stamped into every frame; carry points: successful switch, no-op re-pick, apply fold-in (Retarget now, Recreate via pending), idle-loop choice (via pending), adoption when the pending feed opens; never reset, never lowered; 5 unit tests + 1 real-loop mock test.
- `crates/windowing/src/window/window_tests.rs` -- two `IncomingFrame` literals extended with `switch_seq: 0`.

Review: none, no lenses launched (pinned by the dispatch).

Verification (container, `pc.sh`): `cargo test -p cli_interface -- --test-threads=1` 218+2+3 passed; `cargo test -p windowing --lib -- --test-threads=1` 948 passed; `cargo check --all --all-targets` clean. Tests written first and seen red before the code. Changed lines: exactly 200.

Residual risks: nothing in the window reads `switch_seq` yet (task D); the rejected-switch path is covered by the pure-function test and the existing claim-based rejection test, not by a new live-loop test (a busy feed cannot be simulated with mock capture without the Linux-only flock trick).

## Verification

**Commands** (in the build container via the dispatch scratchpad script `pc.sh`):
- `cargo test -p cli_interface -- --test-threads=1` -- expected: all pass, including the new `carried_switch_seq` unit tests and the mock-loop switch-seq test
- `cargo test -p windowing --lib window_tests -- --test-threads=1` -- expected: all pass with the extended `IncomingFrame` literals
- `cargo check --all --all-targets` -- expected: clean (pre-existing warnings only)
