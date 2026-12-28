---
title: 'T6 task D: move sample_config.yaml to assets/'
type: chore
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '7928fdc'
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

**Problem:** `sample_config.yaml` sits in the repository root; it belongs with the other
compiled-in and shipped files under `assets/`, like the rest of the T6 tidy-up.

**Approach:** `git mv sample_config.yaml assets/sample_config.yaml`, then fix every reference:
the `include_str!` in `crates/device_manager/src/config.rs`, the `cp sample_config.yaml` line in
`docs/configuration.md`, and the project-structure tree in `docs/architecture.md`. A pure move:
no content change to the YAML, no behaviour change.

</intent-contract>

## Implementation Notes

Oneshot route: this note explains the scope choice. `assets/` rather than `docs/` because the
file is compiled in via `include_str!` and the macOS test script does not copy `docs/`. The
`generate_sample_config` code in `crates/cli_interface/src/config_start.rs` writes its own
inline text and is not affected. The bare-name mentions in `crates/windowing/src/kvm_manager.rs`
(a comment) name no path and stay. `_bmad-output/` is ignored.

## Verification

**Commands:**
- the project image: `cargo test --locked -p device_manager -- --test-threads=1` -- expected:
  all tests pass, same count as before the move (the tests that load the repo sample config
  prove the `include_str!` path).
- `git grep sample_config` shows no reference to the old root location (bare-name comment
  mentions are fine).

## Auto Run Result

Status: built

- Moved `sample_config.yaml` to `assets/sample_config.yaml` with `git mv` (100% similarity, no
  content change).
- `crates/device_manager/src/config.rs:496` -- `include_str!` path updated to
  `../../../assets/sample_config.yaml`.
- `docs/configuration.md:19` -- the `cp` line now reads `cp assets/sample_config.yaml ...`.
- `docs/architecture.md` -- tree: root `sample_config.yaml` line removed; the `assets/` line
  now mentions the sample YAML config.
- Review: none, no lenses launched.
- Verification: in the project image,
  `cargo test --locked -p device_manager -- --test-threads=1` -> 138 passed, 0 failed,
  1 ignored (same count as before; no test code added or removed). `git grep sample_config`
  shows no reference to the old root location; remaining hits are the `generate_sample_config`
  code (writes its own inline text), test names, and a bare-name comment in
  `crates/windowing/src/kvm_manager.rs:564`.
- Residual risks: none known. The bare-name comment in `kvm_manager.rs` still says
  "see sample_config.yaml" without a path; left as is.
