---
title: 'T6b task W6: src/window folder for windowing'
type: refactor
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: 'b0aadde'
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

Task W6 of `_bmad-output/plan-t6b-source-folders.md` (read it; this file covers its task W6 only).

Move exactly these 13 files from `crates/windowing/src/` into a new folder `crates/windowing/src/window/` with `git mv`: window.rs, window_tests.rs, forward_flow.rs, clipboard_flow.rs, clipboard_flow_tests.rs, welcome_flow.rs, welcome_flow_tests.rs, welcome.rs, new_window.rs, window_surface.rs, clipboard.rs, state_saver.rs, telemetry.rs. Afterwards `src/` holds only lib.rs besides the folders.

In `crates/windowing/src/lib.rs`, add `#[path = "window/<file>.rs"]` above the 7 `mod` lines: window, clipboard, state_saver, window_surface, new_window, welcome, telemetry. The other 6 files have no line in lib.rs: `forward_flow`, `clipboard_flow`, `welcome_flow` are declared with `#[path]` inside `window.rs` (lines 5112-5119) and `window_tests`, `clipboard_flow_tests`, `welcome_flow_tests` inside `window_tests.rs` (lines 16-19); those `#[path]` lines stay unchanged because the files move together.

In `welcome.rs`, the `include_bytes!` at line 66 gets one more `../`: `"../../../assets/pouncelot-128.png"` becomes `"../../../../assets/pouncelot-128.png"` (the file sits one folder deeper after the move).

Nothing else in the Rust code changes: no `use` lines, no visibility, no formatting, no clean-ups, no `mod.rs`, no `cargo fmt`.

`scripts/check-source-kinds.sh` names none of the 13 files, and its git pathspecs (`crates/windowing/src/*.rs`) reach the folder because git pathspec `*` also matches `/`; confirm by grep, expect no change.

## Tasks & Acceptance

- [x] W6a: `git mv` the 13 files into `crates/windowing/src/window/`
- [x] W6b: `#[path = "window/<file>.rs"]` above the 7 `mod` lines in `crates/windowing/src/lib.rs` (lines stay where they are; visibility and attributes unchanged)
- [x] W6c: `welcome.rs` `include_bytes!` gains one more `../`; the `#[path]` lines inside `window.rs` and `window_tests.rs` stay unchanged
- [x] W6d: grep the 13 files for `#[path`, `include_str!`, `include_bytes!`, `CARGO_MANIFEST_DIR`, `file!()` and check each relative path; grep `scripts/check-source-kinds.sh` for the 13 names (expect none, no change)
- [x] W6e: verify in the build image, from the worktree root, output to log files: `cargo check --locked --all-targets --all-features`; `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p windowing -- --test-threads=1` (windowing totals 921 passed, 2 ignored); then `scripts/check-source-kinds.sh` -- all must pass before the commit; `make check`/`make test` are not used (old image)
- [x] W6f: one local commit, subject `refactor(windowing): move the window files into src/window`; never push

## Implementation Notes

Oneshot route: the invocation fully specifies the work (T6b plan task W6), so the plan records the invocation's boundaries and the investigation findings below.

Investigation before the move (all confirmed against HEAD `b0aadde`):

- `crates/windowing/src/lib.rs`: the 7 target `mod` lines are bare (`pub mod window;` at 7, `pub mod clipboard;` at 8, `pub mod state_saver;` at 23, `pub mod window_surface;` at 26, `pub mod new_window;` at 81, `pub mod welcome;` at 84, `pub mod telemetry;` at 87) -- no attributes, no `cfg`. W1-W5 added their `#[path]` lines directly above the unchanged `mod` lines; same style here.
- The `#[path]` declarations inside `window.rs` (forward_flow 5112, clipboard_flow 5115, welcome_flow 5118, window_tests 5122 under `#[cfg(test)]`) and `window_tests.rs` (clipboard_flow_tests 16, welcome_flow_tests 19) resolve relative to the declaring file, so they need no edit once the files move together.
- Path-style macros in the 13 files: only `welcome.rs:66` `include_bytes!("../../../assets/pouncelot-128.png")` -- gains one `../`. Grep found no other `#[path`, `include_str!`, `CARGO_MANIFEST_DIR` or `file!()` in any of the 13.
- `scripts/check-source-kinds.sh`: its `kinds` and `crates` patterns name only settings/input files, none of the 13; the git-grep pathspec `crates/windowing/src/*.rs` still reaches the folder (git pathspec `*` matches `/`, noted in the parent plan). No change expected.
- Pattern from W1-W5: one commit holding the task plan (status built, Auto Run Result), the parent plan tick, and the code.

Execution surprises: none. All 13 renames are pure (similarity 100%) except `welcome.rs` (99%, the one `include_bytes!` edit). The test log carries the usual `error: XDG_RUNTIME_DIR not set in the environment.` noise from the GPU/wayland layer under Xvfb, as in the W1-W5 logs; every test passed. `welcome.rs` has no trailing newline, unchanged from before the move.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**

- in-image `cargo check --locked --all-targets --all-features` (via the task scratchpad's `in-image.sh`, output to a log file; read only the result and errors) -- expected: exit 0, no errors
- in-image `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p windowing -- --test-threads=1` (output to a log file) -- expected: exit 0; windowing totals 921 passed, 2 ignored
- `scripts/check-source-kinds.sh` -- expected: exit 0

All three must pass before the commit.

## Auto Run Result

Status: built

Moved the 13 window files of `crates/windowing` into `crates/windowing/src/window/` with `git mv` (pure renames; only `welcome.rs` differs, by the one `include_bytes!` path edit gaining one `../`). Added `#[path = "window/<file>.rs"]` above each of the 7 unchanged `pub mod` lines in `crates/windowing/src/lib.rs`. The `#[path]` lines inside `window.rs` and `window_tests.rs` are unchanged (the files moved together). No other Rust code changes: no `use` lines, visibility, formatting or clean-ups; no `mod.rs`; no `cargo fmt`. `scripts/check-source-kinds.sh` needed no change (it names none of the 13 files). Verification: in-image `cargo check --locked --all-targets --all-features` exit 0; windowing tests 921 passed, 2 ignored, 0 failed; `scripts/check-source-kinds.sh` exit 0.