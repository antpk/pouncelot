---
title: 'T6 task a3: remove the three unused device_manager functions'
type: refactor
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '1babed4'
route: oneshot
route_source: pinned
risk: low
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

**Problem:** Three items in `device_manager` have no callers on any system, behind any feature, or in tests: `generate_device_name` (`discovery.rs`, re-exported in `lib.rs`), `DeviceMonitor::registry` and `DeviceMonitor::registry_mut` (`monitor.rs`), and `DeviceRegistry::auto_register_all` (`registry.rs`). Dead code misleads readers.

**Approach:** Delete the three items (and the re-export) plus anything that becomes unused only because of it. No behaviour change, no test removed. `parse_by_id_name`, `register_internal`, and `suggest_new_devices` stay.

</intent-contract>

## Implementation Notes

Oneshot route: the brief is precise, the change is a pure deletion; investigation done in the main session.

- `generate_device_name` at `device_manager/src/discovery.rs:134` — only the definition and the re-export at `device_manager/src/lib.rs:42` (`pub use discovery::{enumerate_devices, enumerate_devices_in, generate_device_name, parse_by_id_name};`); no test references it (its old tests were deleted in T5b). Delete the function and drop it from the re-export list.
- `DeviceMonitor::registry` (`device_manager/src/monitor.rs:147`) and `registry_mut` (`monitor.rs:152`) — no callers anywhere. The only `.registry()` outside `device_manager` is `globals.registry()` in `windowing/src/shortcut_inhibit.rs:226`, a smithay-clipboard Wayland registry — a different type, untouched. The `DeviceRegistry` import in `monitor.rs` stays (field type, `new`/`from_config`/`with_default_config` parameters).
- `DeviceRegistry::auto_register_all` at `device_manager/src/registry.rs:190` — no callers; its old test was deleted in T5b. The `enumerate_devices` import stays (used at `registry.rs:113` and by `suggest_new_devices` at line 210). `register_internal` and `suggest_new_devices` stay per the brief.
- No test references any of the three (git grep over all `*.rs`, including `_bmad-output` excluded — only docs mention them).

Implementation result: 54 lines deleted across the four files (one line changed: the re-export list in `lib.rs`). No import or helper became unused: `enumerate_devices` in `registry.rs` is still used by `update_all` and `suggest_new_devices`; the `DeviceRegistry` import in `monitor.rs` is still the field and parameter type. No Cargo.toml change, so no `Cargo.lock` change.

Verification (project image), all before/after counts identical:
- `cargo clippy --locked --all-targets --all-features` -- exit 0; 353 warnings workspace-wide, same as before; the `device_manager` warning lines are the same warnings with shifted line numbers, no new warnings.
- `cargo test --locked -p device_manager` (Xvfb, single-threaded) -- 138 passed, 0 failed, 1 ignored (same as before).

## Plan Change Log

## Review Triage Log

## Auto Run Result

Status: built

Removed the three `device_manager` items nothing calls: `generate_device_name` (with its re-export in `lib.rs`), `DeviceMonitor::registry` and `registry_mut`, and `DeviceRegistry::auto_register_all`. Pure deletion, 54 lines, no behaviour change, no test removed. `parse_by_id_name`, `register_internal`, and `suggest_new_devices` stay. `globals.registry()` in `windowing/src/shortcut_inhibit.rs` is a Wayland registry, a different type, untouched.

Files changed:
- `device_manager/src/discovery.rs` -- dropped `generate_device_name`.
- `device_manager/src/lib.rs` -- dropped `generate_device_name` from the `discovery` re-export list.
- `device_manager/src/monitor.rs` -- dropped `DeviceMonitor::registry` and `registry_mut`.
- `device_manager/src/registry.rs` -- dropped `DeviceRegistry::auto_register_all`.

Review: none, no lenses launched.

Verification (project image), all counts identical to the pre-change baselines:
- `cargo clippy --locked --all-targets --all-features` -- exit 0; 353 warnings workspace-wide, same as before; no new warnings in `device_manager`.
- `cargo test --locked -p device_manager` (Xvfb, single-threaded) -- 138 passed, 0 failed, 1 ignored; same as before.

Residual risks: none.

## Verification

**Commands (all in the project image):**
- `cargo clippy --locked --all-targets --all-features` -- expected: exit 0, no new warnings in `device_manager` (compare with the warnings before the change)
- `xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked -p device_manager -- --test-threads=1` -- expected: all pass, same test count as before
