---
title: 'T6b task W1: src/input folder for windowing'
type: refactor
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '4572b4e22e2793ed22603bb6f3de477d47bde175'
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

Task W1 of `_bmad-output/plan-t6b-source-folders.md` (read it; this file covers its task W1 only).

Move exactly these 8 files from `crates/windowing/src/` into a new folder `crates/windowing/src/input/` with `git mv`: input.rs, input_sink.rs, gamestream_sink.rs, remote_sink.rs, kvm_gesture.rs, kvm_manager.rs, pc_scancode.rs, vnc_keysym.rs.

In `crates/windowing/src/lib.rs`, add `#[path = "input/<file>.rs"]` above each of those 8 `mod` lines. The lines stay where they are; keep their visibility and any attributes. Nothing else in the Rust code changes: no `use` lines, no visibility changes, no formatting, no clean-ups, no `mod.rs`, no `cargo fmt`.

In `scripts/check-source-kinds.sh`, change the path patterns so that `gamestream_sink.rs` and `vnc_keysym.rs` are allowed at `crates/windowing/src/input/`. Change only those names; the other names in the same pattern stay where they are.

## Tasks & Acceptance

- [x] W1a: `git mv` the 8 files into `crates/windowing/src/input/`
- [x] W1b: `#[path = "input/<file>.rs"]` above the 8 `mod` lines in `crates/windowing/src/lib.rs`
- [x] W1c: `scripts/check-source-kinds.sh` allows `gamestream_sink.rs` and `vnc_keysym.rs` at `crates/windowing/src/input/`
- [x] Verify: `cargo check --locked --all-targets --all-features` (in image), windowing tests (in image, Xvfb, single-threaded), `scripts/check-source-kinds.sh` — all pass
- [x] One local commit, subject `refactor(windowing): move the input files into src/input`; never push

## Implementation Notes

- The 8 `mod` lines in `lib.rs` carry no attributes (plain `pub mod`), lines 8-13 and 42-43.
- The `git grep` pathspecs in the script (`crates/windowing/src/*.rs`) still reach the new folder because a git pathspec `*` also matches `/` (noted in the parent plan).
- Verification runs in the project image via a helper script in the task scratchpad (per the invocation); `make check`/`make test` are not used because they use an old image.
- The `--list` comparison against the baseline test list is noisy: cargo lists the test binaries in parallel and their output interleaves, so a few test names get attributed to the wrong test program and one line got merged (`discard_removes_password_saved_for_a_new_spice_source` split). The baseline file has the same kind of artifact. Comparing only the test-name column (ignoring the test-program column), the 1904 names are identical before and after; the one corrupted test runs and passes in the real test run.
- Planted-violation check: a `vnc_client::` line added to `crates/windowing/src/input/input.rs` made `scripts/check-source-kinds.sh` fail (exit 1); after removing it the script passes (exit 0). The git pathspec `*` still reaches the new folder.

## Verification

- `scripts/in-image.sh 'cargo check --locked --all-targets --all-features'` — expected: pass
- `scripts/in-image.sh 'xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p windowing -- --test-threads=1'` — expected: pass, same test names/totals as before
- `scripts/check-source-kinds.sh` — expected: pass

## Plan Change Log

## Review Triage Log

## Auto Run Result

Status: built

Moved the 8 input-handling files of `crates/windowing` into `crates/windowing/src/input/` with `git mv` (pure renames, similarity 100%), added `#[path = "input/<file>.rs"]` above the 8 unchanged `pub mod` lines in `crates/windowing/src/lib.rs`, and updated `scripts/check-source-kinds.sh` so `gamestream_sink.rs` and `vnc_keysym.rs` are allowed at their new path. No other code changes: no `use` lines, visibility, formatting or clean-ups; no `mod.rs`; no `cargo fmt`.

Files changed:
- `crates/windowing/src/input/` (8 files): input.rs, input_sink.rs, gamestream_sink.rs, remote_sink.rs, kvm_gesture.rs, kvm_manager.rs, pc_scancode.rs, vnc_keysym.rs — moved, contents unchanged
- `crates/windowing/src/lib.rs`: 8 `#[path]` lines added above the existing `pub mod` lines
- `scripts/check-source-kinds.sh`: the `crates` pattern now allows `gamestream_sink` and `vnc_keysym` at `crates/windowing/src/input/`

Review: none, no lenses launched.

Verification performed (all in the project image, from the worktree root):
- `cargo check --locked --all-targets --all-features` — exit 0 (only the known warning backlog)
- `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p windowing -- --test-threads=1` — exit 0; 923 tests: 921 passed, 0 failed, 2 ignored
- `cargo test --locked --all -- --list` compared with the baseline list: the same 1904 test names (see Implementation Notes for the list-output artifact)
- `scripts/check-source-kinds.sh` — exit 0; a planted violation inside `src/input/` fails it (exit 1), confirming the rule still reaches the new folder

Residual risks: none known. The moves are pure renames and the module paths are unchanged, so no other crate is affected.
