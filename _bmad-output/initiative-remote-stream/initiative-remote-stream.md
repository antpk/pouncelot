---
type: initiative
title: "Remote Stream — Sunshine/GameStream hosts as Project X feeds (Phase 3)"
sources: [conversation 2026-12-16 (user decisions recorded under Decisions)]
companions: [_bmad-output/initiative-remote-stream/architecture-remote-stream.md]
after: []
risk: high
---

# Remote Stream — Sunshine/GameStream hosts as Project X feeds (Phase 3)

## Description

The user already reaches two machines through Sunshine + Moonlight. This initiative makes a Sunshine host a first-class Project X feed: Project X pairs with the host, streams an app (default "Desktop") into the existing wgpu window, plays the stream's audio, and forwards keyboard and mouse over the network. Network feeds sit alongside the V4L2 capture-card feeds and are switched with the same 0–9 / Tab keys.

## Outcome

The user watches and controls both Sunshine machines from the Project X window, without running Moonlight, and can switch which app a host streams from an on-screen menu.

## Decisions (user, 2026-12-16)

- D1: Link moonlight-common-c (GPL-3.0) through Rust FFI. Project X becomes GPL-3.0.
- D2: One feed per host. The host's app is chosen from an on-screen overlay menu; the default app is "Desktop" and is configurable per host in config.yaml.
- D3: Network feeds are added alongside existing V4L2 feeds; nothing about V4L2 or CH9329 changes behaviour.
- D4: Milestone scope: pairing, video, keyboard/mouse over the network, stream audio, multi-app menu.

## Requirements

- R1: Pair Project X with a Sunshine host using a PIN the user types into Sunshine's web UI; the client identity and pinned host certificate persist across restarts.
- R2: A config device with a `gamestream` block is a network feed: host, optional ports, default app, resolution, fps, bitrate, codec. Existing configs load unchanged.
- R3: Switching to a network feed starts (or resumes) the stream; its video is decoded with FFmpeg (H.264 and HEVC; AV1 if the decoder exists) and shown through the existing renderer.
- R4: Keyboard and mouse are forwarded to the active network feed's host when KVM forwarding is toggled on (same triple-Ctrl gesture), with absolute mouse positioning mapped to the video rectangle, plus buttons and scroll.
- R5: The stream's Opus audio plays through the existing audio output when that feed is active (feature `audio`).
- R6: An overlay menu lists the host's apps (from /applist, filtered/ordered by config if given) and switches the streamed app.
- R7: Network errors (host offline, not paired, stream lost) never crash Project X or stall the event loop; the overlay shows status and the stream reconnects with backoff.
- R8: The build (native, podman image, AppImage) includes moonlight-common-c and its runtime deps (OpenSSL, expat, libopus); the repo declares GPL-3.0.

## Constraints

- AGENTS.md conventions apply: one file per module, no `.unwrap()` in production, `log` not println in libraries, deps in member crates, `audio` feature gating, non-blocking event loop.
- No CH9329 config writes (SET_PARA_CFG) anywhere in this work.
- Never edit `~/.config/project-x/` or replace the AppImage on my-desktop without asking.
- Real-host verification needs the user's Sunshine hosts; never mock the protocol in place of a real test (unit tests on parsing/mapping are fine).

## Epics

1. epic-gamestream-foundation — moonlight_sys FFI crate, GPL licence, build deps; config schema; HTTP client + pairing + `project-x pair` CLI. (R1, R2, R8)
2. epic-network-video-feed — launch/resume/cancel, LiStartConnection session with callbacks, FFmpeg decode provider, feed-switch lifecycle. (R3)
3. epic-network-input — input-backend abstraction in windowing; GameStream backend (VK key mapping, absolute mouse, buttons, scroll). (R4)
4. epic-network-audio — Opus decode into the audio pipeline. (R5)
5. epic-app-menu-and-resilience — overlay app menu, status indicators, reconnect/backoff, packaging + manual test checklist. (R6, R7, R8)

## Done when

- Every story is done per its plan, and the user has verified pairing, video, input, audio and app switching against their real Sunshine hosts.
