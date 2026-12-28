---
title: 'Update wgpu and egui (T8: item 3.8)'
type: chore
ticket: 'T8'
created: '2026-12-28'
status: built
baseline_revision: '97627aa'
route: 'full'
route_source: 'pinned'
risk: 'high'
review: 'thorough'
review_source: 'pinned'
lenses_ran: ['blind-hunter', 'edge-case-hunter', 'verification-gap', 'intent-alignment']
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
- [x] new picture tests -- the screens no test covered: add-source tabs, all editors, password, certificate and prompt states, overlay states, welcome kinds, focus, hover, selection, scale 1.5 and 2 -- on the old versions
- [x] pictures and a release build with the old versions, kept outside the repository
- [x] versions, surface, device and texture code; `egui_look.rs`
- [x] tests: the removed `Context::run`, and texture updates that a test throws away
- [x] `Id::new` is deprecated: `Id::unique` (same hash)
- [x] pictures again, compared by numbers and by eye; the real program under Xvfb

**Acceptance Criteria:**
- WHEN the pictures of both versions are compared, each difference shall be explained in this plan.
- WHEN the program runs under Xvfb, it shall open, resize and close without a wgpu error.
- WHEN `ci-local`, `check-windows`, `check-macos`, the AppImage and the Windows zip are built, they shall pass.

## Implementation Notes

- Approval: the planning thread's brief stands for checkpoint 1.
- Written by the thread's own agent, not drafted by Qwen: the first compile gave only nine errors, all in code this agent had to read anyway. Qwen listed the missing pictures. Its task to write them was stopped after 35 minutes of reading without a line of code; the thread's agent wrote them, and the small test repairs, itself.
- Input boxes: `egui_look::text_field` wraps every `TextEdit`. egui 0.38 gives them the buttons' padding and at least a button's height, with the text at the top.

### Pictures, before and after

103 pictures, each set drawn twice (llvmpipe, in the build image). Within one version they are the same byte for byte, except five that show a running clock (spinner, countdown). Between the versions:

- **Text edges, nearly everywhere.** egui now places letters with a real text shaper (`harfrust`) and the kerning of the font. Texts become up to 0.3 % wider or narrower; a few words move by 1 to 3 pixels sideways.
- **One line break.** In the VNC form at scale 1, "or" goes to the second line of "VNC connections are not encrypted ...". The number of lines stays the same.
- **Scale 1.25, 1.5 and very small windows:** rows sit 1 or 2 pixels higher or lower, because egui rounds to whole pixels in another place. Nothing adds up down the page.
- **Very small windows:** a form that is cut off at the right no longer fades out there.
- **Scroll fade:** its shades differ by 1 of 255.
- Sizes, colours, spacing and the video picture are the same. No text is smaller than before.

The real program, driven by a script under Xvfb against a test VNC server (typing, marking, copy, paste, drop-down, scrolling, five sizes): same result, no wgpu error, the video picture byte for byte the same.

### Speed

- Radeon graphics chip, 1920x1080, a large menu: 0.29 ms before, 0.28 ms after. egui's own layout: 39 to 48 microseconds.
- Without a graphics card (llvmpipe) the menus need twice the time (5.4 to 11.5 ms), because egui's shader grew. The video alone is not slower.

### Program size

Linux release: 28,267,384 to 29,512,952 bytes (+4.4 %), mostly the text shaper.

## Plan Change Log

## Review Triage Log

Helium: adversarial (A), edge cases (E), verification gaps (V). Qwen, medium thinking: intent alignment (I). No finding asked for a change of the intent or the plan.

| # | Finding | Verdict | Route | Evidence |
|---|---|---|---|---|
| A1 | The always-visible scroll bar (`ScrollStyle::solid()`) put egui 0.38's rubber-band scrolling back in the forms | medium | patch | Read in egui 0.38.1: `solid()` uses the default of `kinetic`, with `rubber_band: true`. A trackpad could pull a page past its end. Fixed: the form keeps the value of `egui_look`. |
| A2 | Margin of the input box and one line width do not grow with the scale | false | - | Same values as with egui 0.34; the pictures at every scale match. |
| A3 | Only the dark theme gets our style | false | - | The program passes no system theme, and egui then uses the dark one. |
| A4 | `text_field` is also used for boxes with several lines | false | - | Intended: egui changed those too, and the pictures match. |
| A5 | A failed read of a screenshot does not unmap the buffer | false | - | The buffer is dropped with the error; nothing uses it again. |
| A6 | Texture changes are cleared even without an egui renderer | low | reject | Both are made together at the start. Without the call a debug build would panic. |
| A7, E2 | The drawing helper of the tests does not free egui's textures | low | reject | Its renderer lives for one picture. |
| A8 | The helper does not check that the width is a multiple of 64 | low | patch | One `assert_eq!`. |
| A9, V3 | The "saving" picture leaves a parked thread behind | low | reject | Ends with the test program. |
| A10 | Hover and focus pictures click at fixed places without checking the result | low | reject | The pictures were looked at; the old version draws the same states. |
| A11 | The YUV test uses only the default brightness and contrast | low | reject | The shader did not change; the test covers both ranges and both colour formulas. |
| A12, I1 | The new picture tests skip silently without a graphics card | low | patch | The shared helper now prints it. The build image always has llvmpipe. |
| E1 | `caps.formats[0]` panics when the list is empty; wgpu 30 leaves HDR-only formats out | false | - | The adapter is chosen for this window, and wgpu guarantees `Bgra8Unorm` for it. Same line as before. |
| V1 | Only the heights and `item_spacing` of the fixed style have a test | low | reject | The picture comparison covers the rest; a test that repeats the constants proves nothing. |
| V2, I2 | No automated test for texture changes, resize, hiding and surface loss in the real window | medium | defer | Tried by hand instead: a debug build, which panics on a forgotten texture change, ran the whole script and five times hidden and shown, without an error. The recovery code itself did not change. |
| I3 | The explanations of the picture differences were not committed | low | patch | Committed with this log. |
| I4 | The screenshot error instead of a panic shares a commit with the update | false | - | wgpu 30 changed the return type, so the code cannot compile without a decision there. |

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
