---
type: epic
title: "input_forwarder Crate Foundation"
parent: initiative-kvm-extension
covers: [R10, R13]
sources: [_bmad-output/initiative-kvm-extension/archive-v6/kvm-extension-2026-07-04.md]
companions: []
after: []
status: in-progress
risk: low
---

# input_forwarder Crate Foundation

## Description

Establish the new workspace crate and architecture for CH9329 serial communication.

## Outcome

Establish the new workspace crate and architecture for CH9329 serial communication.

## Requirements

- R1 (parent R10): Keyboard latency <=5ms and mouse <=10ms to the serial port
- R2 (parent R13): input_forwarder exposes an extensible adapter interface
- R3 (epic goal): Establish the new workspace crate and architecture for CH9329 serial communication.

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
