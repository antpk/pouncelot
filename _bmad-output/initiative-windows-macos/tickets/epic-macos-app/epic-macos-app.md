---
type: epic
title: "macOS App"
parent: initiative-windows-macos
covers: [R1, R4, R5, R6, R7]
sources: [_bmad-output/initiative-windows-macos/research-platform-readiness.md]
after: [epic-portable-code]
risk: high
---

# macOS App

Waits for the owner's decision D1 (which Mac). Every step runs on a Mac; nothing here starts, over SSH or otherwise, before the owner agrees.

## Outcome

The owner opens Pouncelot.app on the Mac and works on the same network sources.

## Requirements

- **P3-REQ-01 — Builds:** One command on the Mac shall build the workspace and run the tests.
- **P3-REQ-02 — Network sources:** The user shall add, watch and control VNC and GameStream sources, with GameStream sound.
- **P3-REQ-03 — SPICE and Incus:** The user shall add, watch and control SPICE servers and Incus VMs.
- **P3-REQ-04 — Passwords:** Passwords shall be kept in the Keychain by default.
- **P3-REQ-05 — App:** Pouncelot shall be a normal app holding its own libraries, needing no Homebrew.
- **P3-REQ-06 — Keys:** Command and Option shall reach the source as they do from Linux (Super and Alt).

## Design

- Libraries: Homebrew for development on Apple Silicon. On Intel, our own builds of FFmpeg and a small spice-gtk, with SPICE as an optional feature so VNC and GameStream do not wait for it.
- macOS keeps Cmd+Tab and other system shortcuts unless the user grants Accessibility rights. The first version does not ask for them.
- The Incus bridge refuses socket paths of 100 bytes or more. The usual macOS temp folder gives about 70, so it should fit.
- GLib runs on its own thread and must never start GTK. GLib and GStreamer must not load plugins from outside the app.

## Boundaries

- Non-goal: capture cards and the CH9329 (epic 4), the App Store, paid signing.
