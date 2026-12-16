---
type: epic
title: "App Menu & Resilience"
parent: initiative-remote-stream
covers: [R6, R7, R8]
sources: [_bmad-output/initiative-remote-stream/initiative-remote-stream.md]
companions: [_bmad-output/initiative-remote-stream/architecture-remote-stream.md]
after: [epic-network-video-feed, epic-network-input, epic-network-audio]
risk: medium
---

# App Menu & Resilience

## Description

Surface what the network feed is doing and recover when it breaks: an overlay status line, reconnect with exponential backoff (1s→30s) on connection loss, and an overlay app menu over `/applist` for switching the streamed app. Then make the result shippable: AppImage carries the native libraries moonlight-common-c needs, docs cover the new config and pairing, and a manual real-host test checklist records how each feature is verified on real hardware.

## Outcome

The user can see feed status, survives host restarts without manual intervention, switches apps from an F9 menu, and the packaged AppImage pairs, streams, forwards input, and plays audio against their real Sunshine hosts.

## Requirements

- R1 (parent R7): overlay status line (Connecting / Streaming / Not paired / Host offline / Reconnecting) and reconnect with 1s→30s exponential backoff while the feed stays active.
- R2 (parent R6): overlay app menu (hotkey default F9, configurable) lists `/applist` fetched off-thread; switching app = /cancel + /launch + reconnect; config `apps` filter/order.
- R3 (parent R8): AppImage includes the needed libs; docs and a manual real-host test checklist ship with the repo.

## Constraints

- AGENTS.md: keep the winit event-loop hot path non-blocking — no disk I/O, no HTTP on the event-loop thread, no per-frame allocation; one file per module; no `.unwrap()` in production code; `log` not `println!` in library crates; deps in member Cargo.toml.
- Real-host verification uses the user's Sunshine hosts and must not be mocked in place of a real test.

## Done when

- Every story in this epic is done, as recorded in its plan.
- The manual real-host checklist passes on the user's Sunshine hosts (user-run).

## References

- parent — _bmad-output/initiative-remote-stream/initiative-remote-stream.md, sections Requirements and Done-when
- architecture — _bmad-output/initiative-remote-stream/architecture-remote-stream.md, sections "Overlay" and "Packaging"

## Notes

- Assumption: story ids are 1-based within each epic (story 5.1 = entry id 1).
- Assumption: the app-menu hotkey lives in InputConfig with default F9.