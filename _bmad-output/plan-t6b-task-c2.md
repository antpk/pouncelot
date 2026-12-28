---
title: 'T6b task C2: src/feeds folder for cli_interface'
type: refactor
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '2efbc30'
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

Task C2 of `_bmad-output/plan-t6b-source-folders.md` (read it; this file covers its task C2 only). The C1 commit is the pattern to copy.

Move exactly these 12 files from `crates/cli_interface/src/` into a new folder
`crates/cli_interface/src/feeds/` with `git mv`: capture_loop.rs, source_driver.rs,
drivers.rs, driver_feed.rs, network_feed.rs, gamestream_feed.rs, vnc_feed.rs,
spice_feed.rs, rdp_feed.rs, incus_feed.rs, incus_wait.rs, spice_session.rs.

The module tree stays flat: every `mod` declaration stays where it is in
`crates/cli_interface/src/main.rs` and gains a `#[path = "feeds/<file>.rs"]`
above it, keeping any attribute lines. No `mod feeds;` wrapper module, no
`mod.rs`, no `use` lines, no visibility changes, no formatting, no `cargo fmt`.

Check the 12 files for relative paths (`#[path`, `include_str!`, `include_bytes!`,
`include!`) and for `mod x;` declarations inside them, and fix only what the move
breaks.

`scripts/check-source-kinds.sh`: the `kinds` pattern allows `drivers` and
`[a-z]+_feed` at `crates/cli_interface/src/`; the `crates` pattern allows
`[a-z]+_feed` and `incus_wait` there. Change both so those are allowed at
`crates/cli_interface/src/feeds/` and no other file becomes allowed. Note that
`drivers.rs` is only in `kinds`.

## Tasks & Acceptance

- [x] C2a: `git mv` the 12 files into `crates/cli_interface/src/feeds/`
- [x] C2b: `#[path = "feeds/<file>.rs"]` above the 12 `mod` lines in `main.rs`, keeping any attribute lines
- [x] C2c: check the 12 files for relative paths and inner `mod x;` declarations; fix only what the move breaks
- [x] C2d: `scripts/check-source-kinds.sh`: `drivers`, `[a-z]+_feed`, `incus_wait` allowed only at `crates/cli_interface/src/feeds/`
- [x] C2e: plant a line containing `SourceKind::X` in `feeds/capture_loop.rs` and one containing `rdp_client::x` in `feeds/drivers.rs`, run the script, see it report both and fail, remove them (those two diffs must be empty apart from the rename)
- [x] C2f: verify in the build image, from the worktree root, output to log files: `cargo check --locked --all-targets --all-features`; `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p cli_interface -- --test-threads=1`; `scripts/check-source-kinds.sh` -- all pass before the commit; the unit test program must show 146 passed, 12 ignored, plus 2 and 3 in the integration tests. `make check`/`make test` are not used (old image)
- [x] C2g: one local commit, subject `refactor(cli): move the feed files into src/feeds`; never push

## Implementation Notes

Oneshot route: the invocation fully specifies the work (T6b plan task C2), so the plan records the invocation's boundaries and the findings below.

Investigation before the move (all confirmed against HEAD `2efbc30`, the C1 commit):

- `crates/cli_interface/src/main.rs`: the 12 `mod` lines (lines 63, 71-81) are all bare -- none carries a `#[cfg(...)]` or other attribute line -- so each gained one `#[path = "feeds/<file>.rs"]` directly above it, as C1 did for `tests/`.
- The 12 files carry no `#[path`, `include_str!`, `include_bytes!` or `include!`, and no inner `mod x;` declarations: grep for those found only inline `mod tests { ... }` blocks (capture_loop, driver_feed, network_feed, gamestream_feed, spice_feed, rdp_feed, incus_feed, incus_wait, spice_session), which are part of the file and move with it. Nothing the move broke; no file content changed (all 12 renames are 100% similarity).
- `scripts/check-source-kinds.sh`: in `kinds`, `cli_interface/src/(drivers|[a-z]+_feed)\.rs` became `cli_interface/src/feeds/(drivers|[a-z]+_feed)\.rs`; in `crates`, `[a-z]+_feed|incus_wait` moved out of `cli_interface/src/(...)` into a new `cli_interface/src/feeds/([a-z]+_feed|incus_wait)\.rs`, leaving `cli_commands|log_setup|shutdown` at the top level. No other file became allowed. The git pathspec `crates/cli_interface/src/*.rs` still reaches the folder (git pathspec `*` matches `/`), confirmed by the planted-line run.

Execution: 12 pure renames (similarity 100%); `main.rs` gained 12 `#[path]` lines; the script's two patterns changed as above. No other Rust code changed: no `use` lines, no visibility, no formatting, no `cargo fmt`, no `mod.rs`, no wrapper `mod feeds;`.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**

- in-image `cargo check --locked --all-targets --all-features` (output to a log file; read only the result and errors) -- expected: exit 0, no errors
- in-image `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p cli_interface -- --test-threads=1` (output to a log file) -- expected: exit 0, 146 passed + 12 ignored in the unit test program, plus 2 and 3 in the integration tests
- `scripts/check-source-kinds.sh` -- expected: exit 0

All three must pass before the commit.

Results (this run): `cargo check --locked --all-targets --all-features` exit 0 (the one `cli_interface` warning is the pre-existing `unused_mut`); `cargo test -p cli_interface -- --test-threads=1` exit 0 with 146 passed, 0 failed, 12 ignored in the unit test program, plus 2 passed in `benchmark_start` and 3 passed in `carry_over`. `scripts/check-source-kinds.sh` exit 0; with a `SourceKind::X` line planted in `feeds/capture_loop.rs` and an `rdp_client::x` line planted in `feeds/drivers.rs` it reported both and exited 1, and after removing them the two files are byte-exact renames again.

## Auto Run Result

Status: built

Moved the 12 feed files of `crates/cli_interface` into `crates/cli_interface/src/feeds/` with `git mv` (all 12 pure renames; none of the files carried a relative `#[path]`, include macro or inner `mod x;`, so nothing else changed). Added `#[path = "feeds/<file>.rs"]` above each of the 12 unchanged `mod` lines in `crates/cli_interface/src/main.rs`. The module tree stays flat: no wrapper module, no `mod.rs`, no `use` or visibility changes, no formatting.

Files changed:

- `crates/cli_interface/src/feeds/*.rs` (12 files) -- renames from `crates/cli_interface/src/`, content unchanged
- `crates/cli_interface/src/main.rs` -- 12 `#[path = "feeds/<file>.rs"]` lines added above the unchanged `mod` lines
- `scripts/check-source-kinds.sh` -- `drivers`, `[a-z]+_feed`, `incus_wait` allowed only at `crates/cli_interface/src/feeds/`; no other file became allowed
- `_bmad-output/plan-t6b-task-c2.md` -- this plan
- `_bmad-output/plan-t6b-source-folders.md` -- C2 ticked

Review: none, no lenses launched (route oneshot, review pinned to none).

Verification performed:

- in-image `cargo check --locked --all-targets --all-features` -- exit 0 (the one `cli_interface` warning is the pre-existing `unused_mut`)
- in-image `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p cli_interface -- --test-threads=1` -- exit 0; unit test program 146 passed, 0 failed, 12 ignored; `benchmark_start` 2 passed; `carry_over` 3 passed
- `scripts/check-source-kinds.sh` -- exit 0; with `SourceKind::X` planted in `feeds/capture_loop.rs` and `rdp_client::x` planted in `feeds/drivers.rs` it reported both and exited 1; after removal both files are byte-exact renames again

Residual risks: none known; the change is renames plus `#[path]` lines, and the test names and totals are unchanged.
