---
type: epic
title: "Keyboard Forwarding"
parent: initiative-kvm-extension
covers: [R1, R5, R11]
sources: [_bmad-output/initiative-kvm-extension/archive-v6/kvm-extension-2026-07-04.md]
companions: []
after: [epic-input-forwarder-crate-foundation]
status: done
risk: low
---

# Keyboard Forwarding

## Description

Enable keyboard input forwarding from Project X to target via CH9329.

## Outcome

Enable keyboard input forwarding from Project X to target via CH9329.

## Requirements

- R1 (parent R1): Forward all standard HID boot keyboard keys and modifiers to the target via CH9329
- R2 (parent R5): Modifier combos work for boot and login screens
- R3 (parent R11): Keyboard and mouse work on BIOS/UEFI, Windows, Linux and macOS targets
- R4 (epic goal): Enable keyboard input forwarding from Project X to target via CH9329.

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
