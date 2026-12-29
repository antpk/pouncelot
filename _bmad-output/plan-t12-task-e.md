---
title: "Task E: Small findings in window.rs"
type: bugfix
ticket: ""
created: 2026-12-29
status: built
baseline_revision: ec5222e
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: "_bmad-output/plan-t12-system-keys.md Small findings table rows 1-3"
warnings: []
deferred: []
---

## Problem

Three small findings in `window.rs` and `window_tests.rs`:

1. **Control can start behind an open list**: The triple-Ctrl gesture gate doesn't check `list_open()` before starting control. The `sync_pointer_to_control` function only checks if settings are open, not if a list is open.

2. **Pointer captured while window has no focus**: `capture_pointer` doesn't check focus state, so pointer can be captured even when window is unfocused. When focus returns, the grab isn't re-established.

3. **System pointer shows at screen edge while controlling**: `apply_cursor_visibility` only returns early on Windows when control is on, but this should apply on all systems. The decision logic is tangled with winit calls.

## Approach

Fix each finding with a failing test first, then the fix. All tests use existing patterns (direct method calls, helper functions like `wm_two_targets_control_on_first`, `wm_two_targets_kvm_named`).

**Item 1**: Add `list_open()` check to `triple_ctrl_press` when starting control, and to `sync_pointer_to_control` when checking settings state.

**Item 2**: Gate `capture_pointer` on focus state. In `set_focused(true)`, when control is on and settings closed, call `capture_pointer()` again to re-grab. Update existing tests to set focus before expecting capture.

**Item 3**: Extract decision logic into `cursor_visibility_decision() -> Option<bool>` (None while control on, else `Some(cursor_visible)`). `apply_cursor_visibility` uses this method and applies early return on all systems.

## Implementation Notes

- Item 1: `triple_ctrl_press` at window.rs:1826 — after checking `resume_until` and `can_control`, check `list_open()` before starting. `sync_pointer_to_control` at window.rs:1743 — change `if self.settings_panel.is_open()` to `if self.settings_panel.is_open() || self.list_open()`.
- Item 2: `capture_pointer` at window.rs:1712 — add `if !self.focused { return; }` at start. `set_focused` at window.rs:1112 — when `focused==true`, check `kvm_active_state() && !settings_panel.is_open()`, then call `capture_pointer()`. Update `wm_two_targets_control_on_first` and `wm_two_targets_kvm_named` to set focus before control transitions.
- Item 3: New method `cursor_visibility_decision(&self) -> Option<bool>` returns `None` if `kvm_active_state()`, else `Some(self.cursor_visible)`. `apply_cursor_visibility` calls this, returns early if `None`, else applies the value. Remove `#[cfg(windows)]` gate on the early return.

## Plan Change Log

| Date | Change | Reason |
|------|--------|--------|
| 2026-12-29 | Initial plan | Task E dispatch |

## Review Triage Log

No review required (route: oneshot, review: none).

## Verification

- `cargo test -p windowing --lib -- --test-threads=1` — all tests pass
- `cargo clippy -p windowing --all-targets` — no new warnings
- Manual inspection: each fix is localized, no production code changes beyond the identified methods, tests use existing patterns and helpers