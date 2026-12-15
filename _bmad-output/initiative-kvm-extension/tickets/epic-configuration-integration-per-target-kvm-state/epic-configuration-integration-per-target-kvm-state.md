---
type: epic
title: "Configuration Integration & Per-Target KVM State"
parent: initiative-kvm-extension
covers: [R3, R9]
sources: [_bmad-output/initiative-kvm-extension/archive-v6/kvm-extension-2026-07-04.md]
companions: []
after: [epic-input-forwarder-crate-foundation]
risk: low
---

# Configuration Integration & Per-Target KVM State

## Description

Enable per-target KVM configuration via YAML config file.

## Outcome

Enable per-target KVM configuration via YAML config file.

## Requirements

- R1 (parent R3): KVM is enabled or see-only per target, configured under a kvm block
- R2 (parent R9): Per-target KVM state is independent across target switches
- R3 (epic goal): Enable per-target KVM configuration via YAML config file.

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
