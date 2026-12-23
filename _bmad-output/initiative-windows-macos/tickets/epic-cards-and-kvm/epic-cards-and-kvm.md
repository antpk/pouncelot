---
type: epic
title: "Capture Cards and KVM"
parent: initiative-windows-macos
covers: [R8]
sources: [_bmad-output/initiative-windows-macos/research-platform-readiness.md]
after: [epic-windows-app]
risk: high
---

# Capture Cards and KVM

Not refined further until the Windows app runs: the spike below decides the shape.

## Outcome

A capture card and a CH9329 plugged into a Windows PC or a Mac work as they do on Linux.

## Requirements

- **P4-REQ-01 — Cards:** Pouncelot shall list cards with a name that stays the same after a restart, show their picture, and list their modes.
- **P4-REQ-02 — Delay:** The delay added over Linux shall be measured and shown to the owner before the approach is accepted.
- **P4-REQ-03 — Card sound:** Sound shall be matched to its card, or chosen by hand.
- **P4-REQ-04 — CH9329:** Serial ports shall be listed and usable. Nothing shall write CH9329 configuration.

## Design

- Candidates: FFmpeg's `dshow` and `avfoundation` inputs, which need little code, or the systems' own Media Foundation and AVFoundation, which give more control.
- `serialport::available_ports()` lists ports on both systems. The worker already takes any port name.
- macOS asks the user for camera permission, so this needs the app bundle of epic 3.
