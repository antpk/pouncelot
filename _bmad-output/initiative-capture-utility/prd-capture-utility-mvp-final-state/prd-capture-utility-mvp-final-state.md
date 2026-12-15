---
type: prd
title: "PRD Final State — Project X (Obsidian Velocity)"
created: 2026-07-04
---

# PRD Final State — Project X (Obsidian Velocity)

**Document Purpose:** This document supersedes the original PRD (`planning-artifacts/prd.md`, dated 2026-04-10). It documents the final state of what was planned versus what was built across all 12 epics. Use this as the authoritative baseline before starting any Phase 2 planning.

**Date:** 2026-07-04  
**Author:** Synthesized from PRD, PRD v2 reconciliation, architecture doc, technical reality doc, sprint plan, and all retrospectives  
**Status:** Final — archive original PRD; use this as Phase 2 starting point  

---

## Original PRD (v1, April 10, 2026) — Summary

### Intended Scope
A Linux desktop utility that captures from V4L2 video devices and presents a decorationless overlay window with rapid feed switching via numeric keys. Target: sub-15ms input-to-photon latency for hardware monitoring on super-ultrawide monitors.

### Planned Architecture (at the time)
- **Language:** Python (Product Brief specified Python; implementation used Rust — see Deviations below)
- **Windowing:** GTK4
- **Workspace:** 3 crates (`core_pipeline`, `cli_interface`, `device_manager`)
- **Deployment:** pip/git workflows
- **Phased plan:** MVP → Phase 2 (interactive config, daemon) → Phase 3 (automation, multi-monitor)

### Original Feature Set (MVP)
- Numeric key switching `[0-9]`
- Sequential cycling (`-`, `_`, `=`, `+`, mouse clicks)
- Double-tap `q` exit (3s timeout)
- Auto-position to X/Y coordinates on startup
- User-defined window resolution on startup
- Decorationless window
- Persistent device identification via `/dev/v4l/by-id/`
- Hot-plug detection and reaction
- Human-readable device name mapping in YAML config
- All parameters from portable YAML config file
- State persistence (last-active feed across restarts)
- Synchronized audio playback (FR12 — called for A/V drift correction)
- Real-time telemetry (latency + device health, FR14)

---

## Material Deviations from Original PRD

| # | Area | Original Plan | Actual Implementation | Rationale |
|---|------|---------------|----------------------|-----------|
| 1 | Language | Python | **Rust** (2021 Edition, workspace resolver 2) | Sub-15ms latency target made Python impractical. Rust was selected during Architecture Discovery as the "Lean Cargo" approach over Tauri. |
| 2 | Windowing | GTK4 | **winit + wgpu + egui** | GTK4 proved incompatible with wgpu surface creation. Spike 6.0 validated winit+wgpu before Epic 6 implementation. |
| 3 | Workspace crates | 3 crates | **5 crates + 1 spike artifact** | Added: `project-x-types` (shared types), `windowing` (GUI layer, organic), `project-x-config` (config crate, organic). Spike `spike-wgpu/` is disposable. |
| 4 | Deployment | pip/git | **AppImage build target + release CI** | Epic 7 delivered AppImage packaging and CI pipeline — scope creep from original plan. |
| 5 | Audio | A/V sync with drift detection (±10ms) | **Audio passthrough without sync** | Independent audio via cpal; end-to-end latency ≤20ms but no drift correction. Epic 10.2. |
| 6 | Config formats | YAML/JSON | **YAML only** | Only `serde_yaml_ng` was implemented. No JSON support. |
| 7 | Scope | ~5 planned epics (MVP) | **12 epics (~70 stories)** | Six additional epics added without formal change control: Epic 6 (wgpu spike), Epic 7 (CI/build), Epic 8 (performance), Epic 9 (format negotiation), Epic 10+ (quality features), Epics 11–12 (review-driven fixes). |
| 8 | FR13 | **Never existed** | — | Documentation error in the original PRD. Numbering gap between FR12 and FR14. |

---

## Delivery Matrix (Final)

Each functional requirement from the original PRD is listed with its final status.

### ✅ Fully Delivered

| FR | Requirement | What Was Built | Status Notes |
|----|-------------|----------------|--------------|
| FR1 | Numeric key switching `[0-9]` | Direct numeric key → feed switch via `cli_interface` | Working on X11 + Wayland |
| FR2 | Sequential cycling | Keys (`-`, `_`, `=`, `+`) and mouse (left/right click) cycling | Working; cursor edge detection fixed in Epic 10.1 |
| FR3 | Double-tap `q` exit | Timed double-tap with configurable timeout (default 3s) | Working |
| FR4 | Auto-position window to X/Y on startup | Window snaps to coordinates from YAML config | Working (launch-time only) |
| FR5 | Auto-set window resolution on startup | Resolution from YAML (`window.width`, `window.height`) | Working (launch-time only) |
| FR6 | Decorationless window | winit window with `decorations(false)` | Working; GTK4→winit pivot completed |
| FR7 | Persistent device identification | `/dev/v4l/by-id/` symlinks resolved at startup | Working; stale-symlink fallback missing |
| FR8 | Hot-plug detection and reaction | V4L2 connection monitoring; graceful disconnect handling | Working; re-attachment edge cases remain |
| FR9 | Human-readable device name mapping | YAML config: `"Main Capture Card"` → `/dev/v4l/by-id/...` | Working; no runtime editing |
| FR10 | All params from portable config file | `~/.config/project-x/config.yaml` at startup | Working; YAML only, no live reload |
| FR11 | Maintain state across restarts | Last-selected feed ID persisted in state file | Working |
| FR14 | Real-time telemetry (latency + device health) | JSONL telemetry output via stdout + file; P95/P99 support | Working; benchmark infrastructure fixed in Story 11.6 |

### ⚠️ Partially Delivered

| FR | Requirement | What Was Built | Gap |
|----|-------------|----------------|-----|
| FR12 | Synchronized audio playback with drift correction | Audio capture + playback via cpal; end-to-end latency ≤20ms | **No A/V sync.** Original PRD called for drift detection within ±10ms. Audio runs independently. |

### ❌ Not Delivered (Post-MVP, correctly deferred)

| Feature | Phase | Status Notes |
|---------|-------|--------------|
| Interactive Configuration Mode (`c` key with on-screen setup) | Phase 2 | Correctly deferred — no implementation in Epics 1–12 |
| System tray / daemon integration | Phase 2 | Correctly deferred |
| Preview system during configuration | Phase 2 (desired enhancement) | Deferred |
| Advanced automation & intelligent device discovery | Phase 3 | Not started |
| Multi-monitor orchestration and complex layout profiles | Phase 3 | Not started |

---

## What Was Built (Beyond Original PRD Scope)

The following capabilities were added during implementation but were not in the original PRD:

1. **GPU-accelerated frame pipeline** (Epic 6) — wgpu-based rendering with shader pipelines
2. **Per-feed YUV color matrix selection** (Epic 9 + May sessions) — BT.601 for MJPEG/MacroSilicon, BT.709 for NV12/Elgato
3. **YUV color range auto-detection** (May sessions) — detects Limited vs Full range from Y plane data
4. **Brightness/contrast controls** (May sessions) — configurable per-device
5. **Screenshot capture** (`Ctrl+S`, GPU readback + PNG encoding, configurable output dir) — May sessions
6. **Performance optimizations** (Epic 8) — swscale context caching, buffer pooling, bind group caching, YUYV plane pooling, hot-path I/O removal
7. **CI pipeline** (Epic 11.5) — `cargo test`, clippy, fmt
8. **AppImage build target** (Epic 7.1)
9. **Hardware compatibility matrix** (Story 11.10)
10. **Crash recovery via systemd service** (Story 11.11)
11. **`--list-devices` CLI flag** (Story 11.3)
12. **Competitive analysis: Project X vs OBS latency** (Story 11.12)
13. **Config scaffolding on first run** (Story 11.2)

---

## Architecture — Final State

### Workspace Crates

| Crate | Purpose | Lines of Influence |
|-------|---------|-------------------|
| `project-x-types` | Shared types, FFmpeg type re-exports, BufferPool/FrameHandle | Zero internal deps |
| `project-x-config` | YAML config loading/validation (`serde_yaml_ng`, `dirs`) | Depends on: serde, serde_yaml_ng, dirs |
| `device_manager` | V4L2 enumeration, hot-plug monitoring, registry | Depends on: project-x-config, crossbeam |
| `core_pipeline` | Video capture → decode (FFmpeg 8.1) → convert → frame pipeline | Depends on: project-x-config, project-x-types, ffmpeg-next |
| `windowing` | winit + wgpu + egui windowing layer, shaders, input handling | Depends on: device_manager, project-x-config, crossbeam; also winit, wgpu, egui, glib, bytemuck, futures |
| `cli_interface` | Binary crate (`project-x`), wiring of all crates | Depends on everything — orchestration glue only |

### Dependency Graph
```
project-x-types
       │
   ┌───┴───────────┐
   ▼               ▼
project-x-config  core_pipeline     device_manager
                       │                ▲
                   cli_interface        │
                        │               │
                        ▼               │
                      windowing ─────────┘
```

### Technology Stack
- **Rust 2021 Edition** (workspace resolver `2`)
- **FFmpeg 8.1** (`ffmpeg-next`, `ffmpeg-sys-next` with `avdevice`)
- **wgpu 29** + **winit 0.30** + **egui 0.34**
- **cpal 0.17** (optional `audio` feature)
- **crossbeam 0.8**, **serde 1.0**, **serde_yaml_ng 0.10**
- **log 0.4** + **env_logger 0.11**, **glib 0.22**

---

## Known Unsafety Registry (Consolidated)

This replaces the ad-hoc "open AC" pattern. All known risks are tracked here:

### P0 — Critical
| Item | Location | Risk | Tracking Story/Source |
|------|----------|------|-----------------------|
| Device disconnect detection broken | `windowing/OSD` | Stale symlinks persist; error overlay never renders for hot-unplug users | Story 11-0 deferred AC |
| Kill command unreliable | `windowing/input`, `cli_interface/main.rs` | winit/GDK override signal handlers; `kill <PID>` leaves orphaned processes | May 26 session |
| Error count never resets on success | `core_pipeline/capture` | Death threshold permanently triggered after one early error | Deferred from Story 12-5 review |

### P1 — High
| Item | Location | Risk | Tracking Source |
|------|----------|------|-----------------|
| First-frame color glitch | `windowing/window.rs` | Wrong colors for 1–2 frames before auto-detection completes | May 26 session |
| swscale CPU path ignores YUV range | `core_pipeline/frame_converter.rs` | Limited-range frames get incorrect conversion through CPU path | May 30 investigation |
| NV12 decode path unverified | `core_pipeline/capture` | Unknown: may only use first frame of each buffer chunk | Project history #4 |

### P2 — Medium
- Duplicated `Stage` enum across `core_pipeline::telemetry` and `windowing::telemetry`
- Empty telemetry feature gate (`telemetry = []`)
- FrameConverter bounds check untested under panic=abort
- CI can't test GPU code path in Xvfb
- Disposable `spike-wgpu/` artifact in repo

### P3 — Low
- Config schema doesn't enforce `#[serde(deny_unknown_fields)]`
- FrameGuard::drop has no doc explaining `mem::forget` usage
- Sub-ms precision loss at non-standard frame rates (inherent limitation, documented)

---

## PRD v1 Status: Archived

**The original PRD (`prd.md`, April 10, 2026) is now superseded by this document.** It is retained in `_bmad-output/planning-artifacts/prd.md` for historical reference but should not be used as a planning document.

**Why:** Six material deviations occurred during implementation (Python→Rust, GTK4→winit+wgpu, scope expansion from ~5 to 12 epics, AppImage deployment, audio without sync, YAML-only config). The validation report from May 2026 rated the PRD's scoping discipline as "Weak" — confirmed by this reconciliation.

**Phase 2 planners should read:**
1. This `prd-final-state.md` (what exists now)
2. `close-out-retrospective.md` (lessons learned, debt, recommendations)
3. `prds/prd-project-x-2026-05-22/prd-v2-reconciliation.md` (detailed section-by-section delta)

---

*Document generated: 2026-07-04. This is the final state document for Phase 1 (MVP implementation). The original PRD is archived. Phase 2 planning should start from a clean baseline.*
