---
type: initiative
title: "Capture Utility — ultra-wide low-latency capture (Phase 1)"
sources: [_bmad-output/initiative-capture-utility/prd-capture-utility-mvp-final-state/prd-capture-utility-mvp-final-state.md]
companions: [_bmad-output/initiative-capture-utility/architecture-capture-utility/architecture-capture-utility.md, _bmad-output/initiative-capture-utility/ux-capture-utility/ux-capture-utility.md]
after: []
status: done
risk: low
---

# Capture Utility — ultra-wide low-latency capture (Phase 1)

## Description

Project X Phase 1: a Linux capture utility that shows V4L2 capture cards in a decorationless, GPU-rendered window with direct-access switching, persistent device mapping and portable config. Closed out in July 2026 (see project-closure).

## Outcome

A single operator switches between capture feeds instantly with sub-15ms pipeline latency and no on-screen chrome.

## Requirements

- R1 (FR1): Numeric key [0-9] switches directly to a feed
- R2 (FR2): Sequential feed cycling by keys and mouse
- R3 (FR3): Double-tap q exits the application
- R4 (FR4): Window auto-positions to configured X/Y on startup
- R5 (FR5): Window auto-sets configured resolution on startup
- R6 (FR6): Decorationless window
- R7 (FR7): Persistent device identification via /dev/v4l/by-id
- R8 (FR8): Hot-plug detection and graceful reaction
- R9 (FR9): Human-readable device name mapping in config
- R10 (FR10): All parameters come from a portable config file
- R11 (FR11): Last-selected feed persists across restarts
- R12 (FR12): Synchronized audio playback with drift correction
- R13 (FR14): Real-time telemetry (latency and device health)

## Constraints

- Workspace crates: project-x-types, device_manager, core_pipeline, windowing, cli_interface (see architecture).
- All builds and tests run through the Makefile, never raw cargo on the host.

## Done when

- All twelve epics are done (story 12.4 dropped), as project-closure records.
- Every FR in the final-state PRD has at least one done story, except FR12 A/V sync, which is deferred to Phase 3+.

## References

- prd — _bmad-output/initiative-capture-utility/prd-capture-utility-mvp-final-state/
- brief — _bmad-output/initiative-capture-utility/product-brief-capture-utility/
- architecture — _bmad-output/initiative-capture-utility/architecture-capture-utility/
- design — _bmad-output/initiative-capture-utility/ux-capture-utility/
- closure — _bmad-output/initiative-capture-utility/project-closure/
- archive — _bmad-output/archive/prd.md, _bmad-output/archive/prd-project-x-2026-05-22/ (older PRD versions)

## Notes

- Decision: 2026-12-15 — v6→v7 migration; older PRD versions archived by the user's choice.
