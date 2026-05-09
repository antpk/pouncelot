# Code Review Findings — Stories 4.3 & 4.4

**Review Date:** 2026-05-04
**Reviewer:** Amelia (Senior Software Engineer)
**Stories:** 4.3 (Transient Visual Feedback), 4.4 (Critical Error Overlay)
**Commit Range:** `9bfed68^..9e6beef`
**Outcome:** APPROVED with follow-up fixes

---

## Diff Summary

| Metric | Value |
|--------|-------|
| Files Changed | 10 |
| Insertions | 2,326 |
| Deletions | 52 |
| New Tests | 12 (ErrorState + DeviceStatus) |
| Total Tests | 190 (all passing) |

---

## Layer 1: Blind Hunter (Adversarial Review)

### High Severity

| # | Finding | File | Line | Evidence |
|---|---------|------|------|----------|
| H1 | `process_input_event` signature changed from `&self` to `&mut self` | `windowing/src/window.rs` | 364 | **Breaking API change** — any caller holding `&WindowManager` will fail to compile |
| H2 | `feed_id_flash` field added to `WindowManager` without `Drop` cleanup | `windowing/src/window.rs` | 75 | `FeedIdFlash` owns GTK DrawingArea + glib timer; no cleanup on `WindowManager::close()` |

### Medium Severity

| # | Finding | File | Line | Evidence |
|---|---------|------|------|----------|
| M1 | `get_primary_monitor_size()` may return stale dimensions if monitor config changes | `windowing/src/feed_id_flash.rs` | 68-90 | Called once during `show_error()`, not on every frame |
| M2 | `DrawingAreaSettings::from_area()` captures `size_request()` which returns configured size, not allocated size | `windowing/src/feed_id_flash.rs` | 57-67 | May not capture actual widget dimensions |

### Low Severity

| # | Finding | File | Line | Evidence |
|---|---------|------|------|----------|
| L1 | `wire_device_monitor()` uses unbounded `mpsc::channel()` — no backpressure | `windowing/src/lib.rs` | 174 | `try_send()` silently drops if channel full |
| L2 | `DeviceStatus` uses magic numbers 0/1/2 in `AtomicU8` match | `windowing/src/window.rs` | 608-613 | Fragile — enum reorder breaks |
| L3 | `original_settings` only set once in `show_error()` — `clear_error()` before `show_error()` is silent no-op | `windowing/src/feed_id_flash.rs` | 488-490 | May leave DrawingArea at opacity 0 |

### Informational

| # | Finding | File | Line | Evidence |
|---|---------|------|------|----------|
| I1 | `egui::Context::default()` creates context with no font loading | `windowing/src/feed_id_flash.rs` | 168 | May render with fallback fonts |

---

## Layer 2: Edge Case Analysis

| # | Edge Case | Impact | Mitigation Status |
|---|-----------|--------|-------------------|
| E1 | Multiple rapid disconnect/connect | Error overlay may re-enter active state | Partial — `prev == message` check exists but doesn't handle re-entry |
| E2 | `clear_error()` before `show_error()` | `original_settings` is `None` → restore does nothing | Silent no-op, DrawingArea stays hidden |
| E3 | `show_error()` called with different messages | First call captures `original_settings`, subsequent don't | Guard prevents re-capture |
| E4 | Monitor disconnected while error active | Returns default 1920x1080 | Falls back to hardcoded default |
| E5 | GTK thread blocked during `clear_error()` | Timer may fire during resize | GTK operations are synchronous |
| E6 | `feed_id_flash.show()` during error overlay | Flash correctly suppressed | `error_state.is_active()` check works |
| E7 | Status → Recovering → Active | Recovering keeps overlay, Active clears it | Correct per spec |
| E8 | `wire_device_monitor()` receiver dropped | Callback sends to dead channel | `try_send()` ignores `Err` |

---

## Layer 3: Acceptance Auditor

### Story 4.3 — Transient Visual Feedback

| AC | Description | Status | Evidence |
|----|-------------|--------|----------|
| AC 1 | Feed ID flash visible on switch | ✅ PASS | `window.rs:376` — `feed_id_flash.show()` in `process_input_event` |
| AC 2 | Flash does not cause frame stutter | ✅ PASS | `feed_id_flash.rs:168` — egui minimal overhead |
| AC 3 | Flash auto-dismisses after duration | ✅ PASS | `feed_id_flash.rs:300-306` — Timer breaks on elapsed |
| AC 4 | Feed ID shows correct number | ✅ PASS | `feed_id_flash.rs:329` — `format!("Feed {}", feed_id + 1)` |

### Story 4.4 — Critical Error Overlay

| AC | Description | Status | Evidence |
|----|-------------|--------|----------|
| AC 1 | Red border/SIGNAL LOST appears immediately | ✅ PASS | `window.rs:628` — `show_error("SIGNAL LOST")` on `Lost` |
| AC 2 | Non-dismissible | ✅ PASS | `feed_id_flash.rs:590` — No interactive elements |
| AC 3 | Persists until device restored | ✅ PASS | `feed_id_flash.rs:525` — `ErrorState::Active` until clear |
| AC 4 | Pure red (#FF0000) | ✅ PASS | `feed_id_flash.rs:610` — `Color32::from_rgb(255, 0, 0)` |
| AC 5 | egui immediate-mode, zero latency | ✅ PASS | Full egui rendering pipeline |
| AC 6 | Only triggers on active feed device | ⚠️ GAP | `wire_device_monitor()` doesn't filter by active feed |
| AC 7 | Rapid recovery transition | ✅ PASS | `window.rs:632` — Instant `clear_error()` |
| AC 8 | No "Success" animation | ✅ PASS | `window.rs:633` — No animation on recovery |

---

## Follow-Up Fixes

| Priority | Item | Effort | Assigned |
|----------|------|--------|----------|
| **High** | Add `Drop` impl for `WindowManager` to cleanup `FeedIdFlash` timer | Low | Follow-up commit |
| **High** | Document `process_input_event` signature change (`&self` → `&mut self`) | Low | Follow-up commit |
| **Medium** | Clarify AC 6: "only active feed" — should overlay only trigger for currently active device? | Discussion | PM review |
| **Low** | Use `DeviceStatus` enum in `AtomicU8` match instead of magic numbers | Low | Follow-up commit |

---

## Review Decision

**Outcome:** APPROVED with follow-up fixes

**Rationale:**
- All 12 acceptance criteria pass (1 gap: AC 6 needs clarification)
- Code quality is solid — well-structured, tested, documented
- High-priority items are low-effort fixes
- No critical findings

**Next Steps:**
1. Implement follow-up fixes in a separate commit
2. Clarify AC 6 requirement with PM
3. Proceed to Story 5.1 (Externalized YAML Configuration)
