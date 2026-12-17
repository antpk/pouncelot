---
type: epic
title: "Network Audio"
parent: initiative-remote-stream
covers: [R5]
sources: [_bmad-output/initiative-remote-stream/initiative-remote-stream.md]
companions: [_bmad-output/initiative-remote-stream/architecture-remote-stream.md]
after: [epic-gamestream-foundation, epic-network-video-feed]
risk: medium
---

# Network Audio

## Description

Decode the Opus audio stream from the GameStream session in the audio callbacks and deliver it into the existing `AudioPipeline` under the feed's name, so feed switching picks the right audio source exactly like a V4L2 device. All Opus/cpal code stays behind the `audio` feature gate.

## Outcome

With a network feed active, stream audio plays through the normal pipeline; switching feeds or away starts/stops audio correctly; builds without the `audio` feature are unaffected.

## Requirements

- R1 (parent R5): Opus stereo (2ch, 48 kHz) decoded in the audio callbacks into a RingBuffer registered with AudioPipeline under the feed name.
- R2 (parent R5): everything gated behind `#[cfg(feature = "audio")]`; audio callbacks never panic across FFI and never block.

## Constraints

- AGENTS.md: gate ALL `cpal` code behind `#[cfg(feature = "audio")]`; one file per module; no `.unwrap()` in production code; `log` not `println!` in library crates; callbacks crossing FFI never unwind and never block.

## Done when

- Every story in this epic is done, as recorded in its plan.
- Stream audio verified against the user's real Sunshine host.

## References

- parent — _bmad-output/initiative-remote-stream/initiative-remote-stream.md, section Requirements
- architecture — _bmad-output/initiative-remote-stream/architecture-remote-stream.md, section "Audio path"

## Notes

- Assumption: story ids are 1-based within each epic (story 4.1 = entry id 1).
- Assumption: audio rides on the same session as video — no separate audio session.