---
title: 'T6b task C1: src/tests folder for cli_interface'
type: refactor
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '8ef6f62'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: ['AGENTS.md', '_bmad-output/plan-t6b-source-folders.md']
warnings: []
deferred: []
---

## Intent

Task C1 of `_bmad-output/plan-t6b-source-folders.md` (read it; this file covers its task C1 only).

Move exactly these 8 files from `crates/cli_interface/src/` into a new folder
`crates/cli_interface/src/tests/` with `git mv`: test_support.rs, loop_tests.rs,
vnc_e2e_tests.rs, rdp_e2e_tests.rs, spice_start_tests.rs, spice_e2e_tests.rs,
incus_start_tests.rs, incus_e2e_tests.rs.

The module tree stays flat: every `mod` declaration stays where it is in
`crates/cli_interface/src/main.rs` and gains a `#[path = "tests/<file>.rs"]`
above it, keeping each `#[cfg(...)]` line. No `mod tests;` wrapper module, no
`mod.rs`, no `use` lines, no visibility changes, no formatting, no `cargo fmt`.

Two moved files pull a file from another crate in with a relative `#[path]` that
needs one more `../`: `incus_start_tests.rs` line 5
(`../../incus_client/tests/fake_incus/mod.rs`) and `spice_e2e_tests.rs` line 18
(`../../spice_client/tests/support/server.rs`).

`scripts/check-source-kinds.sh`: the `crates` pattern allows `incus_start_tests`
and `[a-z]+_e2e_tests` under `crates/cli_interface/src/`; change it so both are
allowed at `crates/cli_interface/src/tests/` and no other file becomes allowed.

## Tasks & Acceptance

- [x] C1a: `git mv` the 8 files into `crates/cli_interface/src/tests/`
- [x] C1b: `#[path = "tests/<file>.rs"]` above the 8 `mod` lines in `main.rs` (lines 83-97), every `#[cfg(...)]` line kept
- [x] C1c: one more `../` in the `#[path]` of `incus_start_tests.rs:5` and `spice_e2e_tests.rs:18`
- [x] C1d: check the 8 files for other relative paths (`#[path`, `include_str!`, `include_bytes!`, `CARGO_MANIFEST_DIR`) and for comments that name such a path
- [x] C1e: `scripts/check-source-kinds.sh`: `incus_start_tests` and `[a-z]+_e2e_tests` allowed only at `crates/cli_interface/src/tests/`
- [x] C1f: plant a line containing `rdp_client::x` in `crates/cli_interface/src/tests/loop_tests.rs`, run the script, see it fail, remove the line (the file's diff must stay empty apart from the rename)
- [x] C1g: verify in the build image, from the worktree root, output to log files: `cargo check --locked --all-targets --all-features`; `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p cli_interface -- --test-threads=1`; `scripts/check-source-kinds.sh` -- all pass before the commit; cli_interface totals must equal the crate's totals before the move. `make check`/`make test` are not used (old image)
- [x] C1h: one local commit, subject `refactor(cli): move the test files into src/tests`; never push

## Implementation Notes

Oneshot route: the invocation fully specifies the work (T6b plan task C1), so the plan records the invocation's boundaries and the findings below.

Investigation before the move (all confirmed against HEAD `8ef6f62`):

- `crates/cli_interface/src/main.rs`: the 8 `mod` lines are all under a `#[cfg(test)]` or `#[cfg(all(test, unix))]` line (lines 83-97), each bare. Each gained one `#[path = "tests/<file>.rs"]` between the `cfg` line and the `mod` line, as W1-W6 did for `windowing`.
- Cross-crate `#[path]` pulls: `tests/incus_start_tests.rs:5` (`incus_client/tests/fake_incus/mod.rs`) and `tests/spice_e2e_tests.rs:18` (`spice_client/tests/support/server.rs`) each gained one `../`. Nothing else in the 8 files carries a path-style macro: grep for `#[path`, `include_str!`, `include_bytes!`, `CARGO_MANIFEST_DIR` and `file!()` found only `tests/incus_e2e_tests.rs:49`, which uses `env!("CARGO_MANIFEST_DIR")` (absolute at compile time, unaffected by the file's folder).
- Comments naming a path: the doc comments in the 8 files name paths of other crates' test files (`crates/vnc_client/tests/fake_server.rs`, `crates/spice_client/tests/login.rs`, `support/server.rs`) and other modules by name (`spice_start_tests`, `vnc_e2e_tests`); none of them is a path relative to the file's own folder, so none needed an edit.
- `scripts/check-source-kinds.sh`: the `crates` pattern split into `cli_interface/src/(...)` for the top level and a new `cli_interface/src/tests/(incus_start_tests|[a-z]+_e2e_tests)\.rs`, so the two allowed test names now resolve only inside `tests/`. The `kinds` pattern names none of the 8. The git pathspec `crates/cli_interface/src/*.rs` still reaches the folder (git pathspec `*` matches `/`, noted in the parent plan), confirmed by the planted-line run below.

Execution: the 8 renames are pure (similarity 100%) except `incus_start_tests.rs` (98%) and `spice_e2e_tests.rs` (99%), the two `../` edits. `loop_tests.rs` was restored byte-exactly after the planted line (the diff shows it as a 100% rename). No other Rust code changed: no `use` lines, no visibility, no formatting, no `cargo fmt`, no `mod.rs`, no wrapper `mod tests;`.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**

- in-image `cargo check --locked --all-targets --all-features` (output to a log file; read only the result and errors) -- expected: exit 0, no errors
- in-image `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p cli_interface -- --test-threads=1` (output to a log file) -- expected: exit 0, cli_interface totals equal to before the move
- `scripts/check-source-kinds.sh` -- expected: exit 0

All three must pass before the commit.

Results (this run): `cargo check` exit 0 (the one `cli_interface` warning is the pre-existing `unused_mut` in `rdp_feed.rs:228`); `cargo test -p cli_interface` exit 0 with 146 passed + 12 ignored + 0 failed in the unit test program (158, the same as before), plus 2 and 3 passing in the `benchmark_start` and `carry_over` integration tests; `cargo test -p cli_interface -- --list` gives the same 158 unit test names as the baseline list. `scripts/check-source-kinds.sh` exit 0, and it exits 1 on the planted `rdp_client::x` line in `tests/loop_tests.rs`, which was removed again byte-exactly.

## Auto Run Result

Status: built

Moved the 8 test files of `crates/cli_interface` into `crates/cli_interface/src/tests/` with `git mv` (six pure renames; `incus_start_tests.rs` and `spice_e2e_tests.rs` differ by the one `../` each in their cross-crate `#[path]`). Added `#[path = "tests/<file>.rs"]` above each of the 8 unchanged `mod` lines in `crates/cli_interface/src/main.rs`, keeping every `#[cfg(...)]` line. The module tree stays flat: no wrapper module, no `mod.rs`, no `use` or visibility changes, no formatting. `scripts/check-source-kinds.sh` now allows `incus_start_tests` and `[a-z]+_e2e_tests` only at `crates/cli_interface/src/tests/`, and no other file became allowed. Verification: in-image `cargo check --locked --all-targets --all-features` exit 0; cli_interface tests 146 passed, 0 failed, 12 ignored (158, as before), and the `--list` unit test names are unchanged; `scripts/check-source-kinds.sh` exit 0 and still fails on a planted `rdp_client::x` line.
