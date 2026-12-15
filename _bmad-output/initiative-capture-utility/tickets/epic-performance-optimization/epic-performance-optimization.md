---
type: epic
title: "Performance Optimization"
parent: initiative-capture-utility
covers: []
sources: [_bmad-output/initiative-capture-utility/archive-v6/capture-utility-epic-8.md]
companions: []
after: []
status: done
risk: low
---

# Performance Optimization

## Description

Reduce CPU load from ~25-28% by eliminating per-frame allocation churn, caching heavy allocations, and removing hot-path I/O.

## Outcome

Reduce CPU load from ~25-28% by eliminating per-frame allocation churn, caching heavy allocations, and removing hot-path I/O.

## Requirements

- R1 (epic goal): Reduce CPU load from ~25-28% by eliminating per-frame allocation churn, caching heavy allocations, and removing hot-path I/O.

## Constraints

- None beyond the parent's.

## Done when

- Every story in this epic is done or dropped, as recorded in its plan.

## References

- parent — _bmad-output/initiative-capture-utility/initiative-capture-utility.md, section Requirements
- source — _bmad-output/initiative-capture-utility/archive-v6/capture-utility-epic-8.md

## Notes

- Assumption: Done when written from the epic goal during the v6→v7 migration (2026-12-15); v6 had no epic-level done criteria.
- Assumption: v6 had no FR coverage map; parent R lines were assigned from story headings and the PRD final-state FR table during migration.
