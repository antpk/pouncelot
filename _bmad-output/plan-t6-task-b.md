---
title: 'T6 task B: delete the leftovers and their references'
type: chore
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: 'a327523eb5eeb498e99cc69375e549365091c01d'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/plan-t6-tidy-repository.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** The repository root still holds leftovers the owner approved for deletion: the three old run scripts (`run`, `run.sh`, `run_test.sh`), the `.agent/` folder (862 files, every skill also in `.agents/`), and the two throwaway spike folders (`spike-wgpu/`, `spike-spice/`, not workspace members). Docs and scripts still reference them.

**Approach:** Delete exactly those files and folders with `git rm`, then update the four references the investigation found: `docs/architecture.md` (tree line), `AGENTS.md` (the spike bullet in "Where things are"), `.gitignore` (the two `spike-spice/` lines), and `scripts/test-macos.sh` (drop `spike-` from the copy filter). One commit.

</intent-contract>

## Implementation Notes

Oneshot because it is a pure deletion of approved files plus four mechanical reference updates; no design choices and no behaviour change for the user.

Investigation (git grep over the repository, ignoring `_bmad-output/` and `_bmad/` history):

- Tracked files to delete: `run`, `run.sh`, `run_test.sh` (1 file each); `.agent/` (862 files); `spike-wgpu/` (3 files); `spike-spice/` (15 files). All inside this worktree.
- References found and to update:
  - `docs/architecture.md` line 83: tree line `├── spike-wgpu/, spike-spice/   # Throwaway prototypes (not workspace members)` -- delete the line; the connectors around it stay valid (`_bmad-output/` keeps the `└──`).
  - `AGENTS.md` line 16: the bullet "`spike-wgpu/` and `spike-spice/` are throwaway and not workspace members ..." -- delete the bullet.
  - `.gitignore` lines 29-30: `spike-spice/appimage/out/` and `spike-spice/appimage/target/` -- delete both lines.
  - `scripts/test-macos.sh` line 23: `grep -vE '^(_bmad|docs/|spike-)'` -- drop `spike-` only, keep `_bmad` and `docs/` in the filter.
- No other references: nothing references the root `run`, `run.sh` or `run_test.sh`; nothing outside `.agent/` itself references `.agent/`; `Cargo.toml`, `Dockerfile`, `Makefile`, `.github/`, `licenses/` do not mention the spikes.
- References seen but NOT changed (report to owner):
  - `scripts/build-spice-gtk.sh` line 15: "(spike 10.1)" -- a citation of an old measurement behind the build options, not a path reference; not broken by the deletion.
  - `spice_client/tests/guest/run.sh` and its mentions (`spice_client/tests/qemu.rs` line 92) -- kept on purpose.
  - The word "run" in `.bmad-loop/policy.toml`, `windowing/src/kvm_manager.rs`, `spice_client/src/glib_thread.rs`, the `run:` keys in `.github/workflows/*.yml` and `podman run` in the `Makefile` -- unrelated words, not references to the deleted scripts.

## Plan Change Log

## Review Triage Log

## Verification

The spike folders are not workspace members, so no build is needed for them. Checks:

**Commands:**
- the project image: `cargo metadata --locked --format-version 1 >/dev/null` -- expected: exit 0, the workspace still resolves
- `bash -n scripts/test-macos.sh` -- expected: exit 0, the edited filter is still valid bash
- `git diff --stat` and `git status --short` -- expected: only the approved deletions and the four reference edits; `.agents/` untouched

## Auto Run Result

Status: built

Deleted the approved leftovers with `git rm`: `run`, `run.sh`, `run_test.sh`; `.agent/` (862 files); `spike-wgpu/` (3 files); `spike-spice/` (15 files). 883 tracked files removed, all inside this worktree.

Updated the four references:
- `docs/architecture.md` -- dropped the spike tree line; tree connectors stay valid
- `AGENTS.md` -- dropped the spike bullet in "Where things are"
- `.gitignore` -- dropped the two `spike-spice/appimage/` lines
- `scripts/test-macos.sh` -- copy filter now `^(_bmad|docs/)`; `_bmad` and `docs/` still excluded

Reviewed but not changed (reported to the owner): `scripts/build-spice-gtk.sh:15` cites "(spike 10.1)", an old measurement behind the build options, not a path reference; `spice_client/tests/guest/run.sh` and its mention in `spice_client/tests/qemu.rs` stay on purpose; the words "run" in `.bmad-loop/policy.toml`, `windowing/src/kvm_manager.rs`, `spice_client/src/glib_thread.rs`, the `run:` keys in `.github/workflows/` and `podman run` in the `Makefile` are unrelated.

Review: none, no lenses launched.

Verification:
- the project image: `cargo metadata --locked --format-version 1 >/dev/null` -- exit 0
- `bash -n scripts/test-macos.sh` -- exit 0
- `git diff --stat` -- only the approved deletions, the four reference edits and this plan file; `.agents/` untouched (0 lines); `spice_client/tests/guest/run.sh` still present and unmodified

Residual risks: none known. The Mac copy filter still excludes `_bmad` and `docs/`; the spike folders were not workspace members, so no crate resolves them.