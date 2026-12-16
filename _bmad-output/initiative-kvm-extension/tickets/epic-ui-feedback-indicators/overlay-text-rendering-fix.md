# Fix: overlay text never renders (egui output discarded)

Status: built — 2026-12-16 — branch `fix/ui-overlay-text-visibility` (3 fix batches, each reviewed by Qwen4 + Opus + Neon; needs on-device check on my-desktop)

## Problem

User report: "I don't see text etc. I just see [something] when I move inside the window with the mouse."

Root cause (verified by reading `windowing/src/window.rs`):

1. `WindowAppHandler::render()` (~L2189-2197) runs `egui_ctx.run_ui(...)` with `overlay.render(ctx)` and
   **discards** the result (`let _full_output = ...`). Nothing tessellates or paints egui shapes, so no
   text ever reaches the screen.
2. Instead a hand-rolled `OverlayRenderer` (~L1611-1980) draws only solid-colour rectangles
   (~L2241-2348). Mouse movement calls `show_osd()`, so the user sees an empty dark bar + dot, never text.
3. The comment claiming egui-wgpu "uses an incompatible Rgb10a2Unorm pipeline" is false:
   `egui_wgpu::Renderer::new(device, output_color_format, ...)` renders to whatever format it is given.
   `egui-wgpu 0.34.2` depends on `wgpu 29` — same as this crate.
4. `RawInput` never sets `screen_rect`, so `ctx.content_rect()` is not the window size and right/centre
   anchored overlay items land in the wrong place.
5. Overlay redraws only happen when a video frame arrives (`frame_dirty = collected_count > 0`), so
   timed overlays (OSD fade, toggle indicator, error) freeze or never appear with no signal.

## Redesign

- Render the overlay with real egui via `egui-wgpu` on the actual surface format; delete `OverlayRenderer`.
- All overlay visuals live in `overlay.rs` (egui painter), none in `window.rs`.
- Overlay look: rounded semi-transparent panels with readable proportional text.
  - OSD (top-right, on mouse move / feed switch, fades): status dot, device name, `W×H · format`, KVM status.
  - KVM toggle indicator (top-centre pill): "KVM ACTIVE" green / "KVM PASSIVE" amber, 30ms in / 1400ms / 70ms out.
  - Feed switch flash: large centred "Feed N".
  - Error: dim screen + red border + centred message. Instability: yellow border.
- Redraw while any timed overlay element is live even without new video frames.

## Acceptance

- Text of every overlay element is visible in the real app (OSD, toggle indicator, feed flash, error, KVM status).
- No `.unwrap()` added; no blocking work on the event loop; GPU resources cached (renderer created once,
  recreated only on surface format change).
- Headless unit tests in `overlay.rs` assert the expected text shapes are emitted.
- `make native-check` and `make native-test` pass.
