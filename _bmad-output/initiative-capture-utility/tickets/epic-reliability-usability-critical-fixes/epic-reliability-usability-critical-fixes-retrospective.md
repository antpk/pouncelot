---
epic: epic-reliability-usability-critical-fixes
created: "2026-05-24"
---

# Retrospective — Epic 11: Production Readiness Push

**Date:** 2026-05-21
**Status:** Complete
**Epic Retrospective Status:** done
**Stories:** 13 | All stories marked done | 0 abandoned (vs. Epic 12 which had 1 abandoned)

---

## Epic Summary

Epic 11 was the project's first deliberate "production readiness" push. Rather than delivering new features, it focused on:
- **Reliability:** Crash recovery, panic leak fixes
- **Observability:** Telemetry wiring, benchmark infrastructure
- **Quality gates:** CI pipeline (fmt, clippy, test)
- **Hardware compatibility:** IOCTL fixes, hardware matrix, V4L2 control class fix
- **User experience:** OSD rendering, documentation
- **Strategic awareness:** Competitive analysis vs. OBS

The result: 13 stories spanning every subsystem, all pointing at the same goal — "can this run in the real world, unattended, with confidence?"

---

## Per-Story Breakdown (Condensed)

| Story | Title | Effort Estimate | What Worked | What Didn't / Risks |
|-------|-------|----------------|-------------|---------------------|
| 11-0 | Fix OSD Rendering (P0) | Low (2–4h) | Pipeline-level fix: egui shapes now submitted to GPU | Device disconnect detection still BLOCKED — stale symlinks persist. Open ACs not followed up. |
| 11-1 | Graceful Exit Mechanism | Small | SIGTERM handling added | — |
| 11-2 | Config Scaffolding on First Run | Small | First-run UX established | — |
| 11-3 | List Devices CLI Flag | Small | `project-x --list-devices` works | — |
| 11-4 | Complete Telemetry | Low–Medium | Real latency measurement wired in | Complex story (15K file) — telemetry overhead kept <10µs/frame |
| 11-5 | Add CI Testing Pipeline | Low (2–3h) | fmt/clippy/test on every PR; `make ci-local` mirrors CI | — |
| 11-6 | Fix Benchmark Infrastructure | Medium (4–8h) | Replaced meaningless `sleep()` benchmarks with real pipeline measurement | Headless mode (`PROJECT_X_MOCK=1`) added for CI friendliness |
| 11-7 | Fix V4L2 IOCTL Class Bug | Trivial (1–2h) | Brightness/contrast/hue controls work on user-class devices | Embarrassing — broken for all standard capture cards before this fix |
| 11-8 | Fix FrameConverter Panic Leak | Low–Medium (2–4h) | `FrameGuard` RAII pattern ensures frames restored on early return | Critical fix: MJPEG decode failures and V4L2 errors no longer cause silent frame loss |
| 11-9 | Update Documentation | Small | Docs updated to reflect new system state | — |
| 11-10 | Hardware Compatibility Matrix | Small | Known-device list documented | — |
| 11-11 | Crash Recovery (Unattended) | Trivial (1–2h) | systemd supervisor integration with backoff/restart | External approach chosen over internal watchdog (Linux best practice) |
| 11-12 | Competitive Analysis vs. OBS | Medium (4–8h) | Positioning validated against OBS; roadmap gaps identified | Dependent on real benchmark data from 11-6 |

---

## What Went Well

1. **CI pipeline addition (11-5)** was a major quality gate improvement — fmt, clippy (`--all-targets --all-features -- -D warnings`), and test run on every PR
2. **Benchmark infrastructure (11-6)** fixed a fundamental problem: old benchmarks measured `sleep()` delays, not real performance. New benchmarks measure actual pipeline throughput
3. **FrameConverter panic leak fix (11-8)** — elegant RAII pattern with `FrameGuard`, no regression in happy path
4. **Crash recovery for unattended operation (11-11)** — production readiness step, systemd approach aligns with Linux best practices
5. **Dependencies tracked correctly** — 11-12 explicitly depends on 11-6's benchmark data

---

## Challenges & Risks

### Story 11-0: The P0 that wasn't fully closed
The root cause (egui shapes not submitted to GPU) was fixed, but **device disconnect detection remains blocked**:
- Stale `/dev/v4l/by-id/` symlinks persist after USB disconnect
- Attempted fix using `libc` for `ENXIO` checking didn't fully work
- Error overlay render depends on this being fixed

**Risk:** Users who unplug their capture card see no error feedback — the system silently shows stale video.

### Open ACs Without Follow-Up
Story 11-0 has multiple unchecked acceptance criteria:
- "Error overlay renders correctly" — BLOCKED
- "Telemetry OSD renders correctly" — requires data wiring (separate story needed)
- "No GPU commands are dropped" — not verified
- "All existing tests pass" — not confirmed

These were deferred without creating follow-up stories, leaving no trace of the open work.

### Story Size Imbalance
Epic 11 had 13 stories with very different complexity:
- Trivial (1-2h): 11-7, 11-11
- Small (4-6K files): 11-1 through 11-3, 11-9 through 11-10
- Medium-High (12-15K files): 11-4, 11-5, 11-6, 11-8

Most stories were genuinely small — which is beneficial for AI agent context windows. But having 13 of them made the epic feel bloated.

---

## Lessons Learned

1. **"Production readiness" is a valid epic theme** — but it naturally produces many small, cross-cutting stories
2. **When ACs can't be closed mid-story, create a follow-up story immediately** — don't leave them open without a ticket
3. **Small stories are beneficial for AI agents** — they limit context window size and reduce the chance of missing acceptance criteria
4. **V4L2 IOCTL class bug was embarrassingly simple** — once found, the fix was trivial. But it affected ALL standard capture cards for weeks before anyone noticed

---

## Rules Derived from Epic 11

| Rule | Rationale |
|------|-----------|
| **Prefer small, focused story files over large batched stories** | AI agents process smaller context windows more reliably; prevents acceptance criteria from being missed. Group by theme, not by size. |
| **Open ACs auto-generate follow-up stories** | Story 11-0 had deferred work with no follow-up created. When work can't be closed in-story, a new story should be created immediately as part of the same workflow step. |
| **Cross-cutting epics should have a defined scope boundary** | Epic 11 was 13 stories — valid for its theme, but the breadth made it hard to track progress. Future production-readiness epics should define what "ready" means upfront so completion is measurable. |

---

*This retrospective covers Epic 11. Next: Epic 12 (most recent).*
