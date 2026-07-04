# Epic 11 Stories 11.9–11.12 — Delivery Status Review

**Review Date:** 2026-07-04
**Reviewer Agent:** Subagent review pass C
**Epic:** Epic 11 — Reliability & Usability (Critical Fixes)
**Sprints Covered:** Sprint 3 (Stories 11.9, 11.10) and Sprint 4 (Stories 11.11, 11.12)

---

## Executive Summary

All four stories are **Delivered**. Each story has:
- A completed implementation artifact with all acceptance criteria checked
- Corresponding git commits with descriptive messages
- Files on disk matching the committed deliverables
- Status marked `done` in `sprint-status.yaml`
- Epic 11 retrospective already completed

**No stories are partially implemented or missing deliverables.**

---

## Story-by-Story Findings

### Story 11.9 — Update Documentation (Config Schema, Keyboard, Known Issues)

| Field | Value |
|-------|-------|
| **Status** | **Delivered** |
| **Commit** | `158ef1f` — docs: update README config schema, keyboard shortcuts, known issues |
| **Files Changed** | `README.md` (+78 lines), story artifact, sprint-status.yaml |
| **Tests Added** | N/A (documentation-only story) |

#### What Was Done

1. **Config Schema Expansion** — README devices section updated with 8 new per-device config fields:
   - `yuv_color_range`, `brightness_offset`, `contrast`
   - `preferred_format`, `target_resolution`, `target_fps`
   - `audio_enabled`, `audio_input_device`
   - Plus V4L2 controls override object and field reference table with types/defaults

2. **Keyboard Shortcuts** — Added Escape key (primary quit method) and double-tap Q (500ms window backup), sourced from actual code in `windowing/src/window.rs`

3. **Known Issues Section** — New section covering:
   - Device disconnect detection (no automatic reconnection)
   - Wayland raw pointer UB risk (`Renderer::frame_texture` as `*mut wgpu::Texture`)
   - Audio module `.unwrap()` count (~26 unwraps, mutex poison cascade risk)
   - Hardware compatibility matrix reference

#### What Remains

Nothing. All acceptance criteria checked and satisfied. README was 476 lines expanded to 554 lines.

---

### Story 11.10 — Create Hardware Compatibility Matrix

| Field | Value |
|-------|-------|
| **Status** | **Delivered** |
| **Commit** | `3047c6e` — feat: add hardware compatibility matrix to README (Story 11-10) |
| **Files Changed** | `README.md`, story artifacts, sprint-status.yaml |
| **Tests Added** | N/A (documentation-only story) |

#### What Was Done

1. **Supported Devices Table** — 4 tested capture cards documented:
   - Elgato HD60 X (NV12 @ 1440p/60fps, Limited YUV range)
   - MacroSilicon USB3 Camera #1 (NV12/YUYV fallback)
   - MacroSilicon USB3 Camera #2 (NV12/YUYV fallback)
   - Elgato Game Key (YUYV/MJPEG fallback)

2. **Format Guide** — NV12 vs YUYV vs MJPG trade-offs explained (CPU cost, quality, use-cases)

3. **Known Limitations** — Per-device limitations documented (e.g., MacroSilicon cards don't support NV12 at 1440p)

4. **How to Find Your Device** — Section referencing `--list-devices` CLI flag and manual `/dev/video*` discovery

#### What Remains

Nothing. All 5 acceptance criteria checked and satisfied. Old placeholder text in Known Issues section was removed to avoid duplication.

---

### Story 11.11 — Add Crash Recovery for Unattended Operation

| Field | Value |
|-------|-------|
| **Status** | **Delivered** |
| **Commit** | `53cf150` — feat: add systemd service template for crash recovery (Story 11-11) |
| **Files Changed** | `scripts/project-x.service` (new), `README.md`, story artifacts, sprint-status.yaml |
| **Tests Added** | N/A (infrastructure/documentation artifact — no Rust code changes) |

#### What Was Done

1. **Systemd Service Template** — Created `scripts/project-x.service` with:
   - `Restart=on-failure` for automatic crash recovery
   - `RestartSec=5` for 5-second delay between restarts
   - `StartLimitBurst=5` / `StartLimitIntervalSec=60` to prevent infinite restart loops
   - `StandardOutput=journal` + `StandardError=journal` for crash logging
   - `Wants=network.target`, `Environment=RUST_LOG=info`

2. **README Section** — "Running as a Systemd Service" covering:
   - Installation steps (binary copy, unit file deployment, daemon-reload)
   - Multi-instance support via systemd template unit (`project-x@.service`)
   - Configuration reference table for all restart parameters
   - Log access examples via `journalctl`
   - Alternative supervisor notes (supervisord, s6-overlay)

#### What Remains

Nothing. All 5 acceptance criteria checked and satisfied. The external supervisor approach was chosen over internal watchdog, which aligns with Linux best practices and the epic's recommended path.

---

### Story 11.12 — Competitive Analysis (Project X vs OBS)

| Field | Value |
|-------|-------|
| **Status** | **Delivered** |
| **Commit** | `a8c3961` — feat: competitive analysis — Project X vs OBS (Story 11.12) |
| **Files Changed** | `docs/competitive-analysis.md` (new, 15.5KB), README.md, story artifacts, sprint-status.yaml |
| **Tests Added** | N/A (research/documentation deliverable) |

#### What Was Done

1. **Feature Comparison Matrix** — 20+ dimensions comparing Project X vs OBS Studio vs VLC vs ffplay:
   - V4L2 support, GPU rendering, latency, memory, streaming, recording, cross-platform

2. **Performance Benchmarks** — Story 8.0 measured data (p50: 3.42ms, p95: 4.36ms, p99: 4.56ms, 58.5 FPS, 0 backpressure events) vs OBS reported community benchmarks (~75-200ms, ~1 full core CPU, 200MB-1.4GB+ RAM)

3. **Architecture Analysis** — Side-by-side V4L2 capture, frame conversion, and rendering pipeline comparison with ASCII diagrams

4. **Differentiation Points** — 5 clear advantages for Project X:
   - Sub-15ms latency (~25x faster than OBS)
   - ~10x smaller memory footprint (~5MB vs 80-150MB)
   - Zero-logic UI with direct keyboard feed switching
   - Single-purpose design simplicity
   - Rust-based safety and performance

5. **Limitations** — Honest assessment of where OBS/VLC/ffplay still have advantages (multi-source mixing, recording, streaming, hardware encoding, cross-platform)

6. **Roadmap Recommendations** — Short/medium/long-term recommendations including "no scene mixing in v2 to preserve differentiation"

7. **Positioning Statement** — "The anti-OBS. Minimalist, fast, safe."

#### What Remains

Nothing. All 6 acceptance criteria checked and satisfied. Document created at `docs/competitive-analysis.md` (15.5KB, 8 sections). Dependency on Story 11.6 benchmark infrastructure was satisfied.

---

## Group Summary

| Story | Status | Deliverables Present | Acceptance Criteria | Tests |
|-------|--------|---------------------|---------------------|-------|
| 11.9 | **Delivered** | README.md updated, story artifact | All checked (5/5) | N/A (docs) |
| 11.10 | **Delivered** | README.md hardware section, story artifact | All checked (5/5) | N/A (docs) |
| 11.11 | **Delivered** | `scripts/project-x.service`, README systemd section, story artifact | All checked (5/5) | N/A (infra only) |
| 11.12 | **Delivered** | `docs/competitive-analysis.md` (15.5KB), story artifact | All checked (6/6) | N/A (research) |

### Overall Assessment: ALL FOUR STORIES DELIVERED

- **Epic 11 completion:** Sprint 3 gate (Stories 11.0–11.8 + 11.9 + 11.10) and Sprint 4 gate (Stories 11.11 + 11.12) are complete
- **Retrospective completed:** `epic-11-retrospective` is marked `done` in sprint-status.yaml
- **No gaps identified:** All acceptance criteria across all 4 stories are checked, all deliverables exist on disk, and git history confirms the work was merged to the active branch

### Notes

All 4 stories in this group are documentation/research/artifact-only work with no Rust code changes. They represent the "soft" side of beta readiness — ensuring users have accurate docs, know what hardware is supported, can run unattended via systemd, and understand how Project X differentiates from OBS. None of these require regression testing or integration verification beyond document review.
