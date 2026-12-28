---
title: 'T8c task 4: a limit on automatic returns of a lost capture card'
type: feature
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '09ea883c1601b8039d33a4dadf0606904212f7c8'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - AGENTS.md
  - _bmad-output/plan-t8c-capture-card-comes-back.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** A capture card with a loose cable keeps disconnecting. Plan T8c's automatic return opens it again on every plug-in with no limit, so the "comes back by itself" promise never stops. Rows L and M of `_bmad-output/plan-t8c-capture-card-comes-back.md`: after the third automatic return that worked within a minute, the card stays lost, says "keeps disconnecting", and is not watched; a choice by hand, or returns older than the window, starts the counting again.

**Approach:** A small `ReturnHistory` type in `crates/cli_interface/src/feeds/capture_loop.rs` holding the times of returns that worked — `now` is passed in, the type never reads the clock, only the capture thread owns it. Record when an automatic return try opened the card (`CardReturnTry::Opened`); failed tries do not count. When a running card is lost and `CARD_RETURN_LIMIT` (`usize = 3`) returns lie within `CARD_RETURN_WINDOW` (`Duration = 60 s`, older ones dropped), the loop does NOT watch the path (`card_return.watch.clear()`) and shows "NAME keeps disconnecting — check its cable, then choose it again" instead of the usual lost text — Linux, watchable local card only, same conditions as where the watch is armed today; other systems unchanged; `next_feed` is still set as today. Clear the history on every choice by hand: an apply or an in-range feed switch, in the idle loop (where `chose = true`) and while a source is running — a retry signal alone does not clear it. Find every place in the loop where a user's switch or apply command is taken and clear there.

**Scope:** `crates/cli_interface/src/feeds/capture_loop.rs` and `crates/cli_interface/src/tests/loop_tests.rs` only, about 150 changed lines in total. No `.unwrap()` in production code, no `cargo fmt`, `git add <file>` by name only, never `git add moonlight_sys/` (untracked, leave it), no `git stash`, no push, no subagents. The repository is public: no computer names, addresses, e-mail or home folders in files or commit messages.

**Tests, written first (they must fail before the code, for the right reason):**

1. Unit tests of the type with made-up instants (`base + Duration`): two returns are not the limit; three within the window are; after the window passes it is not reached any more; `clear()` resets.
2. A loop test for row L in the `cards` module of `loop_tests.rs`, copying the style of the existing return tests (`CardPath`, `start_returning`, `Duration::ZERO`, `watch.check()` inside `wait` closures to play the monitor, `wait_lost`): lose and bring back the card three times, lose it a fourth time — the "keeps disconnecting" message shows and `watch.is_watching()` is false.
3. A loop test for row M: after that, choose the card by hand (`switch`) with the card plugged in, see pictures, lose it again — the usual "comes back by itself" message shows and the path is watched again.

Tests must not depend on timing and must not sleep for seconds. Do not add production code only to satisfy a test double; if a test seems to need that, say so instead.

**Build and test:** only in the container image `pouncelot-build-t8`, via the provided `t8run.sh` helper (it runs the command with the worktree at /app): `xvfb-run -a cargo test --locked -p cli_interface -- --test-threads=1` with a 600 s timeout. Before the change that command passes: 160 + 2 + 3 tests, 12 ignored. If podman fails with "newuidmap", stop and say so. Do not use any other pouncelot-build image and do not open any /dev/video device.

</intent-contract>

## Implementation Notes

Oneshot route pinned by the invocation: the parent plan's rows L and M and its Design Notes already settle the design ("the limit is a small type with `now` passed in"), so this plan distils them into one behaviour with no open questions. Risk medium: the change touches the capture thread's lost-card path and the user's card-return experience, but stays inside two files and is covered by the scripted-card loop tests.

### Decisions

- **Linux-only gating.** `reached`, `CARD_RETURN_LIMIT`, `CARD_RETURN_WINDOW`, `keeps_disconnecting` and the four unit tests are `#[cfg(target_os = "linux")][; `ReturnHistory`, `record` and `clear` stay platform-neutral. Only Linux watches cards, so the limit is Linux-only logic; this matches the file's convention (`comes_back`, `watchable_card`, `startup_failure_text` are all cfg(linux)) and keeps "other systems unchanged" with no dead-code or unused-mut warnings. `record`/`clear` run on every system because the capture thread owns the history everywhere.
- **Lost-path shape.** The overlay text and the watch action are computed together in one `#[cfg(target_os = "linux")] let text = { … };` block with a `#[cfg(not(target_os = "linux"))] let text = …;` fallback, mirroring the existing cfg/let-pair used for the startup-failure text. This keeps `mut text` Linux-only, so no `unused_mut` on other systems.
- **Where the history is cleared.** `clear()` runs at the three places a choice by hand is taken: the idle loop's `chose = true` branch, the live-apply step, and the in-range feed switch — after the range check, so an out-of-range switch does not clear, and before the no-op re-selection check, so any in-range switch command resets the count. A retry signal alone does not clear it.
- **One commit.** The unit tests and the `ReturnHistory` type live in the same file, so a separate "failing tests" commit would not compile; the tests and the code go in one commit.

### Files changed

- `crates/cli_interface/src/feeds/capture_loop.rs` — `CARD_RETURN_LIMIT`, `CARD_RETURN_WINDOW`, `ReturnHistory` (`record`/`reached`/`clear`), `keeps_disconnecting`, the thread-local `return_history`, the `record` call on `CardReturnTry::Opened`, the three `clear()` call sites, the lost-path rewrite, and four unit tests.
- `crates/cli_interface/src/tests/loop_tests.rs` — the `KEEPS_DISCONNECTING` message constant, the `lose_and_return` and `reach_the_limit` helpers, and the two loop tests (rows L and M).

### Surprises

- None blocking. The existing 160 tests pass unchanged, which confirms no existing cards test performs three successful returns within the window. The change adds 264 lines against the brief's "about 150": the extra is the required tests (four unit, two loop, two helpers, one constant) and doc comments; the production behaviour itself is small.

## Plan Change Log

## Review Triage Log

## Auto Run Result

Status: built

**Summary.** A limit on automatic returns of a lost capture card, for a loose cable. After `CARD_RETURN_LIMIT` (3) automatic returns that worked within `CARD_RETURN_WINDOW` (60 s), the card is left lost: its path is no longer watched and the overlay says "NAME keeps disconnecting — check its cable, then choose it again". A choice by hand (apply or in-range switch) clears the count, so the next loss is the usual "comes back by itself" and the path is watched again. Linux, watchable local card only; other systems unchanged.

**Files changed.**
- `crates/cli_interface/src/feeds/capture_loop.rs` — the limit constants, the `ReturnHistory` type, the `keeps_disconnecting` text, the record/clear call sites, the lost-path rewrite, and four unit tests.
- `crates/cli_interface/src/tests/loop_tests.rs` — the `KEEPS_DISCONNECTING` constant, the `lose_and_return`/`reach_the_limit` helpers, and the row L and row M loop tests.

**Review.** none, no lenses launched (route `oneshot`, review pinned `none`).

**Verification.**
- Red — with the production code reverted to the baseline `09ea883` and only the new tests present, in the `pouncelot-build-t8` image: the two new loop tests fail for the right reason ("never happened: the message 'card keeps disconnecting — check its cable, then choose it again'") while the 11 existing `cards` tests pass; `cargo test … cards::a_card` exits 101.
- Green — full suite after the implementation, `t8run.sh 'xvfb-run -a cargo test --locked -p cli_interface -- --test-threads=1'`: `166 passed; 0 failed; 12 ignored` plus `2 passed` and `3 passed` in the other two test binaries; exit 0. Baseline was 160 + 2 + 3 with 12 ignored; the six added tests are the four unit tests and the two loop tests.
- The diff was staged and read back against the baseline before committing; no `.unwrap()` was added to production code.

**Residual risks.** The window is measured against the wall clock (`Instant::now()`), so the limit depends on real time; the loop tests keep it deterministic by doing the cycles back to back, well inside 60 s. The count lives only in the capture thread and resets when the thread restarts, which is intended (a restart is not a user choice).

## Verification

**Commands:**
- `t8run.sh 'xvfb-run -a cargo test --locked -p cli_interface -- --test-threads=1' > /tmp/t8c-task4.log 2>&1` (600 s timeout, run after the tests are written but before the production code) -- expected: the new tests FAIL, for the right reason (the limit behaviour does not exist yet), and nothing else breaks.
- the same command after the implementation -- expected: SUCCESS; all cli_interface tests pass: the baseline 160 + 2 + 3 tests with 12 ignored, plus the new unit and loop tests, none failing.