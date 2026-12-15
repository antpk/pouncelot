---
title: "Cleanup all compiler warnings — make release = 0 warnings"
type: feature
ticket: "story-warning-cleanup"
created: "2026-05-24"
status: draft
---

## Problem
`make release` generates 37 compiler warnings across 4 crates:
- device_manager: 1 (unused variable)
- core_pipeline: 22 (dead constants, dead code, unused vars/imports, deprecated API)
- windowing: 13 (deprecated egui API, dead variables, unused fields)
- cli_interface: 1 (dead assignment)

## Fixes

### device_manager (1 fix)
- `src/device.rs:69`: rename unused `e` to `_e` in match arm

### core_pipeline (22 fixes)
- `src/v4l2_capture.rs:1020`: remove unused import `video` from ffmpeg codec import
- `src/v4l2_capture.rs:102-256`: remove 7 dead V4L2 constants and struct definitions
- `src/v4l2_capture.rs:1150`: prefix unused `y_stride` with `_`
- `src/v4l2_capture.rs:1455`: prefix unused `yuyv_desc` with `_`
- `src/v4l2_capture.rs:1856`: add #[allow(unused_assignments)] for mjpeg_detected guard
- `src/audio.rs:454,533`: prefix unused `card_idx` with `_`
- `src/audio.rs:672,684,711,721`: replace deprecated `device.name()` → `device.description()`

### windowing (13 fixes)
- `src/window.rs:13`: remove unused import `ModifiersState as WinitModifiersState`
- `src/window.rs:798`: replace deprecated `ctx.run(...)` → `ctx.run_ui(...)`
- `src/window.rs:1029`: replace deprecated `wants_keyboard_input()` → `egui_wants_keyboard_input()`
- `src/window.rs:1234-1235`: add #[allow(unused_assignments)] for x/y scroll vars
- `src/window.rs:819`: remove unused `primitives` variable (destructure the call)
- `src/overlay.rs:258,528`: replace deprecated `screen_rect()` → `content_rect()`
- `src/renderer.rs`: fix unused bind_group variables and fields

### cli_interface (1 fix)
- `src/main.rs:600`: add #[allow(unused_assignments)] for audio_pipeline None init

## v6 record frontmatter

```yaml
title: 'Cleanup all compiler warnings — make release = 0 warnings'
type: 'refactor'
created: '2026-05-20'
status: 'draft'
priority: 'high'
```
