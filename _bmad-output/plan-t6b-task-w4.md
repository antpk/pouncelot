---
title: 'T6b task W4: src/platform folder for windowing'
type: refactor
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: 'f8109ec0ce93baa54e7d4420e532805134b5ed59'
route: oneshot
route_source: invocation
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

Task W4 of `_bmad-output/plan-t6b-source-folders.md` (read it; this file covers its task W4 only).

Move exactly these 3 files from `crates/windowing/src/` into a new folder `crates/windowing/src/platform/` with `git mv`: mac_gl.rs, mac_quit.rs, shortcut_inhibit.rs.

In `crates/windowing/src/lib.rs`, add `#[path = "platform/<file>.rs"]` above each of the 3 `mod` lines. The lines stay where they are; keep visibility and the `#[cfg(target_os = "macos")]` attributes on `mac_gl` and `mac_quit`.

Nothing else in the Rust code changes: no `use` lines, no visibility, no formatting, no clean-ups, no `mod.rs`, no `cargo fmt`. `scripts/check-source-kinds.sh` needs no change (none of the 3 files appear in it).

mac_gl.rs and mac_quit.rs are macOS-only (`#[cfg(target_os = "macos")]`), so `cargo check` on Linux does not see them; verify paths by eye and run `make check-macos`.

## Tasks & Acceptance

- [x] W4a: `git mv` the 3 files into `crates/windowing/src/platform/`
- [x] W4b: `#[path = "platform/<file>.rs"]` above the 3 `mod` lines in `crates/windowing/src/lib.rs` (keeping `#[cfg(target_os = "macos")]` on mac_gl and mac_quit)
- [x] Verify: `cargo check --locked --all-targets --all-features` (in image), windowing tests (in image, Xvfb, single-threaded; totals 921 passed, 2 ignored), `scripts/check-source-kinds.sh` — all pass
- [x] `make check-macos` — passes or note what it covered
- [x] One local commit, subject `refactor(windowing): move the platform files into src/platform`; never push

## Implementation Notes

Investigation before the move (all confirmed against HEAD `f8109ec`):

- The 3 `mod` lines in `crates/windowing/src/lib.rs`:
  - Line 27: `#[cfg(target_os = "macos")]` + `mod mac_gl;`
  - Line 29: `#[cfg(target_os = "macos")]` + `mod mac_quit;`
  - Line 36: `mod shortcut_inhibit;` (no `cfg` attribute)
- None of the 3 files declare a submodule with `#[path]` or include a file by relative path (`include_bytes!`/`include_str!`): grep exit 1 for all three.
- `scripts/check-source-kinds.sh` does not mention any of the 3 (grep exit 1): no script change.
- `shortcut_inhibit.rs` has inline `mod wayland` (line 135) and `pub(crate) mod tests` (line 307) blocks — no `#[path]`, no file includes.
- Verification runs in the project image via a helper script in the task scratchpad (per the invocation); `make check`/`make test` are not used because they use an old image.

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

Moved the 3 platform files of `crates/windowing` into `crates/windowing/src/platform/` with `git mv` (pure renames, similarity 100%), added `#[path = "platform/<file>.rs"]` above the 3 unchanged `mod` lines in `crates/windowing/src/lib.rs`, keeping the `#[cfg(target_os = "macos")]` attributes on `mac_gl` and `mac_quit`. No other code changes: no `use` lines, visibility, formatting or clean-ups; no `mod.rs`; no `cargo fmt`. `scripts/check-source-kinds.sh` needed no change: none of the 3 files appear in it.

Files changed:
- `crates/windowing/src/platform/` (3 files): mac_gl.rs, mac_quit.rs, shortcut_inhibit.rs — moved, contents unchanged
- `crates/windowing/src/lib.rs`: 3 `#[path]` lines added above the existing `mod` lines
- `_bmad-output/plan-t6b-task-w4.md`: this plan
- `_bmad-output/plan-t6b-source-folders.md`: W4 ticked

Review: none, no lenses launched.

Verification performed (all in the project image, from the worktree root):
- `cargo check --locked --all-targets --all-features` — exit 0 (only the known warning backlog)
- `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p windowing -- --test-threads=1` — exit 0; 923 tests: 921 passed, 0 failed, 2 ignored
- `scripts/check-source-kinds.sh` — exit 0
- `make check-macos` — exit 0; does not compile `windowing` (only checks `pouncelot-config`, `remote_input`, `input_forwarder`, `device_manager`). The macOS-only files are verified by eye: `#[path]` lines spell the folder correctly and the files exist at `crates/windowing/src/platform/`.

Residual risks: none known. The moves are pure renames and the module paths are unchanged, so no other crate is affected.