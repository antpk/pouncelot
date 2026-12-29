---
title: 'T12b task B: edit one source auto_control line in config.yaml under a lock'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: 4204b843e9bda630ffe3ee5501b4ded094df1c72
route: oneshot
route_source: pinned
risk: high
review: ''
review_source: ''
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: ['AGENTS.md', '_bmad-output/plan-t12b-auto-control.md']
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** The settings save rewrites `config.yaml` wholesale and drops comments, order, unknown keys and other settings, so the T12b list-button toggle must not use it. Toggling `auto_control` for one source must change only that one line of the file on disk, leaving everything else byte for byte intact.

**Approach:** A new `crates/device_manager/src/auto_control.rs` edits the file as text under an exclusive sibling-file lock (`<name>.lock`): locate the source's item inside the top-level `devices:` sequence by its position in the parsed config, replace or insert the `auto_control` key at the item's key indentation, keep the file's line endings and trailing newline, then verify by parsing old and new text with serde_yaml_ng — the old parsed config with that device's `auto_control` set to the new value must equal the new parsed config, else write nothing. The settings save (`run_save`) takes the same lock around its changed-since check, save and fingerprint, so a toggle and a settings save cannot interleave; a lock error there is logged and the save proceeds as before.

</intent-contract>

## Implementation Notes

Oneshot run: the brief is the full spec (files, functions, edit algorithm, verification rule, test list, container command); no investigation gaps remained.

## Plan Change Log

- 2026-12-29: built as specified. New `crates/device_manager/src/auto_control.rs` (`lock_config`, `set_auto_control`, `AutoControlSaved`, `ConfigLock`); `write_verified` in `config.rs` made `pub(crate)`; module declared and re-exported in `lib.rs`; `run_save` in `windowing/src/settings/config_save.rs` holds `lock_config(&job.path)` from before the `changed_since` check until after the write and fingerprint (lock errors logged, save proceeds). 11 new device_manager tests (written first, red confirmed, then green) + 3 new windowing config_save tests.

## Review Triage Log

(oneshot route, review: none)

## Verification

**Commands:**
- `<run in the build image> 'cargo test -p device_manager -- --test-threads=1 && cargo test -p windowing --lib config_save -- --test-threads=1'` -- expected: all tests pass (new auto_control tests plus existing device_manager and config_save suites)

**Results (2026-12-29, container):**
- `cargo test -p device_manager -- --test-threads=1`: 159 passed, 0 failed, 1 ignored (pre-existing).
- `cargo test -p windowing --lib config_save -- --test-threads=1`: 12 passed, 0 failed.
- Full windowing lib suite as a regression check: 948 passed, 0 failed.
- `cargo clippy -p device_manager -p windowing --all-targets`: no warnings in the new code (remaining warnings in these crates are pre-existing backlog; `claims.rs` carries the same open-options warning the lock file matches).

**Contract coverage:** comments/unknown keys/order survive byte for byte (whole-text compare); second of three sources; `- kvm:` nested block last (insert at device level); false->true and true->false keeping a trailing comment; CRLF; no trailing newline; top-level keys after `devices:`; items at indentation 0 and 2; flow style fails safely with the file unchanged; unknown name fails; unwritable location errors; `lock_config` blocks a second locker until dropped (channels + `try_lock`, no timing assumptions); no-op when the value is already set or the key is absent while turning off (before == after, nothing written).
