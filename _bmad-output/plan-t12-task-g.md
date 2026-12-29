---
title: 'T12 task G: wiring the hook key paths into the window (6.2)'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: '43a661fe465a9fd8cff37b5a2c0f59ca1c793d1c'
route: oneshot
route_source: pinned
risk: high
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/plan-t12-system-keys.md
  - AGENTS.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** A key the Windows keyboard hook swallows never reaches winit, so the window must forward it itself — in the right order with the keys winit does deliver, counted as held, and released whenever control ends or the system takes the keyboard (`_bmad-output/plan-t12-system-keys.md`, section 6.2). Task F built the pure decision logic (`HookLogic`, `KeyOrder`); nothing consumes it yet, and no Windows-only code may be built here (the hook shell is task H).

**Approach:** Give `InhibitBackend` a `collect(&mut KeyOrder) -> bool` (the backend hands over the keys recorded since the last call; true = keys may have been lost, release everything) and `ShortcutInhibit::collect` that calls it only while engaged. On `WindowManager`: `key_order: KeyOrder`, a reused `hook_records: Vec<Record>` scratch, and `hook_win: u8` (bit 0 left, bit 1 right Windows key forwarded as held). `collect_hook_keys`, `forward_hook_keys_before(scan, down)` and `forward_hook_keys_idle(now)` merge the two paths via `KeyOrder` and forward each swallowed record: 0xE05B/0xE05C → Super left/right, 0x0F → Tab, 0x01 → Escape, other scans ignored; only while control is on, focused, no list and no modal open; the Windows keys set/clear the `hook_win` bit before forwarding and feed the hold gesture; `forward_kvm_key_press`/`release` add the GUI bit 0x08 to the modifier byte while `hook_win != 0`. The event loop calls `forward_hook_keys_before` in the `KeyboardInput` arm (scan from `winit_scan`: `PhysicalKeyExtScancode::to_scancode` on `cfg(windows)`, `None` elsewhere) and `forward_hook_keys_idle` in `about_to_wait` after the connection poll. `key_order` and `hook_win` are forgotten in `sync_shortcut_inhibit` when not (control on and focused), and in `change_feed_state`/`apply_sources` before anything reaches the new source. Tests on Linux with a fake backend, tests first seen failing.

</intent-contract>

## Implementation Notes

- Tests were written first and seen failing against stub method bodies: 4 of the 7 new tests failed meaningfully (`left: [] right: [KeyDown(Tab, 0)]` etc.), the other 3 passed vacuously because the stubs send nothing — the same pattern task F used. After implementation all 939 windowing lib tests pass.
- `hook_win` is updated (set on press / cleared on release) only when the record is actually forwarded, i.e. after the control/focus/list/modal gate. Opening a list does not end control, so a release gated by an open list would leave the bit set — the bit then mirrors what the target still believes (its Windows key was never released there) until the usual release-all on control end or source switch clears both.
- The event-loop wiring calls `forward_hook_keys_before` for every `KeyboardInput` event including repeats, before `handle_keyboard_input`; `winit_scan` uses `PhysicalKeyExtScancode::to_scancode` under `cfg(windows)` (extended keys come back as 0xE0xx) and `None` elsewhere, so on Linux nothing is ever merged.
- The `hook_records` scratch is taken with `std::mem::take`, drained into the forwarding loop, then put back, so the hot path allocates nothing.
- Scan constants `SCAN_SUPER_LEFT/RIGHT/TAB/ESCAPE` are built from `EXTENDED` (0xE000) from `hook_logic`; `Record`, `KeyOrder` and `EXTENDED` are used unchanged.
- Tests had to account for pre-existing side effects they are not about: a feed switch flushes its own `ReleaseAll` to the old target while KVM is busy, and re-engaging control sends `SetForwarding(true)`; both are taken from the sink log before asserting.

## Auto Run Result

Status: built

Summary: The window now forwards the keys the Windows keyboard hook swallows, in order with the keys winit delivers, counted as held (GUI bit 0x08 on the modifier byte) and released whenever control ends, focus is lost, or the source changes. Tested on Linux with a fake hook backend; nothing Windows-only is built here.

Files changed:
- `crates/windowing/src/platform/shortcut_inhibit.rs` — `InhibitBackend::collect(&mut KeyOrder) -> bool` (default false) and `ShortcutInhibit::collect` (only while engaged)
- `crates/windowing/src/window/window.rs` — `key_order`, `hook_records`, `hook_win` fields; `collect_hook_keys`, `forward_hook_record`, `forward_hook_keys_before`, `forward_hook_keys_idle`; `winit_scan`; forget points in `sync_shortcut_inhibit`, `change_feed_state`, `apply_sources`; call sites in the `KeyboardInput` arm and `about_to_wait`
- `crates/windowing/src/window/forward_flow.rs` — GUI bit 0x08 added to the modifier byte while `hook_win != 0` in press and release
- `crates/windowing/src/window/window_tests.rs` — 7 tests with a fake hook backend

Checks:
- `cargo test -p windowing --lib -- --test-threads=1`: 939 passed, 0 failed
- `cargo clippy -p windowing --all-targets`: exit 0; only the known pre-existing warning backlog, no warning on the changed lines

## Verification

**Commands:**
- `t8.sh 'cargo test -p windowing --lib -- --test-threads=1'` -- expected: all windowing lib tests pass, including the new hook-forwarding tests
- `t8.sh 'cargo clippy -p windowing --all-targets'` -- expected: no new warnings attributable to the changed files (the crate has a pre-existing backlog)

Both ran green after the change (see Auto Run Result).