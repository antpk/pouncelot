# Story 12.7: Audit and Remove Orphaned frame_notify_receiver

## Story
**ID:** 12.7
**Key:** 12-7-audit-orphaned-frame-notify-receiver
**Title:** Audit and remove orphaned frame_notify_receiver — dead code cleanup
**Status:** ready-for-dev
**Priority:** P3 (Low urgency) — Dead code removal, no functional impact
**Estimated Effort:** Trivial (1–2h)
**Dependencies:** None

## Acceptance Criteria
- [ ] All references to `frame_notify_receiver` are identified and audited
- [ ] Code path confirmed to be dead/unreachable (not used by any active pipeline stage)
- [ ] Orphaned code is safely removed
- [ ] No functional regression — removing this code does not break any live behavior
- [ ] Build passes with no warnings about unused items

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
