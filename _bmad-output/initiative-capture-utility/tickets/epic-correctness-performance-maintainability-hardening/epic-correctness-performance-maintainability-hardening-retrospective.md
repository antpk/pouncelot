---
epic: epic-correctness-performance-maintainability-hardening
created: "2026-05-24"
---

# Retrospective — Epic 12: Memory Safety & Performance Hardening

**Date:** 2026-05-21
**Status:** Complete
**Epic Retrospective Status:** done
**Stories:** 7 done, 1 abandoned | Total: 8 stories

---

## Epic Summary

Epic 12 was the project's first focused "memory safety" push — no new features, no UI changes. Instead, it targeted latent bugs that could cause crashes or data corruption under sustained operation:
- **Lock contention:** Double-locking in BufferPool (P1)
- **Undefined behavior:** Raw pointer UB in renderer on Wayland display switching (P1)
- **Panic cascades:** 26 `.unwrap()` calls in audio module risking mutex poisoning (P2)
- **Frame leaks:** `.take()`/`.replace()` losing frames on early returns (P1)
- **Code quality:** FPS throttling precision, duplicate config types, dead code removal

One story was abandoned due to a production failure during implementation.

---

## Per-Story Breakdown

| Story | Title | Priority | Outcome | Notes |
|-------|-------|----------|---------|-------|
| 12-0 | Eliminate double-locking in BufferPool | P1 | Done | Combined two-lock scope into one; supports sub-15ms claim |
| 12-1 | Replace raw pointers in renderer with safe alternatives | P1 | Done | Eliminated UB on Wayland display switching / device lost+recreate |
| 12-2 | Consolidate audio module error handling | P2 | Done | 26 unwraps → 0 in production; `catch_unwind` guard added |
| 12-3 | Fix FrameConverter panic leak (recover .take()/replace pattern) | P1 | Done | `FrameGuard` RAII ensures frame restore on any exit path |
| 12-4 | Implement frame dedup prevention | P2 | **ABANDONED** | Hash-based dedup broke static video scenes and MJPEG fallback |
| 12-5 | Fix FPS throttling imprecision | Low (optional) | Done | Reduced frame pacing variance to <1ms at target framerate |
| 12-6 | Consolidate duplicate config types | P3 (low) | Done* | *Agent completed but forgot to update story file status to "done" |
| 12-7 | Audit and remove orphaned frame_notify_receiver | P3 (low) | Done* | *Same issue — implemented but file not updated |

---

## What Went Well

1. **Double-locking fix (12-0)** directly supports the sub-15ms latency claim — shows dependency tracking between epic 11 benchmark infra and this optimization
2. **Raw pointer UB elimination (12-1)** was critical — `*mut wgpu::Texture` + `Box::from_raw()` on Wayland device switch was undefined behavior waiting to crash
3. **Audio error consolidation (12-2)** went from 26 unwraps to 0 in production code — prevents the "one audio panic kills everything" cascade
4. **FrameGuard self-heal pattern (12-3)** ensures converter recovers after a panic by reallocating frames on next call — no manual intervention needed
5. **Conditional planning worked** — Story 12-5 correctly notes: "only implement after 12-0 proves contention"

---

## What Failed / Key Learnings

### Story 12-4: Hash-Based Frame Dedup — ABANDONED

**What happened:** Frame dedup was implemented to skip duplicate frames from FFmpeg decoder. But the hash-based comparison **incorrectly filtered legitimate frames in NV12 static scenes** (camera pointing at a still image) and broke the **MJPEG raw-YUV fallback path**. The result: video froze entirely.

**Root cause:** Hash-based dedup assumes every frame should be unique. But video naturally contains static periods where consecutive frames are identical by design. The algorithm had no exclusion for resolution-stable scenes.

**Value of this failure:** This is actionable knowledge. Future optimization work that considers frame dedup will now know: **hash-based dedup breaks static video scenes.** Consider PTS (timestamp) based comparison instead, which preserves frames with different timestamps even if pixel data is identical.

### Status Tracking Mismatch (12-6, 12-7)

Stories 12-6 and 12-7 have status "ready-for-dev" in the story files but are marked "done" in sprint-status.yaml. The agent completed the work but didn't update its own file's status field after implementation. This is a process gap — implementation is not fully done until metadata is updated.

---

## Cross-Epic Patterns: What's Repeated Across All 12 Epics

| Pattern | Epics Affected | Risk Level |
|---------|---------------|------------|
| **Open ACs without follow-up stories** | Epic 11 (11-0), Epic 12 (multiple) | HIGH — deferred work disappears |
| **Story files not updated post-implementation** | Epic 12 (12-6, 12-7) | MEDIUM — creates status confusion |
| **Long-tail technical debt** | Epic 4 → 12 (raw pointer UB, 8 epics) | HIGH — bugs outlive their epic |
| **Hardware diversity drives architecture** | Epics 2, 3, 9, 10+ | LOW — expected and managed |

---

## Rules Derived from Epic 12

| Rule | Rationale |
|------|-----------|
| **Story completion requires updating BOTH sprint-status.yaml AND the story file status field** | Stories 12-6/12-7 were implemented but file status not updated. Status drift creates confusion about what's actually done vs. ready for work. |
| **Document failed optimization attempts as known constraints** | Story 12-4 abandoned due to hash-based dedup breaking static scenes. This failure produced valuable knowledge that should be captured before the team repeats it. |

---

## Known Constraints for Future Work (from Epic 12)

| Constraint | Source | Implication |
|-----------|--------|-------------|
| **Hash-based frame dedup breaks static video scenes** | Story 12-4 (abandoned) | Use PTS/timestamp comparison instead; frames with different timestamps should be kept even if pixel data is identical |
| **MJPEG raw-YUV fallback path cannot use pixel-level comparison** | Story 12-4 (abandoned) | MJPEG decoded frames may produce identical YUV for valid repeated encoding — dedup must account for this |
| **BufferPool double-lock scope is the correct pattern** | Story 12-0 | Any future lock acquisitions on BufferPool should use single combined lock scope |

---

*This retrospective covers Epic 12 (most recent). All 12 epics now have retrospective records.*
