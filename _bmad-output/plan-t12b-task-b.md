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
review: none
review_source: pinned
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

Files touched:

- `crates/device_manager/src/auto_control.rs` (new) — `lock_config`, `set_auto_control`, `AutoControlSaved`, `ConfigLock`, the text edit and the parse-compare verification, plus 11 tests.
- `crates/device_manager/src/lib.rs` — `pub mod auto_control;` and the crate-root re-export (`lock_config`, `set_auto_control`, `AutoControlSaved`, `ConfigLock`).
- `crates/device_manager/src/config.rs` — `write_verified` made `pub(crate)` (behaviour unchanged).
- `crates/windowing/src/settings/config_save.rs` — `run_save` holds `lock_config(&job.path)` from before the `changed_since` check until after the write and fingerprint; a lock error is logged and the save proceeds. 3 new tests.
- `_bmad-output/plan-t12b-auto-control.md` — task B ticked (only that line).

Decisions:

- Tests first: the 11 device_manager tests were written against stubs, confirmed red (`todo!()` panics), then implemented green.
- `TryLockError` for `File::try_lock` is `std::fs::TryLockError` on this toolchain (1.101), not `std::io::TryLockError`.
- The lock file is opened `create + write + truncate(false)`, mirroring `claims.rs`'s lock pattern (which carries the same pre-existing clippy open-options warning); the file is never written.
- The no-op path (`edited == text`, or the key absent while turning off) returns before `verify_edit` and writes nothing, so `before == after`.
- `run_save`'s guard is a named binding (`_config_lock`) so it lives to the end of the function — a bare `_` would drop it immediately.

Surprises: none. The container toolchain's `File::lock`/`try_lock` (std 1.101) behaved as documented.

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

## Auto Run Result

Status: built

Toggling one source's `auto_control` in `config.yaml` now edits that one line of the file on disk under an exclusive sibling-file lock, verified by re-parsing: comments, key order, unknown keys and every other setting survive byte for byte; flow style, anchors and anything else unusual fail safely with the file untouched. The settings-panel save takes the same lock, so a toggle and a save cannot interleave.

Files changed:

- `crates/device_manager/src/auto_control.rs` — new: `lock_config` (blocking flock on `<name>.lock`, released on drop), `set_auto_control` (lock → fingerprint → read → text edit → parse-compare verify → `write_verified` → fingerprint), `AutoControlSaved { before, after }`, 11 tests.
- `crates/device_manager/src/lib.rs` — module declaration and crate-root re-export.
- `crates/device_manager/src/config.rs` — `write_verified` now `pub(crate)`.
- `crates/windowing/src/settings/config_save.rs` — `run_save` holds the lock across the conflict check, write and fingerprint; lock errors logged, save proceeds; 3 new tests.
- `_bmad-output/plan-t12b-auto-control.md` — task B ticked.

Review: none, no lenses launched (route `oneshot`, review `none` per the invocation).

Verification performed:

- `cargo test -p device_manager -- --test-threads=1` (container): 159 passed, 0 failed, 1 ignored (pre-existing).
- `cargo test -p windowing --lib config_save -- --test-threads=1` (container): 12 passed, 0 failed.
- Regression: full `cargo test -p windowing --lib -- --test-threads=1` (container): 948 passed, 0 failed.
- `cargo clippy -p device_manager -p windowing --all-targets`: no warnings in the new code; remaining warnings in these crates are pre-existing backlog.

Residual risks:

- A hand-written file mixing LF and CRLF line endings is rejoined with CRLF (the ending is detected once, from the first CRLF); consistent files round-trip exactly.
- A stray `auto_control` at an indentation other than the item's key indentation is not replaced (the spec matches exactly the key indentation): the insert path would add a second key, and the parse-compare check then fails — duplicate-key parse error or a parsed mismatch — so nothing is written. Fails safely, but the file needs a hand fix.
- The lock is advisory (flock): writers that do not take `lock_config` are not excluded — within this codebase every config writer (`run_save`, `set_auto_control`) now does.
