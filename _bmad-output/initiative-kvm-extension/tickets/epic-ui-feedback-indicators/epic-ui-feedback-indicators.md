---
type: epic
title: "UI Feedback & Indicators"
parent: initiative-kvm-extension
covers: [R4, R8]
sources: [_bmad-output/initiative-kvm-extension/archive-v6/kvm-extension-2026-07-04.md]
companions: []
after: [epic-input-forwarder-crate-foundation]
risk: low
---

# UI Feedback & Indicators

## Description

Provide clear visual feedback for toggle states and connection status.

## Outcome

Provide clear visual feedback for toggle states and connection status.

## Requirements

- R1 (parent R4): Without a configured CH9329, Project X runs as a monitor with a non-blocking indicator
- R2 (parent R8): Brief auto-dismissing overlays confirm forwarding on and off
- R3 (epic goal): Provide clear visual feedback for toggle states and connection status.

## Constraints

- Serial I/O never blocks the video pipeline or the egui event loop (architecture).

## Done when

- Every story in this epic is done, as recorded in its plan.
- The behaviour is verified on real CH9329 hardware.

## References

- parent — _bmad-output/initiative-kvm-extension/initiative-kvm-extension.md, section Requirements
- architecture — _bmad-output/initiative-kvm-extension/architecture-kvm-extension/architecture-kvm-extension.md

## Notes

- Assumption: Done when written from the epic goal during the v6→v7 migration (2026-12-15).
- Assumption: v6 had no FR coverage map; parent R lines were assigned from the PRD and story text during migration.
- Waits on epic-input-forwarder-crate-foundation because: Story A.0 'Blocks all other KVM stories' (epics.md).
