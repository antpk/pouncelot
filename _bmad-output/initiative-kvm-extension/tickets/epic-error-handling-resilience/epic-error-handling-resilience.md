---
type: epic
title: "Error Handling & Resilience"
parent: initiative-kvm-extension
covers: [R12]
sources: [_bmad-output/initiative-kvm-extension/archive-v6/kvm-extension-2026-07-04.md]
companions: []
after: [epic-input-forwarder-crate-foundation]
risk: low
---

# Error Handling & Resilience

## Description

Ensure KVM errors do not crash the application or disrupt the video pipeline.

## Outcome

Ensure KVM errors do not crash the application or disrupt the video pipeline.

## Requirements

- R1 (parent R12): Serial errors never crash Project X; graceful messages and auto-reconnect
- R2 (epic goal): Ensure KVM errors do not crash the application or disrupt the video pipeline.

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
