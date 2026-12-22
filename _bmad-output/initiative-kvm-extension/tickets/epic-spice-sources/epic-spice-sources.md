---
type: epic
title: "SPICE Sources and Incus VMs"
parent: initiative-kvm-extension
covers: [R18, R20, R21]
invariants: [INV-1, INV-2, INV-3, INV-4, INV-5]
sources: [_bmad-output/initiative-kvm-extension/proposal-connection-source-plugins.md]
companions: []
after: []
refined: true
risk: high
---

# SPICE Sources and Incus VMs

## Description

A general SPICE driver: it connects to any SPICE server by address, and to Incus VMs through the Incus API. Incus VMs show from the first firmware screen, so the user can watch them boot and repair them.

## Outcome

The user picks a VM from a list, or types a SPICE server's address, and watches and controls it, including while it boots.

## Invariants

- **INV-1 — Event loop stays free:** Network, login and decoding work shall never run on the winit event-loop thread.
- **INV-2 — No stale input:** Input queued for one connection shall never reach a later connection.
- **INV-3 — Secrets stay out of logs:** Passwords, tokens and private keys shall never appear in logs, errors or the overlay.
- **INV-4 — Existing sources unchanged:** Existing capture-card and GameStream configs shall load and behave as before.
- **INV-5 — CH9329 config untouched:** No story shall send CH9329 configuration or change that code path.
- **INV-6 — SPICE is not Incus:** The SPICE driver shall work without Incus, which only the Incus route uses.

## Requirements

- **E10-REQ-01 — Packaged:** The AppImage shall start on SteamOS and open a SPICE source without installing anything on the host.
- **E10-REQ-02 — Any server:** WHEN the user gives a host and port, Project X shall show that SPICE server's screen.
- **E10-REQ-03 — Password and encryption:** The SPICE driver shall support password login, a TLS port and a custom CA certificate.
- **E10-REQ-04 — Failure reason:** IF a server is unreachable, refuses login or has an untrusted certificate, THEN the overlay shall say which.
- **E10-REQ-05 — Control:** WHILE KVM is on, Project X shall send keys as scancodes, plus pointer, buttons and wheel, to the SPICE server.
- **E10-REQ-06 — Pointer modes:** The SPICE driver shall follow the server's choice of absolute or relative pointer.
- **E10-REQ-07 — Reconnect cleanly:** IF a SPICE connection drops, THEN Project X shall reconnect automatically and release all keys and buttons first.
- **E10-REQ-11 — Pointer visible:** WHILE a SPICE source is shown, the remote pointer shall be visible, also when the server sends it separately from the picture.
- **E10-REQ-08 — Pick a VM:** The settings panel shall list the VMs on each Incus server this machine trusts, with running state.
- **E10-REQ-09 — Watch it boot:** WHEN a selected Incus VM starts or restarts, Project X shall show its screen from firmware onwards.
- **E10-REQ-10 — Incus trouble explained:** IF a VM is stopped, its console is in use or Incus refuses access, THEN the overlay shall say which.

## Story Coverage Matrix

| Story | Slice | Requirements Covered | Binding Invariants |
| --- | --- | --- | --- |
| **1** | Spike: the library in the AppImage | E10-REQ-01 | INV-5 |
| **4** | SPICE driver, view only | E10-REQ-02, 03, 04, 11 | INV-1, INV-3, INV-6 |
| **2** | Watch any SPICE server | E10-REQ-01, 02, 03, 04, 07 | INV-1, INV-3, INV-4, INV-6 |
| **5** | Control any SPICE server | E10-REQ-05, 06, 07 | INV-1, INV-2, INV-5, INV-6 |
| **3** | Pick an Incus VM and watch it boot | E10-REQ-08, 09, 10 | INV-1, INV-3, INV-6 |

## Design

- Library: `spice-client-glib` 0.8.0, bindings to C spice-gtk. The pure-Rust `spice-client` 0.2.0 failed the spike and is rejected. Results are in the proposal; working code is in `spike-spice/` (never depend on it).
- New crate `spice_client`. The library needs a GLib main loop, so it gets its own thread. The spike ran it on the main thread, so prove the background thread first.
- Frames arrive as 32-bit xRGB in a full screen image with change notifications. Bytes are B, G, R, unused: swap red and blue and set alpha to 255 for the RGBA path from story 9.1. SPICE sends the pointer on its own channel, so draw it into the outgoing copy when the server does not.
- Input reuses the connection-number and release rules from story 9.3.
- Config: one `spice:` block with either `host`/`port`/`tls_port` or `incus: { remote, instance }`, never both. Passwords use the store built in story 9.2 (keyring by default, private file as an option).
- Incus route: `POST /1.0/instances/{name}/console` with type `vga`, then one control websocket held open for the whole session plus one websocket per SPICE channel. Reuse the machine's Incus client files in `~/.config/incus` and pin the server certificate. my-desktop has these files but no `incus` command, so never call it.
- `force` would throw out another console viewer. Never send it without asking the user.

## Done when

- From the AppImage on my-desktop, the owner picks an Incus VM, starts it elsewhere and sees the firmware logo, boot loader and desktop.
- The owner types and clicks in that VM and in a SPICE server that has nothing to do with Incus.
- Restarting the VM reconnects without stuck keys.

## Boundaries

- Non-goal: starting, stopping or creating VMs from Project X.
- Non-goal: USB redirection, smartcards, folder sharing, sound and clipboard.
- Touch point: settings panel source editors — a SPICE editor and VM picker are added; owner: epic-in-app-configuration

## References

- parent — _bmad-output/initiative-kvm-extension/initiative-kvm-extension.md, section Requirements
- design — _bmad-output/initiative-kvm-extension/proposal-connection-source-plugins.md
- spike code — spike-spice/

## Notes

- Decision: 2026-12-20 — SPICE must work with any server, not only Incus (owner).
- Decision: 2026-12-20 — the packaging spike needs no other story and can run beside epic 9, because it can still change the library choice. It waits for the rename (_bmad-output/plan-rename-pouncelot.md), which edits the same AppImage script and file names.
- Decision: 2026-12-20 — stories are built straight from this epic and their entries, as in epic 8; no separate story files.
- Decision: 2026-12-20 — reviewed by Helium and Opus before building. Story 2 was split into the driver (4), watching it in the app (2) and controlling it (5). Build order: 1, 4, 2, 5, 3.
- Decision: 2026-12-20 — not adopted from the review: a local lock so two windows cannot open one console. The server already says a console is in use, and a local lock would miss viewers on other machines.
- To check in story 1: spice-gtk is LGPL, so the AppImage must ship its licence text and say where its source is.
- Assumption: the Incus client files on my-desktop are already trusted by the server; not tested.
- Parked: `.vv` connection files, which Proxmox and others hand out.
