---
type: epic
title: "Network Video Feed"
parent: initiative-remote-stream
covers: [R3]
sources: [_bmad-output/initiative-remote-stream/initiative-remote-stream.md]
companions: [_bmad-output/initiative-remote-stream/architecture-remote-stream.md]
after: [epic-gamestream-foundation]
risk: high
---

# Network Video Feed

## Description

Turn a paired host into a live video feed. A session thread owns the blocking `LiStartConnection`/`LiStopConnection` lifecycle with panic-safe `extern "C"` callback trampolines; `GameStreamProvider` implements `VideoCaptureProvider`, feeding decoded frames through ffmpeg-next into the existing PoolBuffers; `cli_interface` wires feed switching so a gamestream device streams on switch-to and stops (without cancelling) on switch-away.

## Outcome

Switching to a gamestream-configured feed shows live video from the Sunshine host within seconds; switching away stops the session without cancelling the host app; V4L2 feeds are unaffected.

## Requirements

- R1 (parent R3): host launch/resume via /launch and /resume with the full query; session start/stop via LiStartConnection/LiStopConnection on a dedicated thread, one at a time.
- R2 (parent R3): decoded video reaches the renderer through the existing VideoCaptureProvider → PoolBuffer path; decode errors request IDR recovery.
- R3 (parent R3): feed-switch lifecycle: start/resume on switch-to, stop without cancel on switch-away; BT.709 limited color defaults.

## Constraints

- AGENTS.md: no `.unwrap()` in production code (especially FFmpeg device/decode calls — propagate with `?`); `log` not `println!` in library crates; one file per module; deps in member Cargo.toml; keep the winit event-loop hot path non-blocking; use ffmpeg-next bindings, never shell out to the ffmpeg CLI; never write CH9329 config.
- moonlight-common-c holds one global connection per process — exactly one network feed streams at a time (Sunshine one-client rule).
- Callbacks crossing FFI must never unwind and never block.

## Done when

- Every story in this epic is done, as recorded in its plan.
- Live video verified against the user's real Sunshine host (story 2.3).

## References

- parent — _bmad-output/initiative-remote-stream/initiative-remote-stream.md, section Requirements
- architecture — _bmad-output/initiative-remote-stream/architecture-remote-stream.md, sections "Session lifecycle" and "Video path"

## Notes

- Assumption: story ids are 1-based within each epic (story 2.1 = entry id 1).
- Assumption: the session thread surfaces status events on a channel consumed later by the overlay (story 5.1).