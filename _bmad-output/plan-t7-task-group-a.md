---
title: 'T7 task group A: raise dirs, signal-hook and png'
type: chore
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '9d6e9e6e44f2fe0e943068f982e8ea52668e468a'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/plan-t7-update-libraries.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

Part of item 3.5 of `_bmad-output/plan-t7-update-libraries.md` (Design Notes 1-3). Raise three
dependency version requirements to their latest releases: dirs 6 -> 7 (7.0.0), signal-hook
0.3 -> 0.4 (0.4.7), png 0.17 -> 0.18 (0.18.1). Change the requirement in every member crate
Cargo.toml that names them; the root Cargo.toml must not gain dependencies. Research says no
code change is needed: dirs usage is config_dir/data_local_dir/cache_dir/home_dir only (7.0.0's
only change is Windows preference_dir), signal-hook usage is iterator::Signals and consts only
(the one break, low_level::pipe, is unused), and png usage is Decoder::new over a Cursor
(satisfies the new Seek + BufRead bound) plus Encoder::new/set_color/set_depth (kept in 0.18).
If something does not compile, make the smallest change that keeps behaviour.

## Boundaries & Constraints

**Always:**
- Update the version requirement in every member `crates/*/Cargo.toml` that names the crate, including dev-dependencies; never add dependencies to the root Cargo.toml.
- Refresh Cargo.lock with `cargo update -p <old package spec>` or by letting the build resolve the new requirement; never run a plain `cargo update`.
- `git diff Cargo.lock` after the update must show only these crates and what they themselves need.

**Never:**
- Change anything else; no `cargo fmt` over whole files.
- Push anywhere; the commit stays local.
- Build, retag or delete container images; use the existing `pouncelot-build-public` image only.
- Put private details in the commit message (public repository).

</intent-contract>

## Implementation Notes

Oneshot route: the change is three version-string edits plus a lock refresh, verified by the
existing full test suite; no review pass was requested (review: none).

- Files touched: `crates/device_manager/Cargo.toml` and `crates/pouncelot-config/Cargo.toml`
  (`dirs = "6"` -> `"7"`), `crates/cli_interface/Cargo.toml` (`signal-hook = "0.3"` -> `"0.4"`,
  a `[target.'cfg(unix)'.dependencies]` entry), `crates/rdp_client/Cargo.toml` (dev-dependency
  `png = "0.17"` -> `"0.18"`) and `crates/windowing/Cargo.toml` (`png = "0.17"` -> `"0.18"`).
  Root `Cargo.toml` names none of the three and was not touched.
- `cargo update -p dirs -p signal-hook -p png` locked exactly dirs 6.0.0 -> 7.0.0, png 0.17.16 ->
  0.18.1, signal-hook 0.3.18 -> 0.4.7. The only other lock change is png's own dependency
  reference `bitflags 1.3.2` -> `bitflags 2.13.2` (2.13.2 was already in the lock; no package
  was added or removed).
- One code change was needed, against the research: png 0.18 changed `Decoder::output_buffer_size()`
  to return `Option<usize>`. In `crates/windowing/src/window/welcome.rs` (`decode_icon`, line 100)
  the call now goes through a `let Some(...) else` that returns an error string; `load_icon` already
  turns a decode error into a logged warning and a window without the icon, so behaviour is kept.
  No other use of the three crates needed a change.
- Verification (podman, image `pouncelot-build-public`, commands from `make -n test`):
  `cargo test --all -- --test-threads=1` under Xvfb -- 1847 passed, 0 failed, 57 ignored. The
  invocation expected 1849 passed; the parent plan `_bmad-output/plan-t7-update-libraries.md:89`
  records "Tests at the start: 1847 passed, 57 ignored", which this run matches exactly. No test
  was removed or skipped by this change (the diff touches no test file).

## Auto Run Result

Status: built

- Implemented: dirs 6 -> 7 (7.0.0), signal-hook 0.3 -> 0.4 (0.4.7), png 0.17 -> 0.18 (0.18.1) in
  every member Cargo.toml that names them; Cargo.lock refreshed with `cargo update -p dirs -p
  signal-hook -p png`.
- Files changed: `crates/device_manager/Cargo.toml`, `crates/pouncelot-config/Cargo.toml` (dirs);
  `crates/cli_interface/Cargo.toml` (signal-hook, unix-only dep);
  `crates/rdp_client/Cargo.toml` (png, dev-dep), `crates/windowing/Cargo.toml` (png);
  `crates/windowing/src/window/welcome.rs` (png 0.18's `output_buffer_size()` now returns
  `Option<usize>`; propagated as an error, behaviour kept);
  `Cargo.lock` (only the three crates, plus png's bitflags reference 1.3.2 -> 2.13.2, already in
  the lock); `_bmad-output/plan-t7-task-group-a.md` (this plan).
- Review: none, no lenses launched.
- Verification: `cargo test --all -- --test-threads=1` under Xvfb in image `pouncelot-build-public`
  (commands from `make -n test`): 1847 passed, 0 failed, 57 ignored. The invocation expected 1849
  passed; the parent plan records 1847 passed at the start of T7, which this run matches, and the
  diff removes no test.
- Residual risks: none known. The dirs 7 Windows behaviour change (preference_dir Local -> Roaming)
  does not touch any function this codebase calls.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**
- `make -n test` -- read the podman command it prints; reuse it with the image name replaced by `pouncelot-build-public`, running `cargo test --all -- --test-threads=1` under Xvfb, writing output to a file in /tmp outside the repo; read only the `test result:` lines and errors. Expected: 1849 passed, 57 ignored, no failures.
- `git diff Cargo.lock` -- expected: only dirs, signal-hook, png (and whatever they themselves need) change version.