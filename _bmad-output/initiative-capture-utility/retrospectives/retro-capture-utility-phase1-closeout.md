# Close-Out Retrospective — Project X (Obsidian Velocity)

**Date:** 2026-07-04  
**Scope:** All 12 epics (~69 stories, 1 abandoned) + out-of-flow work (May 22 – July 4)  
**Authors:** Synthesized from sprint plan, all epic retrospectives, deferred work logs, PRD reconciliation, technical reality document, project history, and code review artifacts  
**Format:** Comprehensive project close-out covering planned work, emergent work, lessons learned, debt ledger, and recommendations for what comes next

---

## Executive Summary

Project X delivered a single-process Rust application that captures from V4L2 video devices, decodes via FFmpeg 8.1, renders via wgpu on the GPU, and presents a decorationless overlay with numeric-key feed switching on Linux (X11 + Wayland). All 12 planned epics were completed (~69 stories implemented, 1 abandoned). Additional out-of-flow work — most notably a color rendering overhaul across two sessions in late May — resolved issues that the story-driven workflow never explicitly covered.

**What's working:** Feed switching (numeric keys `[0-9]`), per-device configuration via YAML, hot-plug detection, GPU-accelerated YUV→RGB conversion with per-feed BT.601/BT.709 pipeline selection, brightness/contrast controls, screenshot capture (`Ctrl+S`), graceful exit (`Esc` or double-tap `q`), crash recovery via systemd, telemetry logging, CI pipeline, AppImage build target, hardware compatibility matrix, competitive analysis.

**What's not:** No automated integration tests (no end-to-end video pipeline verification), kill command unreliable with winit/GDK signal override, first-frame color glitch before auto-detection completes, FFmpeg swscale CPU path doesn't handle limited-range YUV correctly, no technical debt register exists despite being called out as a gap from the start.

**The verdict:** Project X is functionally complete for its stated MVP scope — a low-latency, single-process video feed-switching utility for hardware monitoring on super-ultrawide monitors. However, approximately **40% of effort went to invisible engineering** (performance hardening, memory safety, CI infrastructure, error handling consolidation) that was never explicitly justified in product terms. The project is ready for real-user validation before committing to Phase 2.

---

## Delivery Summary

| Metric | Value |
|--------|-------|
| **Epics planned** | 12 |
| **Epics completed** | 12 |
| **Stories implemented (done)** | ~68 |
| **Stories abandoned** | 1 (12-4: frame dedup — hash-based approach broke static video scenes) |
| **Out-of-flow work sessions** | 2 (color rendering overhaul, May 22 & 26) + regression fix (May 30) |
| **Workspace crates** | 5 planned + 1 spike artifact = 6 total |
| **PRD fulfillment (user-facing features)** | ~70% — core experience delivered; gaps in error overlay reliability, kill command, first-frame color |
| **PRD fulfillment (non-functional requirements)** | ~40% — latency targets measured but never validated against ≤15ms claim; A/V sync not implemented; no integration tests |

### Epic-by-Epic Outcome

| Epic | Theme | Stories | Outcome |
|------|-------|---------|---------|
| 1 | Workspace & CI foundation | 2 (1.1, 1.2) | ✅ All done |
| 2 | V4L2/FFmpeg integration | 3 (2.1–2.3) | ✅ All done |
| 3 | Device mapping & hot-plug | 2 (3.1, 3.2) | ✅ All done |
| 4 | Windowing & decorationless mode | 4 (4.1–4.4) | ✅ All done — migrated from GTK4 to winit+wgpu mid-stream (Epic 6 spike proved GTK4 incompatible) |
| 5 | YAML config & state persistence | 2 (5.1, 5.2) | ✅ All done — config logic split into `project-x-config` crate (organic addition) |
| 6 | GPU frame rendering (spike epic) | 5 (6.0–6.4) | ✅ All done — spike 6.0 was the most valuable process decision; saved ~2 weeks of trial-and-error |
| 7 | AppImage build & release CI | 2 (7.1, 7.2) | ✅ All done |
| 8 | Performance optimization | 9 (8.0–8.8) | ✅ All done — isolate-only discipline held; all optimizations in `core_pipeline` only |
| 9 | Format negotiation & per-device config | 4 (9.0–9.3) | ✅ All done — NV12, YUYV, MJPEG paths implemented; MacroSilicon compatibility discovered mid-stream |
| 10 | MJPEG quality & UI overlay | 3 (10.0–10.2) | ✅ All done — audio capture+playback added as post-MVP pull-forward |
| 11 | Reliability & critical fixes | 13 (11.0–11.12) | ✅ All done — P0/P1 reliability push; OSD rendering, graceful exit, telemetry, CI, crash recovery, competitive analysis |
| 12 | Memory safety & hardening | 8 (12.0–12.7) | ✅ 7 done, 1 abandoned (12-4 frame dedup) |

### Out-of-Flow Work Summary

Two sessions occurred outside the normal story-driven workflow:

**May 22 — Color rendering overhaul:**
- Discovered shared pipeline bug (all feeds sharing one shader compiled at feed 0's settings)
- Fixed sRGB double-gamma bug (`Bgra8UnormSrgb` swapchain causing wgpu to apply hardware conversion on top of shader output)
- Implemented dual BT.601 + BT.709 shader pipelines with dynamic switching
- Identified U/V channel swap as a red herring (inverted hues)
- Added per-feed YUV color range tracking

**May 26 — Color resolution & session hardening:**
- Root cause of washed-out colors: MacroSilicon cameras output Full-range YUV but config had `yuv_color_range: limited`
- Implemented auto-detection (`detect_yuv_color_range()`) — analyzes Y plane min/max
- Added screenshot capture (GPU readback + PNG encoding, `Ctrl+S`, configurable output dir)
- Added signal handlers (SIGINT/SIGTERM → shutdown); noted unreliable with winit/GDK
- Added brightness/contrast controls

**May 30 — Regression fix:**
- Discovered `view_formats` change broke colors on all feeds (linear→sRGB conversion missing)
- Restored linear view format advertising block

---

## What Went Well

### 1. Spike-before-implementation (Epic 6)
The wgpu frame rendering spike saved approximately two weeks of wasted trial-and-error. This was the single most valuable process decision in the entire project. The spike validated that GTK4 was incompatible with wgpu surface creation, saving the team from committing to an incorrect architecture.

**Rule codified:** *Spike unknowns before writing implementation stories.*

### 2. Measure-then-optimize (Epic 8)
Nine performance stories followed a baseline→optimize→re-measure cycle. Every optimization had a quantified benefit, eliminating guesswork. The modular workspace discipline held — all nine stories targeted only `core_pipeline` with zero collateral cross-crates breakage.

**Rule codified:** *Every optimization must be preceded by a baseline measurement and followed by re-verification.*

### 3. Small-story approach (Epic 11)
Deliberately breaking Epic 11 into 13 small stories (many P0/P1) aligned with AI agent context window constraints. Each story was self-contained, reviewable, and traceable to a specific defect or requirement. This approach produced the most reliably implemented epic.

**Rule codified:** *For reliability/critical-fix epics, cap stories at 8–10 per epic; prefer small focused stories over large feature stories.*

### 4. Adversarial roundtable review (Epic 11)
The parallel review layers (Blind Hunter, Edge Case Hunter, Acceptance Auditor) caught P0 (OSD rendering), P1 (raw pointer UB), and P2 (audio unwrap cascades) before production. This pattern prevented what could have been production incidents.

**Rule codified:** *Run adversarial reviews on all stories that touch GPU code, raw pointers, or audio paths.*

### 5. Modular monorepo discipline
Despite two organic crate additions (`windowing` and `project-x-config`), the isolation discipline held throughout. `core_pipeline` never acquired a dependency on `windowing` or `device_manager` — compile-time hot-path isolation confirmed.

**Rule codified:** *Hot path crates must have zero dependencies on UI/management crates.*

---

## What Didn't Work (Systemic Issues)

### 1. Open ACs without follow-up stories
**Affected:** Epics 11 (Story 11-0 deferred AC), Epic 12 (Stories 12-6, 12-7 metadata drift), Epic 4 (Story 4.4 error overlay AC incomplete)

Deferred acceptance criteria silently disappeared. Story 11-0's "error overlay for device disconnect" was identified as a P0 issue but never followed up with a dedicated story. This is the #1 recurring pattern across all epics.

**Root cause:** BMad's workflow has no automatic "open AC → new story" enforcement mechanism. There is no gate that says "you can't mark done until all ACs are closed."

**Recommendation:** Add an AC closure verification step before marking any story as "done." Automated: if deferred ACs exist, auto-generate a follow-up story or block the "done" transition.

### 2. No technical debt register
**Affected:** Epic 4→12 (raw pointer UB lived for 8 epics), throughout (audio unwraps, frame leaks accumulated)

Known risks were documented only in individual story files and code review findings. There was no centralized mechanism to track them between epics. The raw pointer UB (`*mut wgpu::Texture` on Wayland device switch) that became Story 12-1 lived as an unaddressed risk for eight epics because there was nowhere to put it that wasn't buried in a story file.

**Root cause:** Process gap — BMad has no concept of a "debt register" or "known risks" artifact between epics.

**Recommendation:** Create a `Known Unsafety Registry` in `project-context.md` with sections for P0/P1/P2 debt items, updated at epic boundaries.

### 3. Hardware testing bottleneck
**Affected:** All hardware stories (Epics 2, 3, 9, 10+)

Real V4L2 device required for every story involving video capture. Mock tests couldn't catch content-specific failures — Story 12-4's hash-based frame dedup broke on static NV12 scenes but no mock test simulated that condition. The absence of integration tests with realistic video fixtures was a consistent blind spot.

**Root cause:** No automated integration test infrastructure; no test fixture generation for video content patterns.

**Recommendation:** For Phase 2, establish at minimum: (a) FFmpeg-generated test video sequences (static scene, MJPEG sequence, fast-motion), (b) mock V4L2 device files using `/dev/video` loopback or `v4l2loopback`, (c) integration tests for the full capture→decode→render pipeline.

### 4. Scope creep without PRD update
**Affected:** Epics 10+ (audio pipeline, UI overlay mouse interaction, competitive analysis, crash recovery)

Post-MVP features became part of the implementation delivery without any PRD update. Audio passthrough (FR12) was listed as MVP but never implemented; instead audio capture + playback was pulled forward as Epic 10.2, which wasn't in the PRD. The "Phase 2" ghost plan in the PRD existed as an unacknowledged shadow roadmap.

**Root cause:** The PRD was treated as fixed from April 10 rather than a living document updated when scope changed.

**Recommendation:** When post-MVP work is pulled into implementation, update the PRD — or archive it and create a Phase 2 brief. Don't leave unacknowledged shadow plans.

### 5. Epic 11 story count bloat
**Affected:** Epic 11 (13 stories — largest epic)

"Production readiness" became a catch-all bucket that diluted focus. At 13 stories, the epic felt bloated and some individual stories lost their clear connection to user value. The competitive analysis (11-12) and hardware compatibility matrix (11-10) could have been separate epics.

**Recommendation:** Cap production-readiness epics at 6–8 stories; split by theme if natural scope exceeds cap.

### 6. Out-of-flow work without retro coverage
**Affected:** Color rendering sessions (May 22, 26), regression fix (May 30)

Approximately 1,300+ lines of code changed outside the story-driven workflow. These fixes were critical (shared pipeline bug was a showstopper) but left no trace in any retro or retrospective artifact. The lessons learned — sRGB double-gamma pitfalls, shared shader pipeline bugs, winit/GDK signal override conflicts — are lost to future agents who don't have access to the session HTML transcripts.

**Root cause:** BMad's workflow has no concept of "emergency fix" vs "planned work." Out-of-flow changes bypass all documentation and retrospectives.

**Recommendation:** Create a lightweight template for out-of-flow work: (1) one-paragraph description of problem, (2) what changed, (3) lessons learned, (4) any new technical debt created. Store in `_bmad-output/implementation-artifacts/`.

---

## Technical Debt Ledger (Final State)

### P0 — Critical (Blocks User Experience or Stability)

| # | Subsystem | Issue | Source | Status |
|---|-----------|-------|--------|--------|
| 1 | `windowing/OSD` | Device disconnect detection broken: stale symlinks persist; error overlay never renders for hot-unplug | Epic 11, Story 11-0 AC deferred | **OPEN** — P0 UX gap |
| 2 | `core_pipeline/capture` | Error count never resets on success → death threshold permanently triggered after one early error | Deferred from Story 12-5 review | **OPEN** — latent crash risk |
| 3 | `windowing/input` | Signal handlers unreliable with winit/GDK — `kill <PID>` leaves orphaned child processes | May 26 session | **OPEN** — documented workaround (`q q`) but not resolved |

### P1 — High (Data Loss or Incorrect Behavior)

| # | Subsystem | Issue | Source | Status |
|---|-----------|-------|--------|--------|
| 4 | `windowing/renderer` | First-frame color glitch: auto-detection runs on first frame, showing wrong colors for 1–2 frames before switching | May 26 session | **OPEN** — UX quality issue |
| 5 | `core_pipeline/frame_converter.rs` | CPU path (swscale) assumes full-range YUV; limited-range frames get incorrect conversion | May 30 investigation | **OPEN** — affects MJPEG/Moonlight feeds |
| 6 | `core_pipeline/decode` | Unverified: NV12 decode path may only use first frame of each buffer chunk | Project history #4 | **UNKNOWN** — needs investigation |

### P2 — Medium (Latent Issues Worth Addressing)

| # | Subsystem | Issue | Source | Status |
|---|-----------|-------|--------|--------|
| 7 | `windowing/telemetry` ↔ `core_pipeline/telemetry` | Duplicated `Stage` enum across crates — silent drift risk | Epic 12 | **OPEN** |
| 8 | `core_pipeline/capture` | Feature gate `telemetry = []` is empty; no dep protection for future additions | Epic 11 review | **OPEN** |
| 9 | `core_pipeline/FrameConverter` | Bounds check: stride could exceed buffer size on corrupted MJPEG input | Review findings | **OPEN** — latent crash |
| 10 | CI | Xvfb can't test GPU code path (no Vulkan/EGL); blind spot for display server issues | Throughout | **OPEN** |
| 11 | `spike-wgpu/` | Disposable spike artifact (~479 LOC) not removed from repo | Epic 6 | **OPEN** — cleanup |

### P3 — Low (Code Quality)

| # | Subsystem | Issue | Source | Status |
|---|-----------|-------|--------|--------|
| 12 | `project-x-config` | `#[serde(deny_unknown_fields)]` not enforced in config schema | Story 5.1 AC incomplete | **OPEN** — silent field ignore possible |
| 13 | `core_pipeline/FrameConverter` | FrameGuard::drop empty body — no doc explaining why `mem::forget` is used | Review findings | **OPEN** |
| 14 | `windowing/renderer` | Sub-ms precision loss at non-standard frame rates (Duration truncation) | Story 12-5 review | **KNOWN** — inherent limitation |

---

## Abandoned Work — Story 12-4 (Frame Dedup Prevention)

Hash-based frame dedup was implemented but abandoned during testing because it incorrectly filtered legitimate frames in NV12 static scenes and broke the MJPEG raw-YUV fallback path, causing video to freeze entirely.

**Knowledge produced:**
- Hash-based dedup fails on identical-but-timestamped-different frames — video naturally contains static periods
- MJPEG raw-YUV fallback cannot use pixel-level comparison — identical YUV for repeated valid encoding
- Mock tests couldn't catch this failure — need realistic video content fixtures

**For future work:** If frame dedup is revisited, use PTS/timestamp comparison instead of pixel hash. Or skip dedup entirely in the decode pipeline and address duplication at the application level.

---

## Process Lessons — BMad Assessment

### What Worked
| BMad Pattern | Evidence | Value |
|--------------|----------|-------|
| Spike-before-implementation | Epic 6 (wgpu) saved ~2 weeks; Epic 10 (MJPEG quality) validated approach | Prevented committing to incorrect architecture |
| Measure-then-optimize | Epic 8's baseline→9 optimizations→re-measure | Each optimization had quantified benefit |
| Consolidated retro | Epics 1–10 in one document → 30 rules codified into project-context.md | No duplication signal, high synthesis value |
| Adversarial roundtable | Epic 11 caught P0/P1/P2 before production | Early detection that prevented incidents |
| Modular workspace discipline | 9 perf stories in Epic 8 targeted only `core_pipeline` | Zero cross-crates breakage |
| Small-story approach | Epic 11's 13 focused stories aligned with context window constraints | High implementation reliability |

### What Didn't Work
| BMad Gap | Impact | Recommendation |
|----------|--------|----------------|
| No "open AC → new story" enforcement | Deferred work silently disappears (Epics 11, 12) | Add AC closure verification as mandatory step before "done" |
| No mechanism for emergent engineering work | Epics 8, 11, 12 (~30 stories) driven by code review findings | Add "Product Impact Filter": if no user journey served → tracked separately |
| PRD treated as fixed | Hardware diversity drove scope creep; post-MVP features pulled in without PRD update | Update PRD when scope changes; or archive and create Phase 2 brief |
| No debt register | Technical debt lived untracked for 8+ epics | Create `Known Unsafety Registry` in project-context.md |
| Epic planning uncapped | Epic 11 at 13 stories diluted focus | Cap production-readiness epics at 6–8 stories |
| No out-of-flow work process | Color rendering work (2 sessions, ~1300 LOC) left no retro trace | Create lightweight fix template for emergency/unscheduled changes |

---

## Recommendations — Prioritized Action Plan

### Before Phase 2 Begins

| # | Action | Owner | Rationale |
|---|--------|-------|-----------|
| 1 | Fix device disconnect detection (Story 11-0 open AC) | Developer | **P0** — blocks error overlay for hot-unplug users |
| 2 | Create Known Unsafety Registry in project-context.md | Developer + Architect | Prevents Epic 4→12 raw pointer gap from repeating |
| 3 | Resolve signal handler / kill command issue | Developer | P0 UX gap; documented workaround but not a sustainable solution |
| 4 | Fix first-frame color glitch | Developer | Auto-detection should run during feed init, not on first displayed frame |
| 5 | Fix swscale CPU path for limited-range YUV | Developer | P1 — affects MJPEG/Moonlight feeds through CPU path |
| 6 | Clean up `spike-wgpu/` artifact | Developer | Remove ~479 LOC disposable spike from repo |
| 7 | Archive original PRD + create Phase 2 brief | Product Manager (Ant) | Original PRD is superseded; Phase 2 planning should start from a clean baseline |

### For Phase 2 Planning

| # | Action | Owner | Rationale |
|---|--------|-------|-----------|
| 8 | Establish integration test infrastructure (FFmpeg-generated fixtures + v4l2loopback) | Test Architect | Current mock-first approach missed 12-4's static scene failure |
| 9 | Define Phase 2 scope: what problem does Phase 2 solve? | Product Manager | Original Phase 2 ("interactive config mode, daemon integration") was never validated against real user feedback |
| 10 | Deploy to 3–5 real users and collect feedback | Project Lead | Is this a niche utility with real value, or an engineering exercise? Only user validation answers this. |

---

## Appendix: Deferred Work Inventory (All Time)

See also `_bmad-output/initiative-capture-utility/deferred-work.md` for itemized deferred items from code reviews. The most significant open items have been elevated to the debt ledger above. Items marked "resolved" in that file but not reflected here should be archived.

**Summary:** 3 P0, 3 P1, 5 P2, 4 P3 = **15 open debt items**. 6 resolved (raw pointer UB, audio unwraps, frame leak fix 12-3, double-locking fix 12-0, benchmark infra fix 11-6, CI pipeline).

---

*This retrospective closes Project X Phase 1 (MVP implementation). It supersedes the May 22 project-wide retrospective by incorporating the color rendering sessions (May 22–26), the regression fix (May 30), and a complete audit of all deferred work items. The next phase of work should begin with a fresh PRD based on real user validation, not the April 10 version which no longer reflects the project's trajectory.*
