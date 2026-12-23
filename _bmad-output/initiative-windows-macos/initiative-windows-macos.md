---
type: initiative
title: "Pouncelot on Windows and macOS (Phase 4)"
sources: [_bmad-output/initiative-windows-macos/research-platform-readiness.md]
companions: []
after: []
risk: medium
---

# Pouncelot on Windows and macOS (Phase 4)

## Description

Pouncelot runs only on Linux. This initiative makes the same code build and run on Windows and macOS, starting with the sources that come over the network. Capture cards and the CH9329 follow, because they need new code on each system.

## Outcome

The owner opens Pouncelot on a Windows PC or a Mac and watches and controls the same VNC, GameStream and SPICE machines as on Linux.

## Requirements

- R1: The whole workspace compiles for Windows and macOS. A check catches breaks: the full workspace for Windows, and for macOS the crates without C code (the rest can only be compiled on a Mac).
- R2: On Windows, VNC and GameStream sources can be added, watched and controlled.
- R3: On Windows, SPICE servers and Incus VMs can be added, watched and controlled.
- R4: On macOS, VNC and GameStream sources can be added, watched and controlled.
- R5: On macOS, SPICE servers and Incus VMs can be added, watched and controlled.
- R6: Passwords and private keys are protected at least as well as on Linux, using each system's own password store.
- R7: Pouncelot installs without developer tools: a folder or installer on Windows, an app on macOS.
- R8: Capture cards and the CH9329 work on both systems.

## Invariants

- **INV-1 — Linux unchanged:** Linux builds shall behave, look and store files exactly as before.
- **INV-2 — CH9329 config untouched:** No story shall send CH9329 configuration or change that code path.
- **INV-3 — Secrets stay private:** Passwords and keys shall never appear in logs, or in files that other users of the computer can read.
- **INV-4 — Say what is missing:** IF a source kind does not work on this system yet, THEN Pouncelot shall say so in the overlay and keep running.
- **INV-5 — Event loop stays free:** Blocking work shall never run on the winit event-loop thread.

## Epics

| Epic | Outcome | Requirements |
|---|---|---|
| 1. Portable code | The workspace compiles for Windows and, as far as can be checked here, macOS; Linux is unchanged | R1, R6 |
| 2. Windows app | VNC and GameStream, then SPICE and Incus, on Windows | R2, R3, R6, R7 |
| 3. macOS app | The same on the Mac | R1, R4, R5, R6, R7 |
| 4. Capture cards and KVM | Cards and the CH9329 on both | R8 |
| 5. Downloads | GitHub builds all three; the Linux one starts on common distributions | R7 |

## Decisions for the owner

- **D1 — Which Mac?** The Mac mini is Intel. Recommended: build for Apple Silicon only if there is, or will be, such a Mac; otherwise do Windows first and leave epic 3 until then. An Intel build is possible, but we would build and maintain every library ourselves for a processor Apple, Homebrew and GitHub are all dropping.
- **D2 — Tools:** may the agent add the Rust targets for Windows and macOS (rustup), and unpack MSYS2's Windows libraries into `~/.cache/pouncelot-dev/`? No system packages, no sudo; the compiler is already there. Without this the Linux half of epic 1 can be built, but nothing proves that it compiles for Windows.
- **D3 — Windows test machine:** may the agent start the `w11` VM and run test builds in it? Is there a real Windows PC for judging speed, and may a test build create its settings there?
- **D4 — GitHub:** may a Windows check run on GitHub for every pull request? It runs on a Linux runner. The cost in minutes is measured first (story 1.15), so this can wait.
- **D5 — Signing (later, epics 2 and 3):** without paid certificates, Windows and macOS warn on first start. Recommended: unsigned while only the owner uses it.
- **D6 — What comes first:** epic 1 here, or story 1 of epic 11 (one interface for RDP and the other sources)? Both change the start code in `cli_interface`, so not at the same time. Recommended: epic 1 here first, since it is smaller and epic 11 is then written portable from the start.

Answers of 2026-12-23: D2, D3 and D6 yes (epic 1 here comes before epic 11). D1: Intel first, on the owner's Mac mini; renting an Apple Silicon Mac waits. Pouncelot is for a newer Mac in the end (owner, 2026-12-23); the mini is for building and testing. D4 and D5 are open.

## Design choices

- **Windows toolchain: `x86_64-pc-windows-gnullvm` with MSYS2 CLANG64 libraries.** All the C libraries exist there in the versions we already use, both sides use the same C runtime, and clang and lld build it from Linux. Not `-gnu`: its C runtime differs from MSYS2's. Not MSVC: no ready GLib and spice-gtk set. Story 1.1 proves it.
- **Gate, do not abstract.** Linux code keeps its files and gets a `cfg`. A small stub or a per-system function sits beside it only where a caller needs one. No new "platform" crate.
- **One settings folder per system.** Linux keeps its paths. Windows uses `%LOCALAPPDATA%\Pouncelot`, which is never copied to a server; macOS uses `~/Library/Application Support/pouncelot`.
- **SPICE stays a normal dependency** as long as every target has the library. On macOS that is our own static build (`scripts/build-macos-spice.sh`, story 3.4).

## Constraints

- This work sits on top of epic 10 (SPICE and Incus), which is not merged. It merges after epic 10.
- Story 1 of epic 11 (one interface for network sources) rewrites the same parts of `cli_interface`. Never both at once; the order is D6.
- `Cargo.lock`: `bindgen` must keep using `syn` 2.0.117. Check the lock file after every dependency change.

## Done when

- The owner has used VNC, GameStream and SPICE sources on Windows and on the chosen Mac.
- A check run on every change compiles the Windows target.
- The Linux AppImage behaves as before.

## Notes

- 2026-12-23: created. Research: `research-platform-readiness.md`. The order "network sources first" was checked, not assumed.
- 2026-12-23: revised after two reviews: Windows toolchain changed to gnullvm, epic 1 split into smaller tickets with corrected order, secrets fail closed on Windows until story 2.10.
- 2026-12-23: stories 1.1, 1.13, 1.14 (all but the AppImage) and 1.16 done: the whole workspace links for Windows. Result in the research file.
- 2026-12-23: the app runs on Windows. Stories 2.9 and the private-file part of 2.10 done ahead of 2.1, because the tests asked for them; 2.1 still needs a real VNC machine.
- 2026-12-23: checked by the owner: typing and mouse on the Mac from the Windows version, and a capture card with a changed format on my-desktop. Backlog: sound on Windows (needs a real PC). Windows zip built (story 2.8, without the check on a clean Windows). Epic 5 added.
- 2026-12-23: epic 3 started on the mini. It has Apple's command line tools and 188 GB free, but no Metal, so the program can be built there and cannot draw its window (epic 3, Design).
- 2026-12-23: story 3.1 done: the workspace builds on the mini and its tests pass there (1,746; one clipboard test depended on timing and was changed, not yet run again on the Mac). Stories 3.3 (Keychain), 3.5 (the app) and 3.6 (OpenGL) are written; no window has been opened yet. Building the test app takes about 18 minutes there. Waits for the owner's first start at the Mac's screen.
- 2026-12-23: first start on the mini by the owner. VNC without and with a password worked against a small test server on the mini itself; the password came back from the Keychain after a restart. Drawn through OpenGL, about 27 of the server's 30 pictures a second, no errors or crash. Not tested yet: a VNC computer over the network (macOS asks for local network access), GameStream, sound, Metal, Apple Silicon.
