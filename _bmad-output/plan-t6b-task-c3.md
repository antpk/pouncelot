---
title: 'T6b task C3: src/startup folder for cli_interface'
type: refactor
ticket: ''
created: '2026-12-28'
status: in-progress
baseline_revision: 'aaac34d'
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

Task C3 of `_bmad-output/plan-t6b-source-folders.md` (read it; this file covers its task C3 only). The C1 and C2 commits are the pattern to copy.

Move exactly these 14 files from `crates/cli_interface/src/` into a new folder `crates/cli_interface/src/startup/` with `git mv`: appimage_env.rs, windows_start.rs, mac_start.rs, audio_start.rs, cli_commands.rs, config_start.rs, window_start.rs, monitor_start.rs, capture_start.rs, stdin_commands.rs, stop_signals.rs, telemetry_start.rs, log_setup.rs, shutdown.rs.

The module tree stays flat: every `mod` declaration stays where it is in `crates/cli_interface/src/main.rs` and gains a `#[path = "startup/<file>.rs"]` above it, keeping every `#[cfg(...)]` line. No `mod startup;` wrapper module, no `mod.rs`, no `use` lines, no visibility changes, no formatting, no `cargo fmt`.

Two declarations already carry a `#[path]`: `mod app_start;` for Windows (`#[path = "windows_start.rs"]`) and for macOS (`#[path = "mac_start.rs"]`); those two strings change to `startup/windows_start.rs` and `startup/mac_start.rs`. Those two files and other platform files are not compiled on Linux, so read them for relative paths and `mod x;` lines yourself.

Check all 14 files for `#[path`, `include_str!`, `include_bytes!`, `include!` and inner `mod x;`, and fix only what the move breaks. Nothing else in the Rust code changes.

`scripts/check-source-kinds.sh`: the `crates` pattern allows `cli_commands`, `log_setup` and `shutdown` in `crates/cli_interface/src/`; change it so they are allowed at `crates/cli_interface/src/startup/` and no other file becomes allowed. Then plant a line containing `rdp_client::x` in `startup/window_start.rs`, run the script, see it fail, and remove it (that diff must be empty apart from the rename).

## Tasks & Acceptance

- [x] C3a: `git mv` the 14 files into `crates/cli_interface/src/startup/`
- [x] C3b: `#[path = "startup/<file>.rs"]` above the 14 `mod` lines in `main.rs`, keeping every `#[cfg(...)]` line; the two existing `app_start` `#[path]` strings become `startup/windows_start.rs` and `startup/mac_start.rs`
- [x] C3c: check the 14 files for relative paths and inner `mod x;` declarations; fix only what the move breaks
- [x] C3d: `scripts/check-source-kinds.sh`: `cli_commands`, `log_setup`, `shutdown` allowed only at `crates/cli_interface/src/startup/`
- [x] C3e: plant a line containing `rdp_client::x` in `startup/window_start.rs`, run the script, see it fail, remove it (the file diff must be empty apart from the rename)
- [x] C3f: verify in the build image, from the worktree root, output to log files: `cargo check --locked --all-targets --all-features`; `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p cli_interface -- --test-threads=1`; `scripts/check-source-kinds.sh` -- all pass before the commit; the unit test program must show 146 passed, 12 ignored, plus 2 and 3 in the integration tests. `make check`/`make test` are not used (old image)
- [x] C3g: `make check-windows` and `make check-macos` pass
- [x] C3h: one local commit, subject `refactor(cli): move the start-up files into src/startup`; never push

## Implementation Notes

Oneshot route: the invocation fully specifies the work (T6b plan task C3), so the plan records the invocation's boundaries and the findings below.

Investigation before the move (all confirmed against HEAD `aaac34d`, the C2 commit):

- `crates/cli_interface/src/main.rs`: the 14 `mod` lines (lines 50-68) carry `#[cfg(...)]` lines that must be kept. Two declarations already had a `#[path]`: `mod app_start;` for Windows (`#[path = "windows_start.rs"]`) and for macOS (`#[path = "mac_start.rs"]`); those two strings change to `startup/windows_start.rs` and `startup/mac_start.rs`. The other 12 are bare and gain one `#[path = "startup/<file>.rs"]` each between the `cfg` line (if any) and the `mod` line, as C1 and C2 did for `tests/` and `feeds/`.
- The 14 files carry no `#[path`, `include_str!`, `include_bytes!`, `include!`, and no inner `mod x;` declarations: grep for those found only inline `mod tests { ... }` blocks (appimage_env, windows_start, cli_commands, config_start, log_setup), which are part of the file and move with it. Nothing the move broke; all 14 renames are 100% similarity.
- `scripts/check-source-kinds.sh`: the `crates` pattern split `cli_interface/src/(cli_commands|log_setup|shutdown)\.rs` into `cli_interface/src/startup/(cli_commands|log_setup|shutdown)\.rs`, so those three names now resolve only inside `startup/`. No other file became allowed. The git pathspec `crates/cli_interface/src/*.rs` still reaches the folder (git pathspec `*` matches `/`), confirmed by the planted-line run.
- `make check-windows` compiles `windows_start.rs` (the `mod app_start;` for Windows), so it is the proof for the Windows path. `make check-macos` compiles `cli_interface` on macOS, so it covers `mac_start.rs`.

Execution: the 14 renames are pure (similarity 100%); `main.rs` gained 14 `#[path]` lines (two changing existing strings, 12 new); the script's `crates` pattern changed as above. No other Rust code changed: no `use` lines, no visibility, no formatting, no `cargo fmt`, no `mod.rs`, no wrapper `mod startup;`.

Verification:

- `cargo check --locked --all-targets --all-features` (in-image) -- exit 0, no errors
- `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p cli_interface -- --test-threads=1` (in-image) -- exit 0; unit test program 146 passed, 0 failed, 12 ignored; `benchmark_start` 2 passed; `carry_over` 3 passed
- `make check-windows` -- exit 0
- `make check-macos` -- exit 0
- `scripts/check-source-kinds.sh` -- exit 0; with `rdp_client::x` planted in `startup/window_start.rs` it reported the line and exited 1; after removal the file is byte-exact again (git diff empty apart from the rename)

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**

- in-image `cargo check --locked --all-targets --all-features` (output to a log file; read only the result and errors) -- expected: exit 0, no errors
- in-image `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p cli_interface -- --test-threads=1` (output to a log file) -- expected: exit 0, 146 passed + 12 ignored in the unit test program, plus 2 and 3 in the integration tests
- `make check-windows` -- expected: exit 0
- `make check-macos` -- expected: exit 0
- `scripts/check-source-kinds.sh` -- expected: exit 0

All five must pass before the commit.

## Auto Run Result

Status: built

Moved the 14 start-up files of `crates/cli_interface` into `crates/cli_interface/src/startup/` with `git mv` (all 14 pure renames; none of the files carried a relative `#[path]`, include macro or inner `mod x;`, so nothing else changed). Added `#[path = "startup/<file>.rs"]` above each of the 14 unchanged `mod` lines in `crates/cli_interface/src/main.rs`, keeping every `#[cfg(...)]` line; the two existing `app_start` `#[path]` strings (`windows_start.rs` and `mac_start.rs`) changed to `startup/windows_start.rs` and `startup/mac_start.rs`. The module tree stays flat: no wrapper module, no `mod.rs`, no `use` or visibility changes, no formatting. `scripts/check-source-kinds.sh` now allows `cli_commands`, `log_setup` and `shutdown` only at `crates/cli_interface/src/startup/`, and no other file became allowed.

Files changed:

- `crates/cli_interface/src/startup/*.rs` (14 files) -- renames from `crates/cli_interface/src/`, content unchanged
- `crates/cli_interface/src/main.rs` -- 14 `#[path = "startup/<file>.rs"]` lines added above the unchanged `mod` lines (two changing existing strings, 12 new)
- `scripts/check-source-kinds.sh` -- `cli_commands`, `log_setup`, `shutdown` allowed only at `crates/cli_interface/src/startup/`; no other file became allowed
- `_bmad-output/plan-t6b-task-c3.md` -- this plan
- `_bmad-output/plan-t6b-source-folders.md` -- C3 ticked

Review: none, no lenses launched (route oneshot, review pinned to none).

Verification performed:

- in-image `cargo check --locked --all-targets --all-features` -- exit 0
- in-image `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p cli_interface -- --test-threads=1` -- exit 0; unit test program 146 passed, 0 failed, 12 ignored; `benchmark_start` 2 passed; `carry_over` 3 passed
- `make check-windows` -- exit 0 (compiles `windows_start.rs` via `mod app_start;` for Windows)
- `make check-macos` -- exit 0 (compiles `cli_interface` on macOS, covering `mac_start.rs`)
- `scripts/check-source-kinds.sh` -- exit 0; with `rdp_client::x` planted in `startup/window_start.rs` it reported the line and exited 1; after removal the file is byte-exact again

Residual risks: none known; the change is renames plus `#[path]` lines, and the test names and totals are unchanged.