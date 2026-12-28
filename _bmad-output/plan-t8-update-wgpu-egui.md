---
title: 'Update wgpu and egui (T8: item 3.8)'
type: chore
ticket: 'T8'
created: '2026-12-28'
status: in-progress
baseline_revision: '97627aa'
route: 'full'
route_source: 'pinned'
risk: 'high'
review: 'thorough'
review_source: 'pinned'
lenses_ran: []
review_loop_iteration: 0
context: ['AGENTS.md', '_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** step 3, item 3.8 of the tidy-sound-platforms initiative (T8); INV-1, INV-2, INV-3.

**Problem:** wgpu 29 and egui 0.34 are behind. They draw every screen on all three systems.

**Approach:** wgpu 30.0.2 with egui, egui-wgpu and epaint 0.38.1, the newest set that works together. Pictures of every screen, made by the same tests before and after, prove that nothing looks different. Success: the pictures match, apart from explained differences in text edges.

## Boundaries & Constraints

**Always:**
- Every page looks and behaves as before. No text under 15 points; `no_text_in_the_settings_is_too_small` passes unchanged.
- The event loop's hot path gets no new allocation and no blocking.
- A lost, outdated or slightly wrong surface recovers as before.
- INV-1: no CH9329 configuration and no change of that code path. INV-3: moves and behaviour changes never share a commit.

**Never:**
- wgpu 31 (egui-wgpu 0.38.1 asks for `^30.0`) and `glow` 0.18 (wgpu-hal 30 asks for `0.17`, and `mac_gl` must share its type).
- Any other dependency update. Loosening a test. Using egui's new look or features.

## I/O & Edge-Case Matrix

| ID | Scenario | Expected Behavior |
|----|----------|-------------------|
| PIC-1 | Any settings page, menu, welcome page or overlay state | Same layout, sizes and colours as before |
| SURF-1 | Window opens, is resized, or is hidden and shown | A picture each time, no error in the log |
| SURF-2 | Acquire gives Suboptimal, Outdated, Lost, Timeout or Occluded | The same recovery as before |
| COL-1 | A video picture as RGBA or YUV | The same bytes as before |
| TEX-1 | egui changes or frees a texture | Applied before drawing, freed after the submit, nothing left over |
| IN-1 | Typing, selecting, copying, cutting, pasting, scrolling in a form | As before |
| MAC-1 | Mac without Metal | Compiles and starts through OpenGL (`angle` feature) |

</frozen-after-approval>

## Code Map

- `crates/windowing/Cargo.toml` -- the versions; egui 0.37 made `default_fonts` optional, so it must be named
- `crates/windowing/src/render/egui_look.rs` -- new: the one place that makes an egui context, with the fonts and the style of egui 0.34
- `crates/windowing/src/window/window.rs` -- surface configuration, egui pass, texture updates, scroll events
- `crates/windowing/src/window/window_surface.rs` -- present now goes through the queue
- `crates/windowing/src/render/renderer.rs` -- pipelines, surface configuration (three places, one only on a Mac), screenshot readback
- `crates/windowing/src/platform/mac_gl.rs` -- unchanged: `new_external`, `create_adapter_from_hal` and `TextureInner` are the same in wgpu-hal 30
- `crates/windowing/tests/support/draw.rs` -- draws every comparison picture

## Tasks & Acceptance

**Execution:**
- [x] `tests/support/draw.rs` -- one shared drawing helper, on the old versions -- before and after come from the same code
- [ ] new picture tests -- the screens no test covered: add-source tabs, all editors, password, certificate and prompt states, overlay states, welcome kinds, focus, hover, selection, scale 1.5 and 2 -- on the old versions
- [ ] pictures and a release build with the old versions, kept outside the repository
- [ ] versions, surface, device and texture code; `egui_look.rs`
- [ ] tests: the removed `Context::run`, and texture updates that a test throws away
- [ ] `Id::new` is deprecated: `Id::unique` (same hash)
- [ ] pictures again, compared by numbers and by eye; the real program under Xvfb

**Acceptance Criteria:**
- WHEN the pictures of both versions are compared, each difference shall be explained in this plan.
- WHEN the program runs under Xvfb, it shall open, resize and close without a wgpu error.
- WHEN `ci-local`, `check-windows`, `check-macos`, the AppImage and the Windows zip are built, they shall pass.

## Implementation Notes

- Approval: the planning thread's brief stands for checkpoint 1.
- Written by the thread's own agent, not drafted by Qwen: the first compile gave only nine errors, all in code this agent had to read anyway. Qwen listed the missing pictures.

## Plan Change Log

## Review Triage Log

## Design Notes

From the changelogs of wgpu 30.0.0 to 30.0.2, egui, epaint and egui-wgpu 0.35.0 to 0.38.1, and from their sources:

1. **Style.** Printed from both versions and compared: `item_spacing.y` 3 to 4, `button_padding` 4x1 to 8x2, `interact_size.y` 18 to 20, corner radius 2 or 3 to 4 or 6, darker button fills, brighter texts, `animation_time` 0.1 to 0.2, `clip_rect_margin` 3 to 0, rubber-band scrolling. `egui_look.rs` sets the old values.
2. **Texture updates.** `TexturesDelta.set` holds a list per texture, and dropping one that is not empty panics in debug builds. The window applies all, frees after the submit, then calls `clear()`.
3. **Present.** `SurfaceTexture::present` became `Queue::present`. The order (submit, free egui's textures, present) stays.
4. **Colour space.** `SurfaceConfiguration.color_space` is new. `Auto` is wgpu's earlier behaviour: sRGB for 8-bit formats.
5. **Frame pacing (Vulkan).** 30.0.1 no longer waits for a fence when it acquires a picture, except on Windows. The present mode and the latency of one frame stay as we set them.
6. **Limits.** The new default limit of 28 buffers per shader stage is below what Metal (29), Vulkan, DirectX 12 and OpenGL offer.
7. **Keyboard.** `RawInput.modifiers` is gone. We never set it: each key event carries its own.
8. **Screenshots.** `get_mapped_range` returns an error instead of panicking; it is passed on.

## Verification

**Commands** (from `make -n`, with this branch's own image):
- `make ci-local`, `make check-windows`, `make check-macos`, `scripts/check-source-kinds.sh`
- the AppImage and Windows zip builds
- the picture tests with `OVERLAY_SNAPSHOT_DIR`, before and after

**Needs a real computer:**
- Windows (DirectX 12): start, resize, minimise, an RDP or GameStream picture
- Mac with Metal, and one without: start, resize, the settings
