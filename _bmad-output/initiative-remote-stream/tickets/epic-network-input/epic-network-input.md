---
type: epic
title: "Network Input"
parent: initiative-remote-stream
covers: [R4]
sources: [_bmad-output/initiative-remote-stream/initiative-remote-stream.md]
companions: [_bmad-output/initiative-remote-stream/architecture-remote-stream.md]
after: [epic-gamestream-foundation, epic-network-video-feed]
risk: medium
---

# Network Input

## Description

Introduce an `InputSink` trait in `windowing` so input has two interchangeable backends: `Ch9329Sink` (the existing serial HID bridge, no behaviour change) and `GameStreamSink`, which forwards keyboard and mouse to the active network feed's host. `KvmManager` holds a boxed sink per target; the triple-Ctrl toggle gesture is unchanged.

## Outcome

With a network feed active and KVM toggled on, keys, absolute mouse (correctly positioned inside the letterboxed video), buttons and scroll reach the Sunshine host; CH9329 forwarding behaves exactly as before.

## Requirements

- R1 (parent R4): `InputSink` trait in windowing; `Ch9329Sink` preserves all existing behaviour; `KvmManager` uses it.
- R2 (parent R4): `GameStreamSink` maps winit KeyCode → Windows VK (unit-tested table), tracks modifiers, sends absolute mouse through the letterboxed video rect, buttons and high-res scroll.

## Constraints

- AGENTS.md: one file per module; no `.unwrap()` in production code; `log` not `println!` in library crates; never write CH9329 config (SET_PARA_CFG, config sync from YAML) — config writes have bricked the device; serial failures must never crash Project X or stall video; keep the winit event-loop hot path non-blocking.
- `LiSend*` calls only enqueue into moonlight-common-c — they are safe on the event-loop thread, but no other work may block there.

## Done when

- Every story in this epic is done, as recorded in its plan.
- Input forwarding verified against the user's real Sunshine host (story 3.2); CH9329 regression-checked on hardware.

## References

- parent — _bmad-output/initiative-remote-stream/initiative-remote-stream.md, section Requirements
- architecture — _bmad-output/initiative-remote-stream/architecture-remote-stream.md, section "Input path"

## Notes

- Assumption: story ids are 1-based within each epic (story 3.1 = entry id 1).
- Assumption: CH9329 stays the default sink for by_id devices; GameStreamSink is used only for gamestream devices.