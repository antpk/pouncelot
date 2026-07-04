# Consolidated Retrospective — Epics 1–10

**Date:** 2026-05-21
**Scope:** All early epics (workspace setup through audio capture + UI overlay)
**Status:** Complete — all earlier epic retrospectives consolidated into this single document.
**Per-Epic Retros Status:** Epic 1 retrospective: done | Epic 2 retrospective: done | Epic 3 retrospective: done | Epic 4 retrospective: done | Epic 5 retrospective: done | Epic 6 retrospective: done | Epic 7 retrospective: done | Epic 8 retrospective: done | Epic 9 retrospective: done | Epic 10 retrospective: done

---

## Why Consolidated?

Epics 1–10 represent the foundational period of Project X. Their lessons have largely been absorbed into the codebase and `project-context.md`. A per-epic retrospective would duplicate rules already codified as team norms. This consolidated document captures the cross-epic patterns instead.

---

## Per-Epic Summary

### Epic 1: Workspace Setup & CI/CD (1 story done)
**Outcome:** Containerized Podman build pipeline established.
**Win:** First CI foundation — became the anti-pattern guardrail for all future epics.
**Lesson:** Container-only builds rule is now a critical team norm in project-context.md.

### Epic 2: V4L2/FFmpeg Integration & Buffer Management (3 stories done)
**Outcome:** Video capture pipeline working with real hardware (Elgato HD60 X).
**Win:** Mock capture provider + trait-based `VideoCaptureProvider` pattern established.
**Lesson:** Hardware testing requires both mocks and real device passthrough — this became the standard testing approach.

### Epic 3: Persistent Device Mapping & Hot-Plug Resilience (2 stories done)
**Outcome:** USB device path stability ensured via `/dev/v4l/by-id/` symlinks.
**Win:** Hot-plug resilience tackled early rather than deferred.
**Lesson:** Device enumeration instability was one of the first fundamental architectural constraints discovered — codified as a critical rule.

### Epic 4: Windowing, Navigation, Visual Feedback, Error Overlay (4 stories done)
**Outcome:** `windowing` crate established as permanent production component.
**Win:** Four diverse features delivered in one epic — decorationless windowing, navigation, feedback, error overlay.
**Lesson:** The raw pointer pattern planted here created long-tail UB debt that wasn't fixed until Epic 12 (8 epics later). Early renderer decisions have lasting consequences.

### Epic 5: Configuration & State Persistence (2 stories done)
**Outcome:** YAML config system externalizing all operational parameters to `~/.config/project-x/config.yaml`.
**Win:** Single source of truth for configuration — replaced hardcoded defaults across all crates.
**Lesson:** Config externalization is the most architecturally cross-cutting work possible — affected every workspace member despite only 2 stories. Some ACs were incomplete, introducing mild technical debt (`#[serde(deny_unknown_fields)]` not enforced).

### Epic 6: wgpu Frame Rendering Pipeline (5 stories done, including spike)
**Outcome:** Full GPU-accelerated rendering pipeline: entry point → frames → visual feedback → input handling → graceful shutdown.
**Win:** **Spike-first approach done right.** The `spike-wgpu-frame-rendering` story proved the pattern before committing to production code.
**Lesson:** Spikes before complex work is the best practice from early epics — should continue for future technical challenges.

### Epic 7: AppImage Build & Release CI (2 stories done)
**Outcome:** Distribution via AppImage + release CI target established.
**Win:** Closed the loop from "builds in container" to "user gets an .AppImage."
**Lesson:** Builds ≠ Releases. Without formal CI gates, this was manual — motivated the extensive CI testing work later in Epic 11.

### Epic 8: Performance Audit & Optimization (9 stories done)
**Outcome:** 58.5 FPS baseline measured, then 9 systematic optimizations applied (bind group pooling, RGB buffering, YUYV pooling, orphan cleanup, etc.).
**Win:** **Data-driven optimization gold standard.** Instrument → Baseline → Optimize → Re-measure pattern was executed perfectly.
**Lesson:** Performance work should always follow this sequence. 9 stories to exhaust obvious optimizations showed there was genuinely significant room for improvement — but the methodology was exemplary.

### Epic 9: V4L2 Format Negotiation & MJPEG Fallback (4 stories done)
**Outcome:** Device format enumeration, NV12 capture + GPU wiring, MJPEG decode fallback for MacroSilicon cameras.
**Win:** Format negotiation before capture is the correct order of operations.
**Lesson:** Hardware diversity drives architecture — "just capture frames" is never simple. Different output formats (NV12, YUYV, MJPEG) require multi-path handling that became permanent code.

### Epic 10: MJPEG Investigation, UI Overlay, Audio Capture (3 stories done)
**Outcome:** MJPEG quality analysis, mouse interaction + edge detection overlay, audio capture via `cpal`.
**Win:** Bridged the gap from "video display prototype" to "multimodal capture with user interaction."
**Lesson:** Adding audio and UI overlay required different skills and added synchronization complexity. Audio feature-gating showed growing build configuration awareness.

---

## Cross-Epic Patterns

### What Worked Well (Repeated Across Multiple Epics)
1. **Mock-first testing for hardware stories** — Established Epic 2, applied through Epic 9
2. **Spike before implementation** — Epic 6 and Epic 10 both used research/spike stories successfully
3. **Measure-then-optimize methodology** — Epic 8's pattern set the standard
4. **Early investment in testing infrastructure** — Paying off when complex features were added later

### Problems That Propagated Across Epics
1. **Hardware testing bottleneck** — Every hardware story required a real device; no automation could help
2. **Incomplete AC closure** — Stories marked done with some acceptance criteria unchecked (Epic 2, 5)
3. **Long-tail technical debt** — Raw pointer UB from Epic 4 wasn't fixed until Epic 12
4. **Manual release process** — Epic 7's gap motivated later CI investment

### Permanent Lessons Codified in project-context.md
- Container-only builds (from Epic 1)
- `/dev/v4l/by-id/` symlink usage (from Epic 3)
- No `.unwrap()` on FFmpeg operations (from Epics 2, 9)
- Feature-gate optional dependencies (from Epics 10+)
- Panic-on-abort requires `Result` instead of panics (from early decisions)

---

## Actionable Takeaway for Future Work

The most valuable patterns from Epics 1–10 to carry forward:

1. **Always spike before complex technical work** — proven effective in Epics 6, 10
2. **Measure performance before optimizing** — Epic 8's methodology should be standard
3. **Mock hardware early** — saves time across every hardware story
4. **Close all ACs before marking done** — avoid the "partially done" pattern from Epics 2, 5
5. **Document architectural decisions at point of discovery** — don't wait; Epic 4's raw pointer debt lived for 8 epics because no one flagged it as a known risk

---

*This consolidated retrospective covers Epics 1–10. Epics 11–12 are documented separately in their individual retrospective files.*
