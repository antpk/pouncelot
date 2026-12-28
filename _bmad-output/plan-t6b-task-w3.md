---
title: 'T6b task W3: src/menus folder for windowing'
type: refactor
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: 'a23c184e0e115e8a8748c373765959147f797e49'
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

Task W3 of `_bmad-output/plan-t6b-source-folders.md` (read it; this file covers its task W3 only).

Move exactly these 4 files from `crates/windowing/src/` into a new folder `crates/windowing/src/menus/` with `git mv`: overlay.rs, app_menu.rs, feed_menu.rs, network_status.rs.

In `crates/windowing/src/lib.rs`, add `#[path = "menus/<file>.rs"]` above each of the 4 `mod` lines (`pub mod overlay`, `pub mod network_status`, `pub mod app_menu`, `pub mod feed_menu`). The lines stay where they are; keep visibility and attributes.

Nothing else in the Rust code changes: no `use` lines, no visibility, no formatting, no clean-ups, no `mod.rs`, no `cargo fmt`. `scripts/check-source-kinds.sh` needs no change (none of the 4 files appear in it).

## Tasks & Acceptance

- [x] W3a: `git mv` the 4 files into `crates/windowing/src/menus/`
- [x] W3b: `#[path = "menus/<file>.rs"]` above the 4 `mod` lines in `crates/windowing/src/lib.rs`
- [x] Verify: `cargo check --locked --all-targets --all-features` (in image), windowing tests (in image, Xvfb, single-threaded; totals 921 passed, 2 ignored), `scripts/check-source-kinds.sh` — all pass
- [x] One local commit, subject `refactor(windowing): move the menus files into src/menus`; never push

## Implementation Notes

Oneshot route: the invocation fully pins the change (exact files, exact edit, exact verification, exact commit subject), so the plan only records what investigation confirmed and what must not change.

Investigation before the move (all confirmed against HEAD `a23c184`):

- The 4 `mod` lines in `crates/windowing/src/lib.rs` carry no attributes: `pub mod overlay;`, `pub mod network_status;`, `pub mod app_menu;`, `pub mod feed_menu;` — only the `#[path]` lines get added above them.
- Each of the 4 files declares only an inline `mod tests { ... }` block (overlay.rs:2134, app_menu.rs:73, feed_menu.rs:1050, network_status.rs:160): no submodule `#[path]` declarations and no `include_bytes!`/`include_str!`, so nothing inside the moved files needs editing.
- No `#[path]` line anywhere in the repository points at these 4 files (grep exit 1).
- `scripts/check-source-kinds.sh` does not mention any of the 4 (grep exit 1): no script change, consistent with the parent plan's task table.
- The only other mentions are comment-only and stay untouched per the brief: `crates/vnc_client/src/driver.rs:903` ("Precedent: overlay.rs.") and `crates/windowing/src/window.rs:2833` ("(overlay.rs)").
- Verification runs in the project image via a helper script in the task scratchpad (per the invocation); `make check`/`make test` are not used because they use an old image.
- The 4 moves are pure renames (similarity 100%); the only code edit is the 4 `#[path]` lines in `crates/windowing/src/lib.rs`. No `use` lines, visibility, formatting or clean-ups; no `mod.rs`; no `cargo fmt`.
- The incremental `cargo check` re-checked only `windowing` and its dependent `cli_interface` (the worktree carries a warm `target/`); the rest came from cache. Exit 0, no errors, only the known warning backlog.
- The test log contains repeated `error: XDG_RUNTIME_DIR not set in the environment.` lines from pipewire probing; they are noise, every test passed. Six test programs ran: lib unittests (880), integration_input (7), integration_state (4), integration_window (7), overlay_gpu_render (22), doc-tests (1 passed, 2 ignored).

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**

- in-image `cargo check --locked --all-targets --all-features` (via the task scratchpad's `in-image.sh`, output to a log file) -- expected: exit 0, no errors
- in-image `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p windowing -- --test-threads=1` -- expected: exit 0; 921 passed, 0 failed, 2 ignored
- `scripts/check-source-kinds.sh` -- expected: exit 0

All three must pass before the commit.

## Auto Run Result

Status: built

Moved the 4 menu files of `crates/windowing` into `crates/windowing/src/menus/` with `git mv` (pure renames, similarity 100%), added `#[path = "menus/<file>.rs"]` above the 4 unchanged `mod` lines in `crates/windowing/src/lib.rs`. No other code changes: no `use` lines, visibility, formatting or clean-ups; no `mod.rs`; no `cargo fmt`. `scripts/check-source-kinds.sh` needed no change: none of the 4 files appear in it.

Files changed:
- `crates/windowing/src/menus/` (4 files): overlay.rs, app_menu.rs, feed_menu.rs, network_status.rs — moved, contents unchanged
- `crates/windowing/src/lib.rs`: 4 `#[path]` lines added above the existing `mod` lines
- `_bmad-output/plan-t6b-source-folders.md`: W3 ticked

Review: none, no lenses launched.

Verification performed (all in the project image, from the worktree root):
- `cargo check --locked --all-targets --all-features` — exit 0 (only the known warning backlog)
- `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p windowing -- --test-threads=1` — exit 0; 923 tests: 921 passed, 0 failed, 2 ignored
- `scripts/check-source-kinds.sh` — exit 0

Residual risks: none known. The moves are pure renames and the module paths are unchanged, so no other crate is affected.
