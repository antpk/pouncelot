# Story 11.3: Add `--list-devices` CLI Flag

## Story
**ID:** 11.3
**Key:** 11-3-add-list-devices-cli-flag
**Title:** Add --list-devices CLI flag for hardware discovery
**Status:** ready-for-dev
**Priority:** P0 — Blocks internal alpha
**Estimated Effort:** Low (2–3h)
**Dependencies:** Story 11.2 (Config Scaffolding on First Run)

## Acceptance Criteria
- [ ] Running `project-x --list-devices` prints all detected V4L2 devices with their capabilities
- [ ] Output includes: device path, name, supported resolutions, supported formats, max framerates
- [ ] The program exits cleanly after printing (does not start video capture)
- [ ] If no devices are found, prints a helpful message (e.g., "No V4L2 devices detected. Check /dev/video* permissions.")
- [ ] All existing tests pass
- [ ] No config file is required to run this flag

## Description
After generating a sample config (Story 11.2), users need to discover their actual V4L2 device paths and capabilities to fill in the config correctly. Currently, there is no built-in way to list devices — users must manually check `/dev/video*` and experiment. This story adds a `--list-devices` CLI flag that queries all available V4L2 devices and prints their capabilities in a human-readable format.

### Output Format
```
Found 3 V4L2 devices:

[0] /dev/video0 — Elgato HD60 X (usb-1-2)
    Supported formats:
      - NV12 @ 1920x1080 (max 120fps), 1920x1080 (max 60fps)
      - YUYV @ 1920x1080 (max 60fps), 1280x720 (max 60fps)
    Status: Available

[1] /dev/video1 — Elgato HD60 X (usb-1-3) [duplicate]
    ...

[2] /dev/video2 — MACROSILICON Video Capture
    Supported formats:
      - YUYV @ 1920x1080 (max 60fps), 1440x900 (max 30fps)
      - MJPEG @ 1920x1080 (max 30fps)
    Status: Available
```

### Implementation Guidance
1. Add CLI parsing for `--list-devices` flag in the main binary entry point:
   ```rust
   let args: Vec<String> = std::env::args().collect();
   if args.iter().any(|a| a == "--list-devices") {
       list_devices();
       return;  // exit after printing
   }
   ```
2. Implement `list_devices()` by scanning `/dev/video*` and querying each with V4L2 ioctls:
   - Open each device with `O_RDONLY | O_NONBLOCK` (no capture needed)
   - Call `VIDIOC_ENUM_FMT` to enumerate supported pixel formats
   - For each format, call `VIDIOC_G_SELECTION` or `VIDIOC_ENUM_FRAMESIZES` to get resolutions and framerates
   - Parse `/sys/class/video4linux/*/device/uevent` or use `v4l2-query-capabilities` for device name
3. The function should handle errors gracefully — a device might be busy (in use by another program) and fail to open, which should be noted in the output but not cause a crash.

### Files to Touch
- `cli_interface/src/main.rs` — CLI argument parsing, `--list-devices` handler
- Potentially: `device_manager/src/` — if device enumeration logic already exists there (it may from Story 3.x)

### Known Context
- The project has V4L2 constants defined in the kernel bindings crate
- The existing `V4l2CaptureProvider` can open devices for capture — it just needs to be adapted for enumeration-only mode
- This flag should NOT auto-open any config file (per Epic 11 notes: "it's discovery-only; user still edits config manually and re-runs")

## Tasks/Subtasks
- [ ] Add `--list-devices` CLI argument parsing in main.rs
- [ ] Implement device enumeration: scan `/dev/video*`, open each, query capabilities
- [ ] Format output: device path, name, supported formats/resolutions/framerates, availability status
- [ ] Handle edge cases: busy devices, permission denied, no V4L2 devices present
- [ ] Test with and without capture cards plugged in
- [ ] Run `cargo test` in container

## Dev Notes
- This is a "print-and-exit" utility — it should never start the video pipeline or create wgpu context. Just query V4L2 ioctls, print to stdout, and exit.
- The existing device management code (from Epic 3) may already have some enumeration logic that can be extracted/reused rather than reimplemented from scratch.
- Consider adding `--list-devices --json` in a future story for programmatic consumption by IDE integrations or config generators.

## 🤖 Dev Agent Record
### Implementation Plan
1. Check if device_manager has existing enumeration code → reuse if available
2. Add CLI flag parsing in main.rs
3. Implement list_devices() function with V4L2 ioctl queries
4. Test with various device configurations

### Debug Log
- _To be filled during implementation_

### Completion Notes
- _To be filled after completion_
