---
title: 'T6 task C: move the crates into crates/'
type: chore
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: 'f045c47'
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

**Problem:** The 14 workspace crates sit directly in the repository root, mixed with assets, docs and scripts. The tidy-repository plan (row T6, item 2.4) wants them under `crates/`.

**Approach:** One `git mv` commit moves all 14 crates (with the `moonlight-common-c` submodule and its nested submodules) into `crates/`, and every path that points into a crate is fixed. No behaviour change; `Cargo.lock` must not change.

## Boundaries & Constraints

**Always:** INV-3 from the tidy plan: moves and behaviour changes never share a commit. The repository is public: no computer names, addresses, e-mail or absolute paths in committed files or messages.

**Never:** No change to CH9329 configuration code. No edits to `_bmad/scripts`, the Makefile, Dockerfile, `.cargo/config.toml`, or `licenses/`. No push, no `git stash`, no `cargo fmt`.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| C-1 | Check out the moved tree, build | `cargo clippy --locked --all-targets --all-features` in the project image | passes, Cargo.lock untouched | fix path errors |
| C-2 | Full test run | `cargo test --locked --all -- --test-threads=1` under Xvfb | 1843 passed, 0 failed, 57 ignored (the baseline) | a changed count means a path bug |
| C-3 | Source-kinds check | `scripts/check-source-kinds.sh` | exit 0, and it still rejects a planted wrong line for both of its checks | a planted line that passes means a wrong pattern |
| C-4 | Submodule integrity | `git submodule status --recursive` after the move | the same three commits as before the move | re-sync the submodule |

</intent-contract>

## Code Map

- `Cargo.toml` -- workspace `members` list; gets the `crates/` prefix. `path = "../<crate>"` dependencies and `#[path = "../../<crate>/..."]` modules stay as they are (crates remain siblings).
- `.gitmodules` -- submodule name and path become `crates/moonlight_sys/moonlight-common-c`; then `git submodule sync --recursive`.
- `cli_interface/build.rs` -- `include_bytes!` of the assets icon: one more `../`.
- `windowing/src/welcome.rs` -- `include_bytes!` of assets: one more `../`.
- `device_manager/src/config.rs` -- `include_str!` of `sample_config.yaml`: one more `../`.
- `scripts/check-source-kinds.sh` -- anchored regexes and git pathspecs; a wrong pattern passes silently, so plant a line the script must reject, see it fail, remove it, for both checks.
- `scripts/build-macos-app.sh`, `scripts/build-windows-zip.sh`, `.github/workflows/build.yml` -- read the version from `cli_interface/Cargo.toml`; `scripts/build-appimage.sh` -- only its error text.
- `scripts/run-tests-macos.sh` -- `run_one` finds the package folder with `ls -d */tests/...` and falls back to `cli_interface`; fix for `crates/` and test the lookup by hand.
- `docs/architecture.md` (tree, crate count), `docs/building.md` (submodule path), `AGENTS.md`, `README.md` and other `.md` files (not `_bmad-output`).
- Search with `git grep` for every crate name and for `../` in non-Rust files and in Rust `build.rs`/`include_*`.

## Tasks & Acceptance

**Execution:**
- [x] Write this plan, take the baseline submodule commits and test counts.
- [x] `git mv` the 14 crates into `crates/`; fix `.gitmodules`, `Cargo.toml` members.
- [x] Fix the three `include_*` paths, the scripts, the workflow and the docs; `git grep` for leftovers.
- [x] Verify: check-source-kinds.sh with planted lines, clippy, full test run, submodule status, Cargo.lock unchanged.
- [x] One commit: "chore: move the crates into crates/".

**Acceptance Criteria:**
- C-1: WHEN the project image runs clippy with all features and targets, it passes and `Cargo.lock` shows no diff.
- C-2: WHEN the full test run finishes, the totals equal the baseline: 1843 passed, 0 failed, 57 ignored.
- C-3: WHEN `scripts/check-source-kinds.sh` runs, it exits 0, and with a planted line it fails for both of its checks.
- C-4: WHEN `git submodule status --recursive` runs after the move, the three submodule commits equal the pre-move ones.
- The whole change is one commit with the message "chore: move the crates into crates/".

## Implementation Notes

- All 14 crates moved with `git mv`; `.gitmodules` name and path now say `crates/moonlight_sys/moonlight-common-c`; `git submodule sync --recursive` run; the old `submodule.moonlight_sys/moonlight-common-c.url` entry in the local git config removed so only the new name remains. `git submodule status --recursive` shows the same three commits.
- Path fixes: `Cargo.toml` members; `crates/cli_interface/build.rs` (two `../assets` paths), `crates/windowing/src/welcome.rs`, `crates/device_manager/src/config.rs` (one more `../` each); `scripts/check-source-kinds.sh` (both regexes and the pathspecs); `scripts/build-macos-app.sh`, `scripts/build-windows-zip.sh`, `.github/workflows/build.yml` (version path); `scripts/build-appimage.sh` (error text); `scripts/run-tests-macos.sh` (`run_one` folder lookup now tries `crates/*/tests/` and `crates/<name>` too, and the fallback is `crates/cli_interface`); docs (`architecture.md` tree, crate count 13 → 14, `InputSink` path, a line that the crates live in `crates/`; `building.md` submodule path); `AGENTS.md` (crate paths, crates-in-`crates/` note).
- The `run_one` folder lookup tested by hand: `windowing-abc123` → `crates/windowing`, `integration_input-abc123` → `windowing` (via the tests glob, crates prefix stripped), `pouncelot-abc123` → `crates/cli_interface`, `core_pipeline-def456` → `crates/core_pipeline`.
- check-source-kinds.sh: planted `SourceKind::Plant` in a tracked windowing file → the script failed (exit 1); planted `use spice_client::something;` → failed (exit 1); both planted files removed, script passes (exit 0). Note: `git grep` only sees tracked files, so a planted line must be `git add`ed for the script to see it.
- Clippy (all features, all targets) passes in the project image. Full test run: 1843 passed, 0 failed, 57 ignored — the baseline. `Cargo.lock` unchanged.
- Left for the owner: `scripts/draw-diagrams.py` and `assets/diagram-crates.svg` still say "The 13 crates" (14 crates exist since task A1 removed the lib target count change... actually the count was already wrong before this task); `moonlight_sys/README.md` mentions `gamestream_client` by name only (no path). Neither is a path into a crate, so they were left alone.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**
- the project image: `cargo clippy --locked --all-targets --all-features` -- expected: exit 0
- the project image: `xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked --all -- --test-threads=1` -- expected: 1843 passed, 0 failed, 57 ignored
- `scripts/check-source-kinds.sh` -- expected: exit 0, and it rejects a planted wrong line for both checks
- `git submodule status --recursive` -- expected: same three commits as before
- `git diff Cargo.lock` -- expected: empty

## Auto Run Result

Status: built

- All 14 crates moved into `crates/` with `git mv` (224 files, one commit `f35d20d`, message "chore: move the crates into crates/"). No behaviour change; `Cargo.lock` unchanged.
- Files changed: `Cargo.toml` (members), `.gitmodules` (name and path), `crates/cli_interface/build.rs`, `crates/windowing/src/welcome.rs`, `crates/device_manager/src/config.rs` (include paths), `scripts/check-source-kinds.sh` (regexes and pathspecs), `scripts/run-tests-macos.sh` (folder lookup), `scripts/build-macos-app.sh`, `scripts/build-windows-zip.sh`, `scripts/build-appimage.sh`, `.github/workflows/build.yml` (version paths), `docs/architecture.md`, `docs/building.md`, `AGENTS.md` (paths and counts).
- Review: none, no lenses launched.
- Verification: clippy (all features, all targets) passes in the project image; full test run 1843 passed, 0 failed, 57 ignored (the baseline); check-source-kinds.sh passes and rejects planted lines for both checks; `git submodule status --recursive` shows the same three commits; `git diff Cargo.lock` empty.
- Residual risks: none known. The `run_one` folder lookup was tested by hand only (no Mac run in this task).
