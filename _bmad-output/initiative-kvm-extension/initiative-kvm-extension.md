---
type: initiative
title: "KVM Extension — keyboard and mouse control through CH9329 (Phase 2)"
sources: [_bmad-output/initiative-kvm-extension/prd-kvm-extension-2026-07-04/prd-kvm-extension-2026-07-04.md]
companions: [_bmad-output/initiative-kvm-extension/architecture-kvm-extension/architecture-kvm-extension.md, _bmad-output/initiative-kvm-extension/brief-test2-2026-07-04/brief-test2-2026-07-04.md]
after: []
status: in-progress
risk: low
---

# KVM Extension — keyboard and mouse control through CH9329 (Phase 2)

## Description

Pouncelot Phase 2 adds KVM: keyboard and mouse input from the Pouncelot window is forwarded to the captured target through a CH9329 serial HID bridge, toggled per target with a gesture.

## Outcome

An operator controls the machine they are watching — including boot and login screens — without a second keyboard, and turns it off instantly.

## Requirements

- R1 (FR1): Forward all standard HID boot keyboard keys and modifiers to the target via CH9329
- R2 (FR2): Forward mouse input in relative mode (movement, clicks, wheel)
- R3 (FR3): KVM is enabled or see-only per target, configured under a kvm block
- R4 (FR4): Without a configured CH9329, Pouncelot runs as a monitor with a non-blocking indicator
- R5 (FR5): Modifier combos work for boot and login screens
- R6 (FR6): KVM starts passive: connected but not forwarding until enabled
- R7 (FR7): A configurable triple-Ctrl gesture toggles forwarding, only with window focus
- R8 (FR8): Brief auto-dismissing overlays confirm forwarding on and off
- R9 (FR9): Per-target KVM state is independent across target switches
- R10 (NFR1): Keyboard latency <=5ms and mouse <=10ms to the serial port
- R11 (NFR2): Keyboard and mouse work on BIOS/UEFI, Windows, Linux and macOS targets
- R12 (NFR3): Serial errors never crash Pouncelot; graceful messages and auto-reconnect
- R13 (NFR4): input_forwarder exposes an extensible adapter interface
- R14 (2026-12-17): Every source (capture card or remote PC) and every config.yaml setting can be added, edited, reordered, disabled and removed from an in-app settings panel, without editing YAML
- R15 (2026-12-17): With no config file, Pouncelot starts on a welcome screen that creates config.yaml from detected devices, instead of writing a sample and exiting
- R16 (2026-12-17): The settings panel never writes CH9329 device configuration (no SET_PARA_CFG, no config sync)
- R17 (2026-12-20): A VNC server can be added as a source, watched and controlled
- R18 (2026-12-20): Any SPICE server can be added as a source, watched and controlled; Incus VMs are one way to reach one, and show from firmware boot
- R19 (2026-12-20): A Windows machine can be added as a source over RDP, watched and controlled
- R20 (2026-12-20): Connection types are drivers compiled into the app behind one shared interface, not runtime-loaded plugins
- R21 (2026-12-20): Keys and buttons held when a network source disconnects are released, and input from an old connection never reaches a new one

## Constraints

- New crate input_forwarder; structured errors (Result), not panic=abort, inside it (NFR3).
- All builds and tests run through the Makefile, never raw cargo on the host.

## Done when

- Keyboard and mouse forwarding work on BIOS/UEFI, Windows, Linux and macOS targets (NFR2).
- Keyboard latency <=5ms and mouse <=10ms to the serial port (NFR1).
- Serial disconnects never crash Pouncelot and reconnect automatically (NFR3).

## References

- prd — _bmad-output/initiative-kvm-extension/prd-kvm-extension-2026-07-04/
- brief — _bmad-output/initiative-kvm-extension/brief-test2-2026-07-04/
- architecture — _bmad-output/initiative-kvm-extension/architecture-kvm-extension/
- research — _bmad-output/initiative-kvm-extension/research-ch9329-kvm-integration/
- connection sources — _bmad-output/initiative-kvm-extension/proposal-connection-source-plugins.md
- readiness — _bmad-output/initiative-kvm-extension/kvm-implementation-readiness-check/, _bmad-output/initiative-kvm-extension/implementation-readiness-report-2026-07-05/

## Notes

- Decision: 2026-12-15 — v6 sprint-status.yaml listed every story backlog; the user chose to trust the build records (A.0, A.1, B.0, B.1, C.0 done) and keep the rest backlog.
- Open question: git history shows mouse capture, triple-Ctrl gesture and CH9329 config-from-YAML work; C.1, D.0, D.1 and F.x may be further along than their backlog status.
