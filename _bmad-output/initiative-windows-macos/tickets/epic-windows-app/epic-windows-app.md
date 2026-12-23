---
type: epic
title: "Windows App"
parent: initiative-windows-macos
covers: [R2, R3, R6, R7]
sources: [_bmad-output/initiative-windows-macos/research-platform-readiness.md]
after: [epic-portable-code]
risk: medium
---

# Windows App

## Outcome

The owner unpacks Pouncelot on Windows, adds a source and works on it.

## Requirements

- **P2-REQ-01 — Start:** Pouncelot shall start on Windows 11 without a console window or developer tools, show the welcome page, and write its log to a file the user can find.
- **P2-REQ-02 — VNC and GameStream:** The user shall add, watch and control both, with GameStream sound.
- **P2-REQ-03 — Passwords:** Passwords shall be kept in Windows Credential Manager by default.
- **P2-REQ-04 — SPICE:** The user shall add, watch and control a SPICE server, with password and TLS.
- **P2-REQ-05 — Incus:** The user shall pick an Incus VM and watch it boot. No other program on the computer shall be able to use the carried connection.
- **P2-REQ-06 — System keys:** WHILE KVM is on and the window has focus, Alt+Tab and the Windows key shall go to the source and never stay stuck. Ctrl+Alt+Del cannot be caught.
- **P2-REQ-07 — Package:** The package shall hold every DLL it needs, with licence texts, and nothing it does not need.

## Design

- **First goal:** a plain folder with `pouncelot.exe` and its DLLs, tried in the `w11` VM. The VM may have no graphics card, so wgpu may use Windows' software renderer: good for function, useless for speed.
- **Incus:** GLib and spice-gtk can use a socket handed over with `spice_session_open_fd`. Candidate: a loopback TCP pair made by Pouncelot itself, checked to be its own two ends, so nothing keeps listening. The spike decides; the alternative is a Windows Unix socket.
- **System keys:** a low-level keyboard hook on its own thread, installed only while needed. It belongs behind the existing `InhibitBackend`.
- **Private DLLs:** MSYS2's spice-gtk brings GTK, USB and smartcard libraries. If they cannot simply be left out, build our own small version with the options in `scripts/build-spice-gtk.sh`.

## Boundaries

- Non-goal: capture cards and the CH9329 (epic 4), signing, automatic updates, Windows on ARM.
