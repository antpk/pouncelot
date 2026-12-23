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

- R1: The whole workspace compiles for Windows and macOS, and a check fails when a change breaks that.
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

## Decisions for the owner

- **D1 — Which Mac?** The Mac mini is Intel. Recommended: build for Apple Silicon only if there is, or will be, such a Mac; otherwise do Windows first and leave epic 3 until then. An Intel build is possible, but we would build and maintain every library ourselves for a processor Apple, Homebrew and GitHub are all dropping.
- **D2 — Tools:** may the agent build a separate podman image holding a Windows compiler, the Rust targets and MSYS2's libraries? Nothing is installed on the workstation itself; it needs a few GB of disk. Epic 1 cannot be checked without it.
- **D3 — Windows test machine:** may the agent start the `w11` VM and run test builds in it, and is there a real Windows PC for judging speed?
- **D4 — GitHub:** may a Windows check run on GitHub for every pull request? It would use the Linux runner and the image from D2, so it costs ordinary Linux minutes.
- **D5 — Signing (later, epics 2 and 3):** without paid certificates, Windows and macOS warn on first start. Recommended: unsigned while only the owner uses it.

## Design choices

- **Windows toolchain: `x86_64-pc-windows-gnu` with MSYS2 UCRT64 libraries, not MSVC.** All the C libraries exist there in the versions we already use, and it builds from Linux. Story 1.1 proves that Rust 1.95's target and the UCRT libraries link together; if not, the fallback is `x86_64-pc-windows-gnullvm` with MSYS2's CLANG64 set.
- **Gate, do not abstract.** Linux code keeps its files and gets a `cfg`. A small stub or a per-system function sits beside it only where a caller needs one. No new "platform" crate.
- **One settings folder per system.** Linux keeps its paths. Elsewhere everything lives under `dirs::config_dir()/pouncelot`.
- **SPICE stays a normal dependency** as long as every target has the library. It becomes an optional feature only if D1 chooses an Intel Mac.

## Constraints

- This work sits on top of epic 10 (SPICE and Incus), which is not merged. It merges after epic 10.
- Story 1 of epic 11 (one interface for network sources) rewrites the same parts of `cli_interface`. Finish epic 1 here before that story starts, or the other way round; never both at once.
- `Cargo.lock`: `bindgen` must keep using `syn` 2.0.117. Check the lock file after every dependency change.

## Done when

- The owner has used VNC, GameStream and SPICE sources on Windows and on the chosen Mac.
- A check run on every change compiles the Windows target.
- The Linux AppImage behaves as before.

## Notes

- 2026-12-23: created. Research: `research-platform-readiness.md`. The order "network sources first" was checked, not assumed.
