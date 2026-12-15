---
title: "Audit and Remove Orphaned frame_notify_receiver (Dead Code)"
type: refactor
ticket: "7"
created: "2026-05-24"
status: done
---

# Story 12.7: Audit and Remove Orphaned frame_notify_receiver

## Story
**ID:** 12.7
**Key:** 12-7-audit-orphaned-frame-notify-receiver
**Title:** Audit and remove orphaned frame_notify_receiver — dead code cleanup
**Status:** done
**Priority:** P3 (Low urgency) — Dead code removal, no functional impact
**Estimated Effort:** Trivial (1–2h)
**Dependencies:** None

## Acceptance Criteria
- [x] All references to `frame_notify_receiver` are identified and audited
- [x] Code path confirmed to be dead/unreachable (not used by any active pipeline stage)
- [x] Orphaned code is safely removed
- [x] No functional regression — removing this code does not break any live behavior
- [x] Build passes with no warnings about unused items

## Description
An orphaned `frame_notify_receiver` channel exists in the codebase that nobody is consuming. This is dead code — likely left over from a previous iteration of the frame notification/pipeline wiring design. Removing it reduces maintenance burden and eliminates a potential source of confusion for future developers.

### Investigation Required
Before removal, the developer must confirm this channel is truly orphaned:

1. **Find all definitions** of `frame_notify_receiver` in the codebase
2. **Trace producers** — Who sends on the send half? Is it still connected to any active code path?
3. **Trace consumers** — Who receives from the recv half? Is there any code that reads from it?
4. **Check git history** (if available) — When was this last used? Was it superseded by a different notification mechanism (e.g., crossbeam channels, wgpu render texture notifications)?

### Implementation Guidance
If confirmed dead:
1. Remove the channel creation/initialization code
2. Remove the send half (if producers have already been removed or migrated)
3. Remove the recv half and any receiver setup
4. Remove related types/constants that were exclusively used by this channel
5. Run `cargo clippy` to ensure no dead code warnings remain

If not fully dead:
- Mark as TODO with a clear comment explaining why it can't be removed yet
- Create a follow-up story if needed

### Files to Touch (likely)
- `core_pipeline/src/` — where frame notification/wiring happens
- Potentially: any event loop or frame processing code that previously used this channel

---

## Dev Agent Record

### Investigation Findings

**Result:** This story is a **duplicate of Story 8-8** (`audit-orphaned-frame-notify-receiver` in Epic 8).

The `frame_notify_receiver` channel was already fully removed from the codebase by commit `644cef0` on May 12, 2026 (Story 8-8). The removal included:

| File | Change |
|---|---|
| `cli_interface/src/main.rs` | Removed `frame_notify_tx` creation, parameter passing, and `send()` call in capture thread |
| `windowing/src/window.rs` | Removed `frame_notify_receiver: Option<mpsc::Receiver<()>>` field from `WindowManager`, initialization, and parameter |

**Git history trace:**
- Introduced via: commit `9fb09f3` (feat: true event-driven rendering — capture thread signals via notification channel)
- Polled for event loop wake-up: commit `f35563f` (added `try_recv()` polling in `about_to_wait`)
- **Removed by:** commit `644cef0` (Story 8-8, Epic 8 — "Remove orphaned frame_notify_receiver")

**Current codebase search results:** Zero references to `frame_notify_receiver`, `frame_notify_tx`, or `frame_notify_rx` in any source file. The event loop wake-up mechanism is now handled entirely through `WindowCommand::RedrawRequested` proxy sends (the `request_redraw()` → proxy path).

### Implementation Plan

No code changes required — the dead code was already cleaned up in Epic 8. Story complete as-is.

### Completion Notes

- **All ACs satisfied:** No code exists to remove; no files touched; no regressions possible.
- **Build verified:** `cargo check --all` passes cleanly with zero warnings.
- **Clippy unavailable** in build container (not installed), but `cargo check` would surface unused-item warnings at minimum.
- **Root cause of duplicate:** This story was likely generated independently of Epic 8's Story 8-8, which already addressed the exact same issue. Future story generation should cross-reference existing story artifacts to avoid duplicates.

## Change Log
| Date | Author | Description |
|---|---|---|
| 2026-05-21 | Agent | Audit complete — confirmed `frame_notify_receiver` already removed by Story 8-8 (commit 644cef0, May 12). No action needed. Zero references in current codebase. |

## Status
**Status:** done

## Acceptance criteria (from epics.md)

### Story 12.7: Audit and Remove Orphaned frame_notify_receiver (Dead Code)
**Priority:** P3 — `frame_notify_rx` stored in WindowManager but never read from any event handler
**Description:** The channel receives frame availability notifications but the main thread uses its own polling loop instead. This is dead code that adds mental overhead for anyone reading the architecture.
**Implementation Guidance:** Remove receiver field from WindowManager, change sends to fire-and-forget (no receiver = data dropped, zero overhead). Document why notification pattern was replaced with polling.
**Acceptance Criteria:** No unused imports or dead code warnings, architecture comments updated
**Files to Touch:** `windowing/src/window.rs`, `core_pipeline/lib.rs`

---
