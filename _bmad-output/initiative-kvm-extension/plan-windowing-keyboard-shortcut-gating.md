---
title: 'Fix winit keyboard handler: release-event shortcuts, KVM key hijack, egui guard, cycle divide-by-zero'
type: bugfix
ticket: ''
created: '2026-12-15'
status: built
baseline_revision: '94265369a9193d6a35ad59a1e4d29fb7999d7a48'
route: oneshot
route_source: pinned
risk: medium
review: 'none'
review_source: 'pinned'
lenses_ran: []
review_loop_iteration: 0
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** The winit keyboard handler in `windowing/src/window.rs` (`handle_keyboard_input`, ~lines 1415–1592) has four bugs: (1) local shortcut handlers (q double-tap quit, Ctrl+C, Escape, Ctrl+S screenshot, digit feed select, Tab/Shift+Tab cycle) never check `event.state == Pressed`, so a key RELEASE also fires them — one tap of `q` triggers the double-tap quit; (2) when KVM is Active, only q/Ctrl+C/Escape are gated by `!kvm_is_active`, while Ctrl+S and `input_manager.process_key` still run locally, hijacking keys meant for the CH9329 target; (3) `egui_wants_keyboard` is read but only logged, so local shortcuts and KVM forwarding run while an egui text field has keyboard focus; (4) CycleNext/CyclePrev compute `% device_count` and `device_count - 1` without guarding `device_count == 0` (panic / underflow).

**Approach:** Gate all local shortcut actions on Pressed + egui-not-wanting-keyboard + KVM-not-active; keep the triple-Ctrl KVM toggle gesture and the KVM forwarding block working; extract two small pure helpers (shortcut-eligibility decision, cycle-index computation) and unit-test them; keep the hot path non-blocking and allocation-free.

</frozen-after-approval>

## Implementation Notes

Oneshot route: notes start here. Scope is pinned by the tasking message: ONLY `windowing/src/window.rs` (and `windowing/src/input.rs` only if needed for tests). Do not touch `kvm_manager.rs` or other crates. Do not commit (tasking overrides the workflow's commit step). Working tree is intentionally dirty from other agents; do not revert or stage their changes.

## Plan Change Log

- 2026-12-15: Implemented per scope. Changed ONLY `windowing/src/window.rs` (handler region + two pure helpers + new `#[cfg(test)] mod tests`). `windowing/src/input.rs` untouched — not needed for tests. No commit (tasking overrides workflow commit step).
- Fix 1 (release-event shortcuts): wrapped all local shortcut actions (q double-tap quit, Ctrl+C, Escape, Ctrl+S screenshot, digit feed select, Tab/Shift+Tab cycle) in a new `local_shortcut_allowed(state, egui_wants_keyboard, kvm_is_active)` gate that requires `ElementState::Pressed`. The existing `event.repeat` early-return already covers repeat suppression for the double-tap. The triple-Ctrl gesture keeps its own Pressed check and runs before the gate.
- Fix 2 (KVM key hijack): the gate includes `!kvm_is_active`, so Ctrl+S and `process_key` (digits/Tab) no longer run locally while KVM is Active; those keys fall through to the CH9329 forwarding block. The triple-Ctrl toggle gesture is intentionally NOT gated (checked before it), so KVM activation still works.
- Fix 3 (egui guard): added early `return` when `egui_wants_keyboard` is true, placed AFTER the triple-Ctrl gesture block so the gesture still works with egui focused; skips both local shortcuts and KVM forwarding.
- Fix 4 (cycle divide-by-zero): extracted `cycle_feed_index(active_feed, device_count, next) -> Option<usize>`; returns `None` when `device_count == 0` so CycleNext/CyclePrev no-op instead of `% 0` / underflow. Cycle math and 1-based feed conversion unchanged otherwise.
- Hot path stays non-blocking and allocation-free: no new allocation in the handler; helpers are pure and branch-only.

## Review Triage Log

Review skipped per pinned oneshot route (`workflow.review=none`).

## Verification

**Commands:**
- `make native-check` -- expected: cargo check --all succeeds (note: other agents' dirty crates may have pre-existing errors; isolate windowing results)
- `make test-windowing` -- expected: windowing crate tests pass under Xvfb in container (runs `cargo test -p windowing -- --test-threads=1`)

**Results (2026-12-15, my-workstation):**
- `make native-check`: PASS — `cargo check --all` finished; only pre-existing warning `dead_code: new_from_config` in `windowing/src/kvm_manager.rs:64` (untouched file).
- `make test-windowing`: PASS — all suites green: unit tests 30 passed / 0 failed (incl. 7 new `window::tests::*`: `local_shortcut_fires_only_on_pressed`, `local_shortcut_blocked_while_kvm_active`, `local_shortcut_blocked_when_egui_wants_keyboard`, `cycle_next_wraps_around`, `cycle_prev_wraps_around`, `cycle_with_no_devices_is_none`, `cycle_single_device_stays_on_it`), integration_input 14, integration_monitor 5, integration_state 9, integration_window 9, doc-tests 1. Xvfb available in container; `native-test` fallback not needed.
