# Project-Wide Retrospective — Project X (Obsidian Velocity)

**Date:** 2026-05-22  
**Scope:** All 12 epics · ~69 stories implemented · 1 abandoned  
**Authors:** Synthesized from independent analysis by John (📋 PM), Winston (🏗️ Architect), and Amelia (💻 Engineer)  
**Format:** Multi-perspective synthesis + consolidated findings  

---

## Executive Summary

Project X completed all 12 planned epics, delivering a decorationless, sub-15ms video feed-switching utility for hardware monitoring on Linux. The core product experience — numeric key switching, YAML config portability, single-feed window management — was delivered solidly. Approximately **60% of effort** went to direct user value; **40%** was invisible engineering (performance hardening, memory safety, CI infrastructure) — acceptable for a greenfield MVP but never explicitly justified in product terms.

**Three structural issues** emerged across all epics that need fixing before the next iteration:
1. **Open acceptance criteria without follow-up stories** (Epics 11 & 12) — deferred work silently disappears
2. **No technical debt register** — the Epic 4→12 raw pointer UB lived for 8 epics because no mechanism existed to flag it
3. **Hardware testing bottleneck** — real device required for every hardware story; mocks can't catch content-specific failures (Story 12-4's static scene freeze)

---

## Multi-Perspective Assessment

### John (📋 Product Manager): Product & Market View

| Dimension | Rating | Notes |
|-----------|--------|-------|
| **PRD fulfillment (user-facing)** | ~70% | Core experience delivered; some gaps in A/V sync and hot-plug |
| **PRD fulfillment (non-functional)** | ~40% | Latency targets unverified post-optimization; A/V sync not implemented |
| **JTBD served** | Partially | Core monitoring job is mostly served; error overlay gap undermines it |
| **Feature focus** | Drifted | Epics 10+ added capabilities (audio, UI overlay) that don't serve the core JTBD |

**Key insight:** *"Is this a niche utility with real value for 5-10 users, or an engineering exercise that solved technical challenges better than product ones?"* — Only real user validation will answer this.

**Strategic recommendation:** Close P0 gaps (OSD error overlay), deploy to 3-5 real users, then decide on Phase 2 vs. open source.

### Winston (🏗️ Architect): Architecture View

| Dimension | Rating | Notes |
|-----------|--------|-------|
| **Architecture integrity** | B+ | Plan mostly followed; GTK4→winit correction was painful but correct |
| **Modular monorepo** | ✅ Vindicated | Epic 8's nine perf stories targeted only `core_pipeline` without collateral breakage |
| **Spike-before-implementation** | ✅ Most valuable process decision | Saved two weeks of trial-and-error; should be mandatory |
| **Spec-to-architecture lag** | ⚠️ Stories authored before spike results | Epic 4 spec'd GTK4 before Epic 6 validated winit — caused mid-stream migration |
| **IPC/daemon plan** | ❌ Abandoned | Single-process design was simpler and more robust; architecture doc section is now historical |

**Key insight:** The architecture survived hardware engineering well. The real failure wasn't architectural — it was process: no debt register to track known risks between epics.

**Recommendation:** Living ADR format with "known-risks" section; spike gates spec rule.

### Amelia (💻 Engineer): Implementation View

| Dimension | Rating | Notes |
|-----------|--------|-------|
| **Error handling evolution** | ✅ Maturing well | From `Result` only → systematic unwrap elimination across 2 epics gap |
| **FrameGuard RAII pattern** | ✅ Self-healing design | Correct under `panic = "abort"` semantics; used in both Epic 11 and 12 |
| **Testing patterns** | ⚠️ Good unit/mocks, no integration tests | Mock-first helped but couldn't catch Story 12-4's static scene freeze |
| **Story size strategy** | ✅ Small stories work for AI agents | Epic 11's deliberate small-story approach aligns with context window constraints |
| **Status tracking gap** | ⚠️ File status vs sprint-status.yaml drift | Stories 12-6/12-7: code done, metadata not updated |

**Key insight:** "BMad's workflow has no automatic 'open AC → new story' enforcement." The same pattern repeated across Epics 11 and 12 despite being documented as a lesson.

---

## Consolidated Findings

### What Worked Well (Across All Perspectives)

1. **Spike-before-implementation** — Epic 6's wgpu spike saved two weeks; should be mandatory for any unknown technology
2. **Measure-then-optimize methodology** — Epic 8's baseline→optimize→re-measure cycle is the gold standard
3. **Modular workspace structure** — Isolation discipline held across all 12 epics; no cross-crates breakage
4. **Consolidated retro for Epics 1–10** — Avoided duplication, extracted rules now codified as team norms
5. **Roundtable adversarial review (Epic 11)** — Caught P0 (OSD rendering), P1 (raw pointer UB), P2 (audio unwraps) before production

### What Didn't Work (Systemic Issues)

| Issue | Affected Epics | Impact | Root Cause |
|-------|---------------|--------|-----------|
| **Open ACs without follow-up stories** | 11-0, 12-6, 12-7, others | Deferred work silently disappears; users hit broken error overlay | No BMad enforcement mechanism for "open AC → new story" |
| **No technical debt register** | Epic 4→12 (8 epics) | Raw pointer UB left as latent crash hazard | Process gap — no tracking mechanism between epics |
| **Hardware testing bottleneck** | All hardware stories | Real device required; mocks miss content-specific failures | No automated integration test fixtures |
| **Epic scope creep (Epic 11)** | Epic 11 at 13 stories | "Production readiness" became catch-all bucket with diluted focus | No story count cap for production-readiness themes |
| **Status metadata drift** | Stories 12-6, 12-7 | Confusion about actual completion state | No verification step post-implementation |
| **No per-story code review gate** | Throughout | Audio unwraps accumulated across Epics 10–11 without peer review | Adversarial reviews only at epic boundaries |

### Technical Debt Ledger (Consolidated)

#### P0 — Critical (Blocks User Experience or Stability)

| # | Subsystem | Issue | Source | Follow-up Needed |
|---|-----------|-------|--------|-----------------|
| 1 | `device_manager` / `windowing/OSD` | Device disconnect detection broken: stale symlinks persist; error overlay never renders | Epic 11, Story 11-0 AC deferred | **New story required** — blocks P0 UX gap for hot-unplug users |
| 2 | `core_pipeline/capture` | Error count never resets on success → death threshold permanently triggered after one early error | Epic 6, Story 6.2 review | New story; latent crash risk |

#### P1 — High (Data Loss or Incorrect Behavior)

| # | Subsystem | Issue | Source | Status |
|---|-----------|-------|--------|--------|
| 3 | `windowing/Renderer` | Raw pointer UB (`*mut wgpu::Texture`) on Wayland device switch | Epic 4 → Fixed in Epic 12, Story 12-1 | Resolved (8 epics late) |
| 4 | Testing infrastructure | No automated integration tests for full video pipeline | Throughout | Open — prevented catching Story 12-4's static-scene failure |
| 5 | Process/Architecture | No Known Unsafety Registry to track `unsafe` blocks between epics | Epic 4 gap | Open — process gap, not code debt |

#### P2 — Medium (Latent Issues Worth Addressing)

| # | Subsystem | Issue | Source | Status |
|---|-----------|-------|--------|--------|
| 6 | `core_pipeline/telemetry` | Duplicated `Stage` enum across `core_pipeline::telemetry` and `windowing::telemetry` | Epic 12 review | Open — silent drift risk |
| 7 | `core_pipeline/capture` | Feature gate `telemetry = []` is empty; no dep protection | Throughout | Open — fragility risk |
| 8 | `core_pipeline/FrameConverter` | Bounds check: stride could exceed buffer size; untested under panic=abort with corrupted MJPEG | Epic 9/MJPEG path | Open — latent crash on corrupted input |
| 9 | Windowing/EGL/Wayland | CI can't test GPU code path in Xvfb; blind spot for Linux display server issues | Throughout | Open — no headless Vulkan backend configured |

#### P3 — Low (Code Quality)

| # | Subsystem | Issue | Source | Status |
|---|-----------|-------|--------|--------|
| 10 | `project-x-config` | `#[serde(deny_unknown_fields)]` not enforced in config schema | Story 5.1 AC incomplete | Open — silent field ignore possible |
| 11 | All crates | Status drift: story file status vs sprint-status.yaml out of sync | Stories 12-6, 12-7 | Process gap |

**Summary:** 2 critical open items, 3 high-severity open items, 5 medium, 2 low. 3 high-severity debt items resolved with lag (Epics 4→12 raw pointer UB, 10→12 audio unwraps, 9→11/12 frame leaks).

### Abandoned Work Analysis — Story 12-4 (Frame Dedup)

**Why abandoned:** Hash-based frame dedup incorrectly filtered legitimate frames in NV12 static scenes and broke the MJPEG raw-YUV fallback path → video froze entirely.

**Knowledge produced:**
| Finding | Implication | Prevention |
|---------|-------------|------------|
| Hash-based dedup fails on identical-but-timestamped-different frames | Video naturally contains static periods | Use **PTS/timestamp comparison**, not pixel hash |
| MJPEG raw-YUV fallback cannot use pixel-level comparison | Identical YUV for repeated valid encoding | Per-format exclusion list or skip dedup in decode pipeline |
| Mock tests couldn't catch this failure | Need realistic video content patterns | Create test fixtures: static scene, MJPEG sequence, fast-motion clips |

---

## Process Lessons — Did BMad Serve This Project?

### What Worked

| BMad Pattern | Evidence | Value |
|--------------|----------|-------|
| Spike-before-implementation | Epic 6 (wgpu), Epic 10 (MJPEG quality) | Prevented committing to incorrect architecture; saved rework |
| Measure-then-optimize | Epic 8's baseline→9 optimizations→re-measure | Each optimization had quantified benefit; eliminated guesswork |
| Consolidated retro | Epics 1–10 in one document → 30 rules codified into project-context.md | No duplication signal, high synthesis value |
| Adversarial roundtable | Epic 11 caught P0/P1/P2 issues before production | Early detection that prevented production incidents |

### What Didn't Work

| BMad Gap | Impact | Recommendation |
|----------|--------|---------------|
| **No "open AC → new story" enforcement** | Pattern repeated across Epics 11 and 12 despite being documented as a lesson | Add AC closure verification as mandatory step before "done" status; auto-generate follow-up stories from deferred ACs |
| **No mechanism for emergent engineering work** | Epics 8, 11, 12 (~30 stories) driven by code review findings, not user needs | Add "Product Impact Filter" to epic planning: answer "Which user journey does this serve?" If none → it's engineering work tracked separately |
| **PRD treated as fixed** | Hardware diversity (NV12, YUYV, MJPG) wasn't anticipated; drove scope creep | Require hardware discovery spike before PRD finalization for any project touching hardware APIs |
| **Post-MVP features pulled forward without PRD update** | Audio pipeline, UI overlay became core deliverables while Phase 2 remained a "ghost plan" | Update PRD when post-MVP work is pulled into implementation; don't leave unacknowledged shadow plans |
| **Epic planning allows uncapped story counts** | Epic 11 at 13 stories felt bloated; diluted focus | Cap production-readiness epics at 6-8 stories; split by theme if natural scope exceeds cap |

---

## Recommendations — Prioritized Action Plan

### Immediately (Before Next Work Begins)

| # | Action | Owner | Rationale |
|---|--------|-------|-----------|
| 1 | Fix device disconnect detection (Epic 11 open ACs) | Developer agent | Blocks P0 UX gap; users who unplug see no error feedback |
| 2 | Create Known Unsafety Registry in project-context.md | Developer/Architect | Prevents Epic 4→12 raw pointer gap from repeating |
| 3 | Add AC closure verification to dev cycle | Process rule | Pattern repeated across Epics 11 & 12; needs enforcement not just documentation |
| 4 | Update sprint-status.yaml status for stories 12-6/12-7 | Developer agent | Immediate metadata fix |

### Short-Term (Next Iteration)

| # | Action | Rationale |
|---|--------|-----------|
| 5 | Create integration test fixtures directory with known video patterns | Prevents Story 12-4 from repeating; catches content-specific failures |
| 6 | Consolidate duplicate `Stage` enum into `project-x-types` | Silent drift risk if enums diverge |
| 7 | Add mini-review gate for Medium+ stories | Catches accumulation patterns (like audio unwraps) before they compound |
| 8 | Remove dead `spike-wgpu` workspace member | Violates the "strictly decoupled" discipline; dead weight |

### Strategic (Decide Based on User Validation)

| # | Option | When to Pursue |
|---|--------|---------------|
| 9 | Deploy to real users (3-5 hardware specialists) | **Do this next.** Only real validation answers the core JTBD question. |
| 10 | Open source with v0.1 tag | After user validation confirms product-market fit in the niche |
| 11 | Phase 2 feature development | Only if user validation validates demand and reveals concrete feature gaps |

---

## Project Statistics Summary

| Metric | Value |
|--------|-------|
| Total epics | 12 |
| Stories planned | ~69 |
| Stories completed | 53 |
| Stories abandoned | 1 (Story 12-4, frame dedup) |
| Stories with open ACs | Multiple (Epic 11: 11-0; Epic 12: 12-6, 12-7 status drift) |
| Open technical debt items | 10 (2 P0, 3 P1, 5 P2/P3) |
| Resolved debt with lag | 3 (Epic 4→12 UB at 8 epics; audio unwraps across 2 epics; frame leaks across Epics 9-12) |
| Rules codified in project-context.md | 30 |
| Spikes conducted | 2 (Epic 6 wgpu, Epic 10 MJPEG quality) |
| Adversarial review sessions | 1 (Epic 11 roundtable) |
| Epic retrospectives performed | 12 (1–10 consolidated + 11 individual + 12 individual + this synthesis) |

---

*This document synthesizes independent analyses by John (📋 Product Manager), Winston (🏗️ System Architect), and Amelia (💻 Senior Engineer). Each agent worked independently; findings are cross-referenced and consolidated here.*

*Next: PRD Validation and Architecture Review recommended.*
