---
title: 'T6b task W5: src/settings folder for windowing'
type: refactor
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '7c356b642a3e1824051a6162cdabf0f94711789b'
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

Task W5 of `_bmad-output/plan-t6b-source-folders.md` (read it; this file covers its task W5 only).

Move exactly these 17 files from `crates/windowing/src/` into a new folder `crates/windowing/src/settings/` with `git mv`: config.rs, config_save.rs, config_watch.rs, live_apply.rs, settings_panel.rs, settings_sections.rs, sources_list.rs, source_editor.rs, card_modes.rs, vnc_editor.rs, spice_editor.rs, rdp_editor.rs, remote_editor.rs, password_editor.rs, ca_check.rs, certificate_check.rs, incus_picker.rs.

In `crates/windowing/src/lib.rs`, add `#[path = "settings/<file>.rs"]` above each of their 17 `mod` lines. The lines stay where they are; keep visibility and attributes.

Nothing else in the Rust code changes: no `use` lines, no visibility, no formatting, no clean-ups, no `mod.rs`, no `cargo fmt`.

`scripts/check-source-kinds.sh` names six of these files in two patterns (`kinds`: settings_panel, source_editor, sources_list; `crates`: certificate_check, incus_picker, remote_editor, settings_panel). Change the patterns so that exactly these files are allowed at `crates/windowing/src/settings/` and no other file becomes allowed.

Then prove the script still works: add a line containing `SourceKind::X` to `crates/windowing/src/settings/config_save.rs` and a line containing `rdp_client::x` to `crates/windowing/src/settings/card_modes.rs`, run the script, see it report both and exit 1, and take both lines out again (the `git diff` of those two files must be empty apart from the rename).

## Tasks & Acceptance

- [x] W5a: `git mv` the 17 files into `crates/windowing/src/settings/`
- [x] W5b: `#[path = "settings/<file>.rs"]` above the 17 `mod` lines in `crates/windowing/src/lib.rs` (keep visibility and attributes; the lines stay where they are)
- [x] W5c: `scripts/check-source-kinds.sh` -- change the `kinds` and `crates` patterns so exactly the six named files are allowed at `crates/windowing/src/settings/`, and no other file becomes allowed
- [x] W5d: prove the script: plant `SourceKind::X` in `settings/config_save.rs` and `rdp_client::x` in `settings/card_modes.rs`; the script reports both and exits 1; remove both lines again (the `git diff` of those two files empty apart from the rename)
- [x] W5e: verify in the build image, from the worktree root, output to log files: `cargo check --locked --all-targets --all-features`; `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p windowing -- --test-threads=1` (windowing totals 921 passed, 2 ignored); then `scripts/check-source-kinds.sh` -- all must pass before the commit; `make check`/`make test` are not used (old image)
- [x] W5f: one local commit, subject `refactor(windowing): move the settings files into src/settings`; never push

## Implementation Notes

Oneshot route: the invocation fully specifies the work (T6b plan task W5 plus the planted-line proof), so the plan records the invocation's boundaries and the investigation findings below.

Investigation before the move (all confirmed against HEAD `7c356b6`):

- `crates/windowing/src/lib.rs`: all 17 `mod` lines are bare `pub mod X;` -- no attributes, no `cfg`. They sit scattered through the file (config near the top; the other 16 between the `feed_menu` and `telemetry` lines).
- The 17 files: grep exit 1 (nothing found) for `#[path`, `include_str!`, `include_bytes!`, `CARGO_MANIFEST_DIR`, `file!()`, and for file-path-style `mod x;` declarations -- so the move breaks no relative path inside any of the 17 files and none needs a fix.
- No code, script, Makefile or CI file references the 17 by path; only `_bmad-output/` planning documents do (task D updates those).
- `scripts/check-source-kinds.sh`: the `kinds` pattern has `windowing/src/(settings_panel|source_editor|sources_list)\.rs` and the `crates` pattern has `windowing/src/(certificate_check|incus_picker|remote_editor|settings_panel)\.rs`; W1's edit style moves the group under the new folder (`windowing/src/input/(...)`), so both become `windowing/src/settings/(...)` with the same file lists. The script's git-grep pathspecs (`crates/windowing/src/*.rs`) need no change: git pathspec `*` also matches `/`, so the search still reaches the folder (noted in the parent plan).
- Pattern from W1-W3: one commit holding the task plan (status built, Auto Run Result), the parent plan tick, the code and the script change.

Execution surprises:

- `card_modes.rs` has no trailing newline, so the planted `// rdp_client::x` landed on the file's last `}` line instead of its own line; the script still reported it (`card_modes.rs:309`), and `git checkout --` restored the file byte-exactly (verified: empty `git diff` for both planted files, trailing bytes `0a 7d`).
- The test log carries the usual `error: XDG_RUNTIME_DIR not set in the environment.` noise from the GPU/wayland layer under Xvfb; it is present in the W1-W4 logs too and every test passed.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**

- in-image `cargo check --locked --all-targets --all-features` (via the task scratchpad's `in-image.sh`, output to a log file; read only the result and errors) -- expected: exit 0, no errors
- in-image `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p windowing -- --test-threads=1` (output to a log file) -- expected: exit 0; windowing totals 921 passed, 2 ignored
- `scripts/check-source-kinds.sh` -- expected: exit 0
- planted-line proof -- expected: script exit 1 reporting both planted lines; after removal, `git diff` of `crates/windowing/src/settings/config_save.rs` and `crates/windowing/src/settings/card_modes.rs` empty apart from the rename

All three (plus the planted-line proof) must pass before the commit.

## Auto Run Result

Status: built

Moved the 17 settings files of `crates/windowing` into `crates/windowing/src/settings/` with `git mv` (pure renames, similarity 100%), and added `#[path = "settings/<file>.rs"]` above each of the 17 unchanged `pub mod` lines in `crates/windowing/src/lib.rs`. No other Rust code changes: no `use` lines, visibility, formatting or clean-ups; no `mod.rs`; no `cargo fmt`. `scripts/check-source-kinds.sh`: the `kinds` and `crates` patterns now name the six moved files under `windowing/src/settings/`, and no other file became allowed.

Files changed:
- `crates/windowing/src/settings/` (17 files): config.rs, config_save.rs, config_watch.rs, live_apply.rs, settings_panel.rs, settings_sections.rs, sources_list.rs, source_editor.rs, card_modes.rs, vnc_editor.rs, spice_editor.rs, rdp_editor.rs, remote_editor.rs, password_editor.rs, ca_check.rs, certificate_check.rs, incus_picker.rs -- moved, contents unchanged
- `crates/windowing/src/lib.rs`: 17 `#[path]` lines added above the existing `mod` lines
- `scripts/check-source-kinds.sh`: both patterns point at `windowing/src/settings/` for the six named files
- `_bmad-output/plan-t6b-task-w5.md`: this plan
- `_bmad-output/plan-t6b-source-folders.md`: W5 ticked

Review: none, no lenses launched.

Verification performed (all in the project image, from the worktree root):
- `cargo check --locked --all-targets --all-features` -- exit 0 (only the known warning backlog)
- `xvfb-run -a -s "-screen 0 1024x768x24" cargo test --locked -p windowing -- --test-threads=1` -- exit 0; 923 tests: 921 passed, 0 failed, 2 ignored (the same totals as W4)
- `scripts/check-source-kinds.sh` -- exit 0 on the clean tree
- planted-line proof -- a line containing `SourceKind::X` in `settings/config_save.rs` and one containing `rdp_client::x` in `settings/card_modes.rs`: the script reported both and exited 1; both lines were removed again and the `git diff` of the two files is empty apart from the rename

Residual risks: none known. The moves are pure renames and the module paths are unchanged, so no other crate is affected.
