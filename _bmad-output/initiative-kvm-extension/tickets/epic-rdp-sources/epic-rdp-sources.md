---
type: epic
title: "RDP Sources"
parent: initiative-kvm-extension
covers: [R19, R20, R21]
invariants: [INV-1, INV-2, INV-3, INV-4, INV-5]
sources: [_bmad-output/initiative-kvm-extension/proposal-connection-source-plugins.md]
companions: []
after: []
refined: true
risk: medium
---

# RDP Sources

## Description

Windows machines become sources over Remote Desktop. The shared driver interface is drawn from the working VNC and SPICE drivers first, and RDP is then the test of it.

## Outcome

The user works on a Windows machine over RDP from Project X, and adding another connection type no longer means edits across the whole app.

## Invariants

- **INV-1 — Event loop stays free:** Network, login and decoding work shall never run on the winit event-loop thread.
- **INV-2 — No stale input:** Input queued for one connection shall never reach a later connection.
- **INV-3 — Secrets stay out of logs:** Passwords, tokens and private keys shall never appear in logs, errors or the overlay.
- **INV-4 — Existing sources unchanged:** Existing capture-card and GameStream configs shall load and behave as before.
- **INV-5 — CH9329 config untouched:** No story shall send CH9329 configuration or change that code path.

## Requirements

- **E11-REQ-01 — One driver interface:** Each network source kind shall supply video, input, status and capabilities through one shared interface.
- **E11-REQ-02 — Ask for abilities:** Window, menu and reconnect code shall ask a source's capabilities instead of testing for a named kind.
- **E11-REQ-03 — Watch Windows:** WHEN the user selects an RDP source, Project X shall log in and show the Windows desktop.
- **E11-REQ-04 — Trust on first use:** WHEN a Windows machine is first connected, Project X shall ask the user to trust its certificate, then remember it.
- **E11-REQ-05 — Changed certificate:** IF a trusted machine's certificate changes, THEN Project X shall refuse to connect and say why.
- **E11-REQ-06 — Control:** WHILE KVM is on, Project X shall send keys as scancodes, plus pointer, buttons and wheel, over RDP.
- **E11-REQ-07 — Failure reason:** IF Remote Desktop is off, unreachable or refuses login, THEN the overlay shall say which.
- **E11-REQ-08 — Reconnect cleanly:** IF an RDP connection drops, THEN Project X shall reconnect automatically and release all keys and buttons first.
- **E11-REQ-09 — Add and edit:** The settings panel shall add, edit and remove an RDP source without hand-editing YAML.
- **E11-REQ-10 — Screen lock notice:** WHEN the user edits an RDP source, the panel shall state that connecting locks the machine's own screen.
- **E11-REQ-11 — Pointer visible:** WHILE an RDP source is shown, the remote pointer shall be visible in the picture.
- **E11-REQ-12 — Taken over:** IF Windows ends the connection because someone else logged in, THEN Project X shall say so and wait for the user instead of reconnecting.

## Story Coverage Matrix

| Story | Slice | Requirements Covered | Binding Invariants |
| --- | --- | --- | --- |
| **1** | One interface for network sources | E11-REQ-01, 02 | INV-1, INV-2, INV-4, INV-5 |
| **2** | Work on a Windows machine over RDP | E11-REQ-03, 04, 05, 06, 07, 08, 09, 10, 11, 12 | INV-1, INV-2, INV-3, INV-4 |

## Design

- Interface: `open(cfg, ctx)` returns the video provider and a status stream; the input sink follows the epic 9 rules; capabilities are a plain struct (absolute mouse, audio, app list, device claim, auto-reconnect). Shape it from what GameStream, VNC and SPICE really share, and leave out anything only one uses.
- RDP library: IronRDP (`ironrdp` 0.19.0, `ironrdp-client` 0.3.0). It keeps a full RGBA image and takes scancodes; `release_all` is in the `ironrdp-input` crate (checked in 0.10.0). Both crates are pre-1.0, so pin exact versions. It needs tokio on the driver's own thread.
- Certificate pinning follows the GameStream host precedent in `gamestream_client`.
- Windows 11 allows one session at a time. Two windows that both reconnect automatically would keep throwing each other out, hence E11-REQ-12.
- Connecting over RDP locks the machine's own screen, so a SPICE view of the same VM then shows the lock screen. Say so in the source editor.

## Done when

- The owner logs into the Windows 11 VM over RDP from Project X and works in it with keyboard and mouse.
- Adding RDP changed only its own crate, its config block, its editor and the place where drivers are registered; the PR lists any exception.
- Capture cards, GameStream, VNC and SPICE behave as before.

## Boundaries

- Non-goal: sound, clipboard, drive sharing and Remote Desktop gateways.
- Non-goal: runtime-loaded or third-party plugins.
- Touch point: settings panel source editors — an RDP editor is added; owner: epic-in-app-configuration

## References

- parent — _bmad-output/initiative-kvm-extension/initiative-kvm-extension.md, section Requirements
- design — _bmad-output/initiative-kvm-extension/proposal-connection-source-plugins.md

## Notes

- Decision: 2026-12-20 — RDP comes last on purpose: if it still needs edits all over the app, the interface is wrong.
- Decision: 2026-12-20 — one Windows VM reachable by SPICE and RDP is two sources for now.
- Decision: 2026-12-20 — stories are built straight from this epic and their entries, as in epic 8; no separate story files.
