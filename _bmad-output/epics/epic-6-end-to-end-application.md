# Epic 6: End-to-End Application Integration

## Summary
Wire all pipeline components into a runnable application that captures video from a configured device and displays it in a decorationless GTK4 window with wgpu-accelerated frame rendering.

## Success Criteria
- User can run `project-x` and see live video from a configured device
- Frame rendering uses wgpu (GPU-accelerated) for <5ms per-frame overhead
- Visual feedback (feed flash, error overlay) works correctly
- Graceful shutdown on SIGINT/SIGTERM
- Single-feed configuration from `~/.config/project-x/config.yaml`

## Stories
- **6.0** — Spike: wgpu frame rendering path (1 story day)
- **6.1** — Application Entry Point and Configuration
- **6.2** — GPU-Accelerated Frame Pipeline (capture → wgpu → display)
- **6.3** — Visual Feedback Integration (wire 4.3 + 4.4)
- **6.4** — Input Handling and Graceful Shutdown

## Dependencies
- **Required:** 4.3 (done), 4.4 (needs status update to done), 5.1 (done), 5.2 (pending)
- **New dependencies:**
  - `windowing` crate: add `wgpu` dependency, new `draw_frame()` method, video DrawingArea
  - `core_pipeline` crate: optional frame converter module (if swscale used)
  - `cli_interface` crate: new `src/main.rs` binary, `[[bin]]` section in Cargo.toml

## Risk Log
| Risk | Level | Mitigation |
|------|-------|------------|
| wgpu + GTK4 integration is untested in this codebase | High | Spike story 6.0 validates rendering path before 6.2 |
| egui overlay needs wgpu backend rewrite (currently Cairo) | Medium | Spike determines if egui_wgpu is viable or if separate Cairo overlay is needed |
| Cross-thread channel wiring (capture thread → GTK thread) | Medium | Use crossbeam::channel (already a dependency in windowing) |
| Device monitor background thread → GTK thread callback | Medium | `wire_device_monitor()` helper already exists, just needs wiring |

## Open Questions
- **Resolved:** Single feed (confirmed by user)
- **Resolved:** Config-driven (confirmed by user, future UI config planned)
- **Resolved:** wgpu for GPU rendering (confirmed by user)
- **Resolved:** AppImage packaging (separate Epic 7)

## Config Schema (Single Feed)
```yaml
# ~/.config/project-x/config.yaml
device:
  name: "Main Camera"
  by_id: "/dev/v4l/by-id/usb-XXXX-video-if00"
  video_node: "/dev/video0"

window:
  width: 1920
  height: 1080
  x: 0
  y: 0
  monitor_index: null
  decorationless: true

pipeline:
  fps: 60
  buffer_count: 4
  latency_target_ms: 15
```
