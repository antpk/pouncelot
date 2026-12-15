# Implementation Index — Capture Utility

## Close-Out

- **[Phase 1 Close-Out Retro](retro-capture-utility-phase1-closeout.md)**
  Comprehensive retrospective covering all 12 epics (~69 stories, 1 abandoned) plus out-of-flow work (May sessions). Includes debt ledger, lessons learned, and Phase 2 recommendations.

## Story Files — Organized by Epic

Stories are under `stories/epic-{N}/`. Each story is named `capture-utility-epic-{N}-story-XX-{description}.md`.

| Epic | Stories | Notes |
|------|---------|-------|
| 1 | [Story 02](../stories/epic-1/capture-utility-epic-1-story-02-cicd-build-pipeline.md) | CI/CD foundation |
| 2 | [Story 01–03](../stories/epic-2/) | V4L2/FFmpeg integration, zero-copy, telemetry |
| 3 | [Story 01–02](../stories/epic-3/) | Device mapping, hot-plug resilience |
| 4 | [Story 01–04](../stories/epic-4/) | Windowing, navigation, visual feedback, error overlay |
| 5 | [Story 01–02](../stories/epic-5/) | YAML config, state persistence |
| 6 | [Story 00–04](../stories/epic-6/) | GPU frame rendering (spike + implementation) |
| 7 | [Story 01–02](../stories/epic-7/) | AppImage build, release CI |
| 8 | [Story 00–08](../stories/epic-8/) | Performance optimization (9 stories) |
| 9 | [Story 00–03](../stories/epic-9/) | V4L2 format enumeration, NV12, MJPEG support |
| 10 | [Story 00](../stories/epic-10/) | MJPEG quality improvement |
| 11 | [Story 00–12](../stories/epic-11/) + [Extra: UI overlay mouse](../stories/epic-11/capture-utility-epic-11-story-extra-ui-overlay-mouse-interaction.md) | Reliability & critical fixes (13 stories) |
| 12 | [Story 00–07](../stories/epic-12/) + [Extra: Audio capture](../stories/epic-12/capture-utility-epic-12-story-extra-audio-capture-and-playback.md) | Memory safety & hardening (8 stories) |

## Reviews

- **[Review: Architecture](../reviews/review-architecture.md)** — Architecture review findings
- **[Review: PRD Validation](../reviews/review-prd-validation.md)** — PRD validation report
- **Epic 11 Review Groups:** [A](../reviews/review-epic-11-group-a.md) · [B](../reviews/review-epic-11-group-b.md) · [C](../reviews/review-epic-11-group-c.md)
- **Epic 12 Review Groups:** [A](../reviews/review-epic-12-group-a.md) · [B](../reviews/review-epic-12-group-b.md) · [C](../reviews/review-epic-12-group-c.md)
- **Review Findings:** [Epic 4.3/4.4](../reviews/review-findings-epic-4-story-03-04.md) · [Epic 5.2](../reviews/review-findings-epic-5-story-02.md) · [Epic 11](../reviews/review-findings-epic-11.md)

## Retrospectives

See [`../retrospectives/`](../retrospectives/) for all retrospectives.

## Specifications

See [`../specs/`](../specs/) for feature spec documents (frame dedup, performance fix, warning cleanup).

## Reference Files (root of implementation-artifacts)

- [`baseline-performance.md`](../baseline-performance.md) — Performance baselines
- [`deferred-work.md`](../deferred-work.md) — Deferred work inventory from code reviews
- [`sprint-status.yaml`](../sprint-status.yaml) — Current sprint status tracking
