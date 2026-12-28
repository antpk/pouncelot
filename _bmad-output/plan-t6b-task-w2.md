---
title: 'T6b task W2: src/render folder for windowing'
type: refactor
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '672af78ed3e7bbc8a1519a1dd99d1904aa8b99a2'
route: oneshot
route_source: invocation
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: ['AGENTS.md', '_bmad-output/plan-t6b-source-folders.md']
---

## Intent

Task W2 of `_bmad-output/plan-t6b-source-folders.md` (read it; this file covers its task W2 only).

Move exactly these 6 files from `crates/windowing/src/` into a new folder `crates/windowing/src/render/` with `git mv`: renderer.rs, cursor_dot.rs, frame_rate.rs, frame_rate_tests.rs, video_rect.rs, trigger_latency.rs.

In `crates/windowing/src/lib.rs`, add `#[path = "render/<file>.rs"]` above the `mod` lines of renderer, cursor_dot, frame_rate, video_rect and trigger_latency. The lines stay where they are; keep visibility and attributes. `frame_rate_tests.rs` has no line in `lib.rs`: `frame_rate.rs` declares it with its own `#[path = "frame_rate_tests.rs"]`, which stays unchanged (`#[path]` resolves from the declaring file's folder, so it keeps working when both files move together).

Nothing else in the Rust code changes: no `use` lines, no visibility, no formatting, no clean-ups, no `mod.rs`, no `cargo fmt`. `scripts/check-source-kinds.sh` needs no change (none of the 6 files appear in it).

## Tasks & Acceptance

- [x] W2a: `git mv` the 6 files into `crates/windowing/src/render/`
- [x] W2b: `#[path = "render/<file>.rs"]` above the 5 `mod` lines in `crates/windowing/src/lib.rs`
- [x] Verify: `cargo check --locked --all-targets --all-features` (in image), windowing tests (in image, Xvfb, single-threaded; totals 921 passed, 2 ignored), `scripts/check-source-kinds.sh` — all pass
- [x] One local commit, subject `refactor(windowing): move the render files into src/render`; never push

## Implementation Notes

- The 5 `mod` lines in `lib.rs` carry no attributes (`pub mod trigger_latency`, `pub mod renderer`, `pub mod cursor_dot`, private `mod frame_rate`, `mod video_rect`); only the `#[path]` lines were added above them.
- `frame_rate.rs` declares its tests with `#[path = "frame_rate_tests.rs"]` (line 41 of the moved file); `#[path]` resolves from the declaring file's folder, so it needed no edit when both files moved together.
- `scripts/check-source-kinds.sh` needed no change: none of the 6 files appear in its patterns (confirmed by grep before the move).
- Verification runs in the project image via a helper script in the task scratchpad (per the invocation); `make check`/`make test` are not used because they use an old image.
- The incremental `cargo check` re-checked only `windowing` and its dependent `cli_interface` (the worktree carries a warm `target/`); the rest came from cache. Exit 0, no errors, only the known warning backlog.
- The test log contains repeated `error: XDG_RUNTIME_DIR not set in the environment.` lines from pipewire probing; they are noise, every test passed.

## Verification

- `scripts/in-image.sh 'cargo check --locked --all-targets --all-features'` — expected: pass
- `scripts/in-image.sh 'xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p windowing -- --test-threads=1'` — expected: pass, 921 passed, 2 ignored
- `scripts/check-source-kinds.sh` — expected: pass

## Plan Change Log

## Review Triage Log

## Auto Run Result

Status: built

Moved the 6 render files of `crates/windowing` into `crates/windowing/src/render/` with `git mv` (pure renames, similarity 100%), added `#[path = "render/<file>.rs"]` above the 5 unchanged `mod` lines in `crates/windowing/src/lib.rs`. `frame_rate_tests.rs` moved with `frame_rate.rs`; its `#[path]` declaration inside `frame_rate.rs` stayed unchanged. No other code changes: no `use` lines, visibility, formatting or clean-ups; no `mod.rs`; no `cargo fmt`. `scripts/check-source-kinds.sh` needed no change.

Files changed:
- `crates/windowing/src/render/` (6 files): renderer.rs, cursor_dot.rs, frame_rate.rs, frame_rate_tests.rs, video_rect.rs, trigger_latency.rs — moved, contents unchanged
- `crates/windowing/src/lib.rs`: 5 `#[path]` lines added above the existing `mod` lines
- `_bmad-output/plan-t6b-source-folders.md`: W2 ticked

Review: none, no lenses launched.

Verification performed (all in the project image, from the worktree root):
- `cargo check --locked --all-targets --all-features` — exit 0 (only the known warning backlog)
- `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p windowing -- --test-threads=1` — exit 0; 923 tests: 921 passed, 0 failed, 2 ignored
- `scripts/check-source-kinds.sh` — exit 0

Residual risks: none known. The moves are pure renames and the module paths are unchanged, so no other crate is affected.
