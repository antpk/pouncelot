---
type: story
title: "Cleanup all compiler warnings — make release = 0 warnings"
refined: true
hitl: false
risk: low
---

# Cleanup all compiler warnings — make release = 0 warnings

## Description

`make release` generates 37 compiler warnings across 4 crates:
- device_manager: 1 (unused variable)
- core_pipeline: 22 (dead constants, dead code, unused vars/imports, deprecated API)
- windowing: 13 (deprecated egui API, dead variables, unused fields)
- cli_interface: 1 (dead assignment)

## Requirements

Verify: see the acceptance criteria in `story-warning-cleanup-plan.md`.
