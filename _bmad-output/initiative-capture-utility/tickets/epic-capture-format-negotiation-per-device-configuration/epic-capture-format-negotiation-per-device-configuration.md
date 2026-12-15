---
type: epic
title: "Capture Format Negotiation & Per-Device Configuration"
parent: initiative-capture-utility
covers: [R10]
sources: [_bmad-output/initiative-capture-utility/archive-v6/capture-utility-epic-9.md]
companions: []
after: []
status: done
risk: low
---

# Capture Format Negotiation & Per-Device Configuration

## Description

Replace the hardcoded YUYV 1080p path with runtime V4L2 format negotiation and per-device resolution/format config.

## Outcome

Replace the hardcoded YUYV 1080p path with runtime V4L2 format negotiation and per-device resolution/format config.

## Requirements

- R1 (parent R10): All parameters come from a portable config file
- R2 (epic goal): Replace the hardcoded YUYV 1080p path with runtime V4L2 format negotiation and per-device resolution/format config.

## Constraints

- None beyond the parent's.

## Done when

- Every story in this epic is done or dropped, as recorded in its plan.

## References

- parent — _bmad-output/initiative-capture-utility/initiative-capture-utility.md, section Requirements
- source — _bmad-output/initiative-capture-utility/archive-v6/capture-utility-epic-9.md

## Notes

- Assumption: Done when written from the epic goal during the v6→v7 migration (2026-12-15); v6 had no epic-level done criteria.
- Assumption: v6 had no FR coverage map; parent R lines were assigned from story headings and the PRD final-state FR table during migration.
