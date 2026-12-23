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

Runs on the owner's Intel Mac mini over SSH (decided 2026-12-23); renting an Apple Silicon Mac waits. Allowed there: one folder, `~/pouncelot-dev`, with Rust, our libraries, the source and the builds. Not allowed without asking: sudo, Homebrew changes, VNC to the Mac or input to it. The owner sits at the screen for the first start.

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

- **Libraries:** our own static builds of FFmpeg and OpenSSL, on every Mac: `scripts/build-macos-libs.sh`, pinned in `scripts/macos-libs.lock`. The app then holds them inside the program and needs no Homebrew.
- **SPICE:** `scripts/build-macos-spice.sh` builds the spice-gtk of the Linux AppImage, with the same options, as static libraries, pinned in `scripts/macos-spice.lock`. The source is unchanged; one constant from a Linux header comes from a one-line stand-in. GStreamer is built without its plugin registry and GLib's module folder does not exist, so nothing is loaded from outside the app.
- **SPICE tests on the mini:** it has no QEMU. The ignored tests ran there against QEMU on the workstation, through a small stand-in program and an SSH tunnel (not in the repository). `p3_resize` fails there in a normal test build, because the unoptimised driver needs about 90 ms for a picture and the test allows 100; with `opt-level=3` for `spice_client` it passes. A very slow line gives the same short black picture after a resize on Linux too.
- **Checked by the owner on the mini (2026-12-23):** VNC with and without a password, and a SPICE machine with a password, picture and typing, and GameStream at 1080p with sound over HDMI. Also a desktop VM on a real Incus server; the test app has its own key for it, limited to one project, in `app-home/incus`.
- **Speed on the mini:** at 1080p60 in HEVC it skipped about 35 pictures a second (video channel full), because decoding is in software on a 2011 processor. Decoding on the graphics chip (VideoToolbox) is not built.
- **Quit:** macOS ends the process inside its own Quit (Command+Q, menu, Dock), before the normal shutdown: the stream then ended only by a timeout on the host. `windowing/src/mac_quit.rs` turns that Quit into the normal shutdown, except at logout. Checked on the mini with a hidden test program for all three. The owner then quit the real app with a stream running (2026-12-23): the host saw the disconnect in the same second.
- **Drawing:** wgpu draws through Metal on a Mac. The mini has none: its Intel HD Graphics 3000 (2011) never had a Metal driver, and macOS 15 runs there only through OpenCore Legacy Patcher. It does offer OpenGL 3.3, and wgpu draws correctly on it, offscreen, when we hand it the context (`wgpu::hal::gles::Adapter::new_external`, wgpu features `gles` and `angle`): a 1080p NV12 upload and draw took 16.9 ms in a debug build while the Mac was fully busy. wgpu's default limits are too high for it; `downlevel_webgl2_defaults` works. Not tried: showing the picture in a window, and egui. So the mini builds and tests everything but the window, unless story 6 is done.
- **Commands:** `scripts/test-macos.sh my-mac-mini [cargo arguments]` from Linux; `scripts/cargo-macos.sh` on the Mac.
- macOS keeps Cmd+Tab and other system shortcuts unless the user grants Accessibility rights. The first version does not ask for them.
- The Incus bridge refuses socket paths of 100 bytes or more. The usual macOS temp folder gives about 70, so it should fit.
- GLib runs on its own thread and must never start GTK. GLib and GStreamer must not load plugins from outside the app.

## Boundaries

- Non-goal: capture cards and the CH9329 (epic 4), the App Store, paid signing.
