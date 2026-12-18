---
title: "V4L2 mode enumeration for the resolution and fps pickers"
type: feature
ticket: "9"
created: "2026-12-18"
status: done
hitl_pending: "make dev-test against a real card (no capture card on my-workstation)"
---

# Record — card modes (ticket 9)

- `device_manager/src/modes.rs`: `CardMode` + `mode_formats` /
  `mode_resolutions` / `mode_fps`.
- `core_pipeline::v4l2_capture::query_device_modes` (open O_NONBLOCK, ENUM
  ioctls only, fd closed on every path) and `flatten_modes`.
- `windowing/src/card_modes.rs`: `ModeCache` (one worker thread at a time,
  cached per by-id). The app injects the query in `main.rs`.
- Card editor offers Auto + the card's formats, sizes and rates; saved values
  the card doesn't list show "(not supported)"; presets when modes are not
  available. The card the active feed is streaming is never opened (only the
  active feed streams; by-id fixed at startup).
