---
title: 'T12 task F: Windows hook decision logic and key-order queue'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: '8ec7aee'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/plan-t12-system-keys.md
  - AGENTS.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** On Windows, Alt+Tab and the Windows key act on the controlling computer instead of the remote source (`_bmad-output/plan-t12-system-keys.md`, section 6.2, P2-REQ-06). The low-level keyboard hook that must swallow those keys needs decision logic — which presses to swallow, how repeats and lost releases are tracked, and how swallowed keys are put back in order against the keys winit delivers — that is pure, allocates nothing in the hook callback, and is testable on Linux before any Windows API exists.

**Approach:** Add `crates/windowing/src/platform/hook_logic.rs` with `HookLogic` (per candidate/Ctrl key: at most one Ours or System entry, 2 s repeat window, gate-controlled records), `KeyOrder` (queue that puts the two key paths back in order, giving up a never-delivered passed key after 100 ms) and the supporting types `HookKey`, `Gate`, `Record`, `Verdict`, `EXTENDED`, `WATCHED_AT_START` — exactly the API in the dispatch prompt, all `pub(crate)`. Tests first, in `crates/windowing/src/platform/hook_logic_tests.rs` (declared from `hook_logic.rs`), covering every row of the plan's "Hook key sequences" table with real vk/scan values, the stale and queue-full cases, `start` with a held key, the KeyOrder cases, and a property-like sequence test. No Windows APIs, no new crates; the module is unused on non-Windows until task G.

</intent-contract>

## Implementation Notes

Oneshot run: the dispatch prompt carries the full API, the six rules of `on_key`, the `start`/`clear`/`holds_any` semantics and the KeyOrder semantics, so this plan records scope, constraints and verification only. Constraints from the dispatch: no sudo, no installs, no push, no `cargo fmt`, no `.unwrap()` outside tests, no other agents started, untracked `moonlight_sys/` ignored; build and test only through `t8.sh`; the commit ends with `Co-Authored-By: Claude Sonnet 5.6 <noreply@anthropic.com>`. The plan file `_bmad-output/plan-t12-system-keys.md` must not be edited.

Decisions and surprises from the run:

- Tests first: the test file was written against stub implementations (`swallow: false`, no records) and run — 19 of 23 tests failed, the 4 passes being vacuous (the constants check and three KeyOrder tests the stubs satisfy by doing nothing). Only then was the real logic written.
- `Gate` and `Record` carry `#[derive(Clone, Copy)]` (and `PartialEq, Eq, Debug` on `Record`) so tests and the later wiring can reuse values without changing the API's names or shapes.
- The idle timer reset on front change is implemented in `KeyOrder::before`: draining up to and including the matched record always removes the queue's front record, so `before` sets `waiting_since = None`. A test pins this: a passed record at the new front gets its own 100 ms even though the old front was seen longer ago.
- `on_key` keeps state in a fixed `[Option<Held>; 8]` indexed by a match on vk — no allocation, no hashing, no locking, per the dispatch.
- Two test bugs were found and fixed while getting green (both in tests, not logic): the Alt+Tab test never released Tab (so `holds_any` was correctly still true), and a `before` call used the wrong key direction for the record it should match.

## Verification

**Commands:**
- `t8.sh 'cargo test -p windowing --lib -- --test-threads=1 hook_logic'` -- expected: every hook_logic test passes; before the implementation the same command fails to compile or the new tests fail (tests-first evidence recorded in the commit message or Implementation Notes)
- `t8.sh 'cargo clippy -p windowing --all-targets'` -- expected: no new warnings attributable to `platform/hook_logic.rs` or `platform/hook_logic_tests.rs` (the crate has a pre-existing warning backlog)

## Auto Run Result

Status: built

**Summary:** Pure decision logic for the Windows low-level keyboard hook (`HookLogic`: which presses to swallow, 2 s repeat window for lost releases, AltGr and injected keys pass, gate-controlled records) and the window-side key-order queue (`KeyOrder`: swallowed records go out before the winit delivery they precede, a never-delivered passed record is given up after 100 ms). No Windows APIs, no new crates, no allocation in `on_key`; compiles and is fully tested on Linux.

**Files changed:**
- `crates/windowing/src/platform/hook_logic.rs` -- the logic, types and constants (new, 337 lines)
- `crates/windowing/src/platform/hook_logic_tests.rs` -- 23 tests, tests-first (new, 626 lines)
- `crates/windowing/src/lib.rs` -- declare the module next to `shortcut_inhibit` (2 lines)
- `_bmad-output/plan-t12-task-f.md` -- this plan

**Review:** none, no lenses launched (route `oneshot`, review pinned `none`).

**Verification:**
- `t8.sh 'cargo test -p windowing --lib -- --test-threads=1 hook_logic'`: 23 passed, 0 failed. Tests-first evidence: against the stubs the same command failed 19 of 23 (recorded in the commit message).
- `t8.sh 'cargo clippy -p windowing --all-targets'`: no warnings in the two new files. One `clippy::unnecessary_lazy_evaluations` warning in `hook_logic.rs` (`bool::then` closure) was fixed to `then_some` during the run; the crate's pre-existing warning backlog is untouched.

**Residual risks:**
- The module is unused on non-Windows until tasks G/H wire it; the file-level `#![allow(dead_code)]` could hide genuinely dead code if the wiring diverges from this API.
- The `before`/`idle` ordering rules are exercised only against synthetic records here; real winit delivery order is validated in task H on Windows.
- `Instant`-based give-up assumes the caller passes monotonic instants (the winit event loop does).
