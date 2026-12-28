---
title: 'T6 task f: the Mac test run prints why a test failed; record deferred work'
type: chore
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '28cd597dfbc8730a92118d5cef658ead9c2272a1'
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
  - _bmad-output/plan-t6-tidy-repository.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** When a Mac test program fails, `scripts/run-tests-macos.sh` prints only the failing test's name; the panic message and the test's own output stay in the log on the build machine, so a red CI run gives no reason. Four more small findings also belong in the deferred-work ledger.

**Approach:** In `run_one`, when the test program exits non-zero, print the failed tests' failure text — the lines between each failed test's `test <name> ... ` line and its `FAILED` line — capped (last 60 lines per test, 300 per program), or the last 80 log lines when the program died with no such part (crash, abort, the 5 minute alarm). Keep every line printed today and the program's exit status; a passing program prints nothing new. Then append four verified entries to `_bmad-output/initiative-kvm-extension/deferred-work.md`.

</intent-contract>

## Implementation Notes

Oneshot, review none (both pinned by the T6 brief). Two independent pieces in one commit, as the brief asks: a shell-script change and a markdown append. The script runs on macOS bash 3.2 with BSD awk/sed/tail, so only POSIX options are used. The failure-text format was confirmed against real `rustc --test ... --test-threads=1 --nocapture` output: a failed test's panic and output sit between its `test <name> ... ` line and a standalone `FAILED` line; the `failures:` name list at the end is the reliable record of which tests failed (a test that prints the word "ok" can look like a silent pass). A program that aborts or is killed by the alarm leaves no `test result:` line, which is the signal to fall back to the log tail.

Files touched: `scripts/run-tests-macos.sh` (a `failure_report` function, called from `run_one` when the program exits non-zero, and `export -f` so the parallel `bash -c` workers see it) and `_bmad-output/initiative-kvm-extension/deferred-work.md` (four appended entries). The report is a two-pass awk over the program's own log: pass one collects the failed names from the trailing `failures:` list, pass two buffers each failed test's lines from its `test <name> ... ` line to the next standalone `FAILED` and prints the last 60 of them, capped at 300 per program; a log with no `test result:` line gets its last 80 lines instead. The whole report goes out in one `printf` so the three parallel programs do not interleave it. `run_one` still returns the program's exit code, so the script still fails when a test fails.

Surprises: a crashing program makes bash print its own "Aborted (core dumped)" job-control line to the terminal; that is pre-existing behaviour of the script and is not part of the report, which (the log tail) is still printed. And when a failed test's region is longer than 60 lines the `test <name>` start line is cut by the "last 60" window, but the trailing `thread '<name>' panicked` line still names the test.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**
- Fake test programs in a temp dir (one passing, one with a failing test, one that dies with no `FAILED` line), run through `scripts/run-tests-macos.sh` with a fake cargo log naming them and `POUNCELOT_DEV` set to the temp dir -- expected: the failing test's panic text is printed capped, the crashing program prints its last log lines, the passing program prints nothing new, and the script still exits non-zero.
- `bash -n scripts/run-tests-macos.sh` -- expected: no syntax error.
- `git grep` for the four deferred-work items (telemetry feature never enabled; `run_benchmark`/`report_stats` callerless; "13 crates" vs 14) -- expected: each claim confirmed before writing it.

**Results (all passed):**

- `bash -n scripts/run-tests-macos.sh`: no syntax error.
- Fake test programs run through the script itself (a fake cargo log naming them, `POUNCELOT_DEV` in a temp dir). Output, temp paths shown as `$dev`:

```
$ POUNCELOT_DEV="$dev" bash scripts/run-tests-macos.sh cargo.log
passing-test exit=0 test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
failing-test exit=101 test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
    fails_with_assert
test fails_with_assert ... 
thread 'fails_with_assert' (4242) panicked at tests/fail.rs:6:37:
assertion `left == right` failed: values differ
  left: 1
 right: 2
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
crashing-test exit=134 

running 1 test
test dies_midway ... about to do the dangerous thing
loading the widget, this can take a while
exit: 123
```

  The passing program prints only its exit line; the failing program prints the panic text; the crashing program prints its last log lines; the script exits 123 (non-zero) because a test failed.
- Caps: a fake program whose failing test prints 80 lines reports the last 60 (chatty lines 23-80 plus the panic and the reason); a program with five such failures is held to 300 lines total. A test that prints the word "ok" and then fails is still caught, because the `failures:` list, not the per-line status, decides which tests are reported.
- `git grep` confirmed each deferred-work claim before writing it: `telemetry` appears only as the two `Cargo.toml` feature lines and is enabled in no `default` and no build or CI file; `run_benchmark` and `report_stats` are defined in `core_pipeline/src/benchmark.rs` but uncalled (the only `core_pipeline::benchmark` caller is `run_real_benchmark`); "13 crates" is in `scripts/draw-diagrams.py:244` and `assets/diagram-crates.svg:2,13` while `crates/` holds 14.

## Auto Run Result

Status: built

Summary: the Mac test run now prints why a test failed, not just its name. `scripts/run-tests-macos.sh` gained a `failure_report` function that, for a test program exiting non-zero, prints the failed tests' panic/output from that program's own log (capped at the last 60 lines per test and 300 per program; the last 80 log lines when there is no `FAILED` marker), then the existing wgpu line and the exit code. `run_one` still returns the program's exit code, so the script still fails when a test fails; a passing program prints nothing new. Also appended four verified entries to the KVM extension deferred-work ledger.

Files changed:
- `scripts/run-tests-macos.sh` -- add `failure_report` (POSIX awk, bash 3.2 safe) and call it from `run_one` on a non-zero exit; `export -f` it for the parallel workers.
- `_bmad-output/initiative-kvm-extension/deferred-work.md` -- append four entries: the one-off VNC source-cross-talk test failure, the never-enabled `telemetry` feature, the callerless `run_benchmark`/`report_stats`, and the "13 crates" diagram vs 14 crates.
- `_bmad-output/plan-t6-task-f.md` -- this plan.

Review: none, no lenses launched (pinned by the T6 brief).

Verification performed: `bash -n` clean; fake passing/failing/crashing test programs run through the script itself (fake cargo log, `POUNCELOT_DEV` in a temp dir) show the passing program printing nothing new, the failing one its panic text, the crashing one its last log lines, and the script exiting non-zero; the 60/300-line caps and the `failures:`-list detection confirmed; `git grep` confirmed each deferred-work claim before writing it.

Residual risks: the real macOS run was not executed here (no Mac in this environment); the change is shell-only and exercised against libtest-shaped fake output on Linux. `failure_report` relies on the `test <name> ...`, standalone `FAILED`, and `failures:` markers that `--test-threads=1 --nocapture` produces, which the fake logs reproduce.
