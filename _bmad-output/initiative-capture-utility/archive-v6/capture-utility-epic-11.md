# Epic 11: Reliability & Usability — Critical Fixes (Review-Driven)

## Metadata

| Field | Value |
|-------|-------|
| **Status** | Complete — All Stories Delivered |
| **Review Date** | 2026-07-04 |
| **Review Groups** | A, B, C (13 stories reviewed) |
| **Retrospective** | Completed (`epic-11-retrospective.md`) |
| **Last Verified** | 2026-07-04 by subagent review pass |
| **Review Files** | `review-story-11-group-a.md`, `review-story-11-group-b.md`, `review-story-11-group-c.md` |

## Goal
Fix critical bugs and usability gaps uncovered by the May 2026 roundtable code review that block first-run usability, visual feedback, and production readiness.

## Background
A five-agent roundtable review (Mary — Business Analyst, Winston — System Architect, Amelia — Senior Engineer, Sally — UX Designer, John — Product Manager) identified 13 actionable items spanning P0 (blockers), P1 (high-impact), and P2 (medium-impact). This epic consolidates all findings into a single execution plan.

**Product readiness assessment (pre-review):** The pipeline works in mock mode, BMAD process produced high-quality artifacts, performance baseline validates sub-15ms capture claim.

**Key blocker:** The entire OSD system computes egui output and tessellates shapes but never converts them to GPU commands (`egui_wgpu::Renderer::render()` is never called). This means: zero visual feedback on feed switches, no error overlays, no telemetry display, no startup confirmation. The user sees video but has no idea which feed is active, whether switching worked, or if the system is healthy.

**Second blocker:** First-run UX is silent exit when config is missing — no scaffolding, no discovery, no guidance. Users see nothing and have no way to proceed.

**Third blocker:** No Escape key or quit mechanism — users are trapped in the decorationless window with only Ctrl+C from an invisible terminal.

These three issues alone block internal alpha testing. The remaining stories in this epic address reliability, documentation, CI, and competitive positioning for beta readiness.

## AV Sync Note
PRD FR[AV] required ±10ms audio-video sync drift correction. After hands-on use, this is confirmed unnecessary — audio and video are both presented as quickly as received, which is the desired behavior for a low-latency monitoring tool. No AVSync implementation is needed.

## Stories

| ID | Story | Priority | Effort | Dependencies |
|----|-------|----------|--------|--------------|
| 11.0 | Fix OSD Rendering — egui shapes never submitted to GPU | P0 | Low (2-4h) | None |
| 11.1 | Add Graceful Exit Mechanism (Escape + double-tap Q) | P0 | Trivial (1-2h) | None |
| 11.2 | Config Scaffolding on First Run | P0 | Trivial (1-2h) | None |
| 11.3 | Add --list-devices CLI Flag | P0 | Low (2-3h) | 11.2 |
| 11.4 | Complete Telemetry Implementation (PRD FR14) | P1 | Low-Med (3-5h) | None |
| 11.5 | Add CI Testing Pipeline (test + clippy + fmt) | P1 | Low (2-3h) | None |
| 11.6 | Fix Benchmark Infrastructure — Measure Real Throughput | P1 | Medium (4-8h) | None |
| 11.7 | Fix V4L2 G_CTRL IOCTL Number (Wrong Bitmask) | P1 | Trivial (1-2h) | None |
| 11.8 | Fix FrameConverter Panic Leak (.take()/.replace() pattern) | P1 | Low-Med (2-4h) | None |
| 11.9 | Update Documentation — Config Schema, Keyboard, Known Issues | P1 | Low (2-4h) | None |
| 11.10 | Create Hardware Compatibility Matrix | P2 | Low (2-3h) | None |
| 11.11 | Add Crash Recovery for Unattended Operation | P2 | Trivial (1-2h) | None |
| 11.12 | Competitive Analysis — Project X vs OBS | P2 | Medium (4-8h) | 11.6 (needs real benchmark data) |

## Execution Order

```
Sprint 1: Internal Alpha (all must ship together)
├── 11.0 Fix OSD rendering [biggest single-impact fix]
├── 11.1 Escape + Q quit [user no longer trapped]
├── 11.2 Config scaffolding [first-run works]
└── 11.3 --list-devices CLI [discover hardware without external tools]

Sprint 2: Production Baseline
├── 11.4 Wire telemetry (FR14) [diagnostic capability]
├── 11.5 CI testing pipeline [regression protection]
├── 11.6 Fix benchmark infrastructure [prove the latency claim]
└── 11.7 Fix V4L2 ioctl number [device controls work correctly]

Sprint 3: Reliability & Docs Hardening
├── 11.8 Fix FrameConverter panic leak [no memory leak under stress]
├── 11.9 Update documentation [docs match reality]
└── 11.10 Create device compatibility matrix [user trust in hardware support]

Sprint 4: Beta Readiness
├── 11.11 Add crash recovery (systemd service) [unattended operation viable]
└── 11.12 Competitive analysis [positioning validated against OBS]
```

## Sprint 1 Gate: Internal Alpha

After Sprint 1 (stories 11.0-11.3), a user should be able to:
1. Install the AppImage or build from container
2. Run once → get a `config.yaml` with sample entries
3. Discover their V4L2 devices via `--list-devices`
4. Edit config with real device paths, re-run
5. See video from configured feed
6. Switch feeds with numeric keys and **see the OSD confirm the switch**
7. Exit cleanly with Escape or double-tap Q

If any of these steps fail, we are not at alpha.

## Sprint 3 Gate: Beta Readiness

After Sprint 2, we need:
- Telemetry data flowing to stdout (FR14)
- CI running tests on every PR
- Real benchmark data proving (or disproving) the sub-15ms claim
- All V4L2 device controls working correctly

After Sprint 3, we additionally need:
- No memory leaks under sustained operation
- Documentation matching actual code behavior
- At least one userable hardware compatibility record

After Sprint 4, beta readiness requires:
- Crash recovery for unattended monitoring
- Competitive analysis validating differentiation vs OBS
- 5+ hours of continuous unattended testing without crashes
- All P0 and P1 stories marked complete in sprint plan

## Notes

### What This Epic Does NOT Cover
- **Double-locking in BufferPool** (Winston's finding) — this is a latency concern that should be addressed after telemetry proves the 15ms claim. If benchmarks show spikes, elevate to P1.
- **Raw pointer UB in Renderer** (`*mut wgpu::Texture`) — unsoundness risk but may not cause observable failures. Defer until the renderer's correctness is verified (after Story 11.0).
- **AV Sync drift correction** — confirmed unnecessary based on real-world use. Audio and video are both presented immediately, which is the desired behavior.
- **Type duplication across crates** — maintenance concern but not user-facing. Defer until refactoring sprint.
- **BEHAVIOR CHANGE: `--list-devices` should NOT auto-open config file** — it's discovery-only; user still edits config manually and re-runs.

### Refinement Prompts for Story Pickup
These items need refinement when the story is actively picked up:
- **Story 11.4 (Telemetry):** Should telemetry also write to a persistent file? Interval should be hardcoded (10s) or config-driven? Should we use frame IDs instead of index alignment?
- **Story 11.6 (Benchmark):** Should benchmark support headless mode for CI without hardware? What output formats are needed (JSON for automation, table for humans)?
- **Story 11.8 (Frame Leaks):** catch_unwind vs RAII guard — which approach is more maintainable in this codebase's style?
- **Story 11.11 (Crash Recovery):** Internal watchdog vs systemd service-only? Decision depends on target deployment model (single-user desktop vs multi-machine).
- **Story 11.12 (Competitive Analysis):** Which specific OBS features to compare against? Benchmark methodology decisions (same hardware, same source, same resolution?).
