---
title: 'T8c task 3 tests: a lost capture card comes back by itself (failing, tests only)'
type: feature
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '8832ae56fca6bd75fcbce55a38ca5b7c216691d1'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/plan-t8c-capture-card-comes-back.md
  - AGENTS.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** Task 3 of `_bmad-output/plan-t8c-capture-card-comes-back.md` (rows A–K, N, O of its matrix) has no tests yet. The production code that brings a lost card back does not exist; the next task writes it.

**Approach:** Tests only, in `crates/cli_interface/src/tests/loop_tests.rs`: the new `cards` tests, the `Script` fields, the `CardPath` rebuild and the two new message constants. They must compile now and FAIL now — that is the intent, not unfinished work. No production code, no edit of the T8c plan file, no push.

## Spec

File: only `crates/cli_interface/src/tests/loop_tests.rs` (module `cards`, and the `Script` struct in the same file).

**The feature's shape (for the tests):** the capture thread gets `CardReturn { watch: device_manager::CardWatch, delay }`. A test makes the watch itself, keeps a clone via a new helper, and plays the monitor by calling `watch.check()` inside the `wait` closure (`wait("...", &running, || { watch.check(); <condition> })`) so no test depends on timing. `watch.is_watching()` shows whether the thread watches a path. `delay: Duration::ZERO` except where a test says "long delay" (3600 s).

**Helpers:**
- `CardPath` rebuild: a `tempfile::TempDir`; `unplug` renames `card` to a fresh `gone-N` name (kept until drop, so a later `plug` gets a new inode while the old one lives); `plug` writes a new `card`; add `replug()` = unplug + plug. Existing tests must still pass unchanged.
- `Script`: add `card_fails_times: usize` (the next N card opens fail) and `card_unplugs_on_fail: Option<String>` (while such an open fails, remove that path).
- New constants: `NOT_CONNECTED = "card is not connected — plug it in and it comes back by itself"`, `STOPPED_WORKING = "card stopped working — plug it in again, or choose it again"`. Existing tests use the constants, so they fail too until the next task; expected.
- New helper in `cards`: `start_returning(devices, delay, setup) -> (TestLoop, CardWatch)`, built like `start` but via `TestLoop::start_with_return` (already in `tests/test_support.rs`) with the test's watch and delay.

**Losing a card:** `path.unplug()` + `script().video = Video::Broken(11)`, then `wait_lost`; set `video` back to Pictures-capable when a reopened card must give pictures.

**Tests** (one `#[test]` each, named after the behaviour):
1. lost with path gone, plug, check → opens again, new pictures, last problem `None`, no command sent.
2. path replaced BEFORE the loss is noticed (`replug()` then `Broken(11)`) → comes back after check.
3. lost with the same path and node → many checks and `settle()` later still one "card open"; message `STOPPED_WORKING`.
4. as 3, then `replug()` → comes back.
5. card missing at start-up (unplug before start, `card_fails` true) → then `card_fails` false, plug → comes back.
6. lost, switch to a network source (`game()`), then plug + check + settle → card not opened again, `!watch.is_watching()`.
7. long delay: lost, plug, check, settle → not opened (it waits before trying); then switch to `game()` → it opens and the card is never opened.
8. lost, plug with `card_fails_times = 2` → comes back on the third try; between the loss and the return no problem line other than the one `NOT_CONNECTED`, then `None`.
9. lost, plug with `card_fails` true → exactly 3 more "card open" calls, then exactly one "Can't open card: scripted" message; `replug()` + checks → 3 more tries.
10. lost, plug with `card_fails_times = 1` and `card_unplugs_on_fail` → no new message, still watching; then plug + check → comes back.
11. lost, then the test holds `device_manager::claims::try_claim(&path.path)`, plug, check → message "card is in use in another Pouncelot window", no "card open" call, `!watch.is_watching()`.
12. lost, then `apply(&running, vec![])` → `!watch.is_watching()`; plug + check + settle → not opened.
13. a switch to a missing second card while the first source runs fine (rejected) → `!watch.is_watching()`.
14. (`#[cfg(feature = "audio")]`) like `a_lost_card_chosen_again_restarts_its_sound`, but the card comes back by plug + check instead of a switch: the dead test capture stream is closed.

No test may hang: every wait keeps the existing 12 s deadline in `wait`.

## Boundaries

- Never change production code; never edit `_bmad-output/plan-t8c-capture-card-comes-back.md`; never push; never run `cargo fmt`; leave the untracked `moonlight_sys/` alone.
- The repository is public: no computer names, addresses or home folders in anything committed.

</intent-contract>

## Implementation Notes

Oneshot: the invocation brief is the full spec; it is captured above verbatim in substance so step-03 needs nothing else. Tests are meant to fail at commit time — the check step reports which fail and why instead of demanding green.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**
- `podman run --rm --init -v pouncelot-cargo-registry:/usr/local/cargo/registry:Z -v pouncelot-cargo-git:/usr/local/cargo/git:Z -v "$PWD":/app:Z pouncelot-build-t8 bash -ec "xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked -p cli_interface cards -- --test-threads=1"` -- expected: the crate COMPILES; existing card tests that do not touch the changed constants still pass; the new tests and the constant-using tests fail with the intended assertions (never a compile error, never a hang). Long output goes to a file; read only result lines and failures. If podman fails with "newuidmap", stop and report.

## Auto Run Result

- Status: built
- Summary: tests only, for T8c task 3 of `plan-t8c-capture-card-comes-back.md` (matrix rows A–K, N, O). 14 new tests in `crates/cli_interface/src/tests/loop_tests.rs`, module `cards`, plus the helper changes they need: `CardPath` rebuilt on a `tempfile::TempDir` so every `plug` makes a new inode while the old one lives (`unplug` renames `card` to a fresh `gone-N`, kept until drop; new `replug()` = unplug + plug); `Script` fields `card_fails_times` and `card_unplugs_on_fail`, honoured by `open_fake_card`; the two frozen message constants `NOT_CONNECTED` and `STOPPED_WORKING`; and the helper `start_returning(devices, delay, setup) -> (TestLoop, CardWatch)` driving the existing `TestLoop::start_with_return` with the test's own watch. No production code changed; the tests are committed failing on purpose — the next task writes the code.
- Files changed:
  - `crates/cli_interface/src/tests/loop_tests.rs` — the whole change above (+563/−15 lines).
  - `_bmad-output/plan-t8c-task3-failing-tests.md` — this run's plan file.
- Review: none, no lenses launched.
- Verification performed: the plan's podman command, in the `pouncelot-build-t8` image under Xvfb, full log kept at `/tmp/t8c-task3-test-run.log` (291 s): the crate COMPILES; result `4 passed; 24 failed; 0 ignored; 144 filtered out`; no hang — every failure is the existing 12 s `wait` deadline panicking "never happened: …". This matches the Verification expectation exactly.
  - Passing (4): `capture_loop::tests::feed_info_tells_capture_cards_from_network_hosts` (matched the `cards` filter by name) and three existing card tests that touch neither the changed constants nor the new behaviour: `a_card_that_cannot_be_opened_says_why`, `errors_not_in_a_row_do_not_end_the_card`, `ten_errors_then_a_picture_show_nothing`.
  - Failing (24), each at its first `wait` for the new frozen text, because production still sends the old texts — the intended state: 17 wait for `NOT_CONNECTED` ("card is not connected — plug it in and it comes back by itself"), 6 wait for `STOPPED_WORKING` ("card stopped working — plug it in again, or choose it again"), and 1 (`a_failed_switch_to_a_missing_card_watches_nothing`) waits for the rejection line carrying the new text. All 14 new tests are among the 24; none of the new "nothing comes back" tests passes yet because each first confirms the loss through the new message. The 10 existing failures (all constants users: `a_lost_card_can_be_chosen_again_when_it_is_back`, `a_lost_card_chosen_again_restarts_its_sound`, `a_lost_card_chosen_again_while_away_fails_and_later_works`, `a_lost_card_stops_the_cards_sound`, `a_lost_card_with_its_path_gone_says_it_is_not_connected`, `a_lost_card_with_its_path_there_says_it_stopped_working`, `a_card_missing_at_start_says_it_is_not_connected`, `a_card_whose_stream_ends_is_like_a_lost_card`, `another_source_can_be_chosen_while_the_card_is_lost`, `the_lost_message_survives_a_brief_rejection_line`) fail only because the constants now hold the frozen task-3 texts; they pass again once production sends them.
- Residual risks:
  - CI (`make ci-local`) is red until the task-3 production code lands; that is the committed intent, not unfinished work.
  - The tests assert the plan's numbers (three tries, the delay behaviour, the watch lifecycle). If task 3 implements different counts or a blocking delay, these tests fail and point at it — that is the audit working, but it means the return-behaviour assertions are unverified against real code until task 3 runs them green.
  - `moonlight_sys/` stays untracked and out of the commit, as instructed.