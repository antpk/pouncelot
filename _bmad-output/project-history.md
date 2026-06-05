# Project X — Session History & Current State

## Overview

Two development sessions (May 22–26, 2026) focused on fixing color rendering across three V4L2 video capture feeds displayed via wgpu/egui overlay. The project captures from:
- **Feed 0**: Elgato HD60 X (NV12 @ 1440p, Limited-range YUV, BT.709)
- **Feeds 1 & 2**: MacroSilicon cameras via Moonlight desktop capture (MJPEG → FFmpeg decode, range varies per device)

---

## Session 1: May 22, 2026 (`pi-session-2026-05-22T11-45-57-237Z_019e4f81-a5f4-770e-81f2-e501e964e8ef.html`)

**Goal**: Fix color rendering — Feed 0 "too bright", Feeds 1&2 "way off" (wrong colors, washed out).

### Changes Made

#### project-x-config (`project-x-config/src/lib.rs`)
- Added `YuvColorMatrix` enum (`bt601`, `bt709`)
- Added `yuv_color_matrix` field to `ConfigDevice` struct

#### windowing (`windowing/src/renderer.rs`) — heavily modified
- Added BT.601 coefficient constants alongside existing BT.709
- Modified `generate_yuv_shader()` to accept matrix coefficients and embed in WGSL
- Implemented dual shader pipelines (BT.601 + BT.709) at startup
- Removed initial resolution-based auto-detection; made config authoritative
- Tried `chroma_boost=2` → reverted (made colors worse)
- Final state: U/V channels correct (`.r`→U, `.g`→V), no chroma_boost

#### windowing (`windowing/src/window.rs`) — heavily modified
- Added per-feed YUV matrix tracking (`set_active_matrix()`)
- Feed switching calls renderer matrix swap
- Added `detect_yuv_range()` — samples Y plane data to distinguish limited vs full range
- Changed swapchain between `Bgra8UnormSrgb` and `Bgra8Unorm` (tested both, settled on sRGB for Linux compositors)
- Added Ctrl+S keyboard shortcut for screenshots
- Added stdin command handler (`help`, `screenshot <path>`, `feed <num>`, `quit`)

#### cli_interface (`cli_interface/src/main.rs`)
- Fixed `_yuv_matrix` loaded from config but never forwarded to renderer (dead variable)
- Per-device matrices now properly passed through WindowManager

#### device_manager (`device_manager/src/lib.rs`, `registry.rs`)
- Re-exported `YuvColorMatrix`; fixed missing field build errors
- Updated ConfigDevice construction with new fields

### Key Discoveries

1. **sRGB Double Gamma Bug**: `Bgra8UnormSrgb` swapchain caused wgpu to apply hardware sRGB→linear conversion on top of shader's already-linear RGB output → washed-out/bright images. Fixed temporarily, later reverted back to sRGB for Linux compositor compatibility.

2. **Shared Pipeline Bug (CRITICAL)**: All feeds shared one shader pipeline compiled at startup with feed 0's settings. Per-feed config was loaded but never used for shader compilation. Fixed by creating both BT.601 and BT.709 pipelines at startup and switching dynamically.

3. **U/V Channel Swap Was a Red Herring**: Swapping `.r` and `.g` inverted hues (purple→cyan, red→green). Combined with `chroma_boost=2`, created psychedelic neon output. Reverted to correct order.

4. **Moonlight MJPEG Range Issue**: Linux desktop captures via Moonlight produce limited-range YUV through FFmpeg's MJPEG decoder, conflicting with config that initially said full-range.

### Status at End of Session
- Feed 0 (Elgato): nearly perfect but had minor brightness issue
- Feeds 1&2: still showed washed-out pastel purple cast — suspected Moonlight MJPEG range mismatch (config said `full`, actual data appeared limited)
- Screenshot: Ctrl+S trigger added, but GPU readback was incomplete (system tools unavailable)

---

## Session 2: May 26, 2026 (`pi-session-2026-05-26T08-36-00-931Z_019e636d-3123-7881-b401-a5db24dc5575.html`)

**Goal**: Address remaining issues — wrong colors (washed out), broken kill command, incomplete screenshot.

### Changes Made

#### windowing (`windowing/src/renderer.rs`)
- **Screenshot capture implementation**: GPU-based render-to-texture + staging buffer readback → PNG encoding
- Added `capture_frame_ppm()`, `capture_yuv_frame_ppm()`, `capture_rgba_frame_ppm()` entry points
- Fixed wgpu validation error: capture texture format must match swapchain format (`self.config.format`)
- Replaced PPM output with PNG encoding using the `png` crate
- Fixed GPU synchronization race condition: added `submit → map_async → poll(wait_indefinitely)` pattern (was capturing uninitialized GPU memory)

#### windowing (`windowing/src/window.rs`)
- Implemented `detect_yuv_color_range()` — analyzes first frame's Y plane min/max to auto-detect Limited (16-235) vs Full (0-255) range
- Added `detected_ranges` tracking per feed
- Improved detection thresholds: treats Y=255 presence as "near-white" indicator for Full range (handles "bright-only" content where Y min > 0)
- Added brightness/contrast controls (`brightness_offset`, `contrast`)
- Integrated auto-detection with pipeline switching (switches shader on detection)
- Signal handling: added SIGINT/SIGTERM handlers + `atexit` cleanup

#### project-x-config (`project-x-config/src/lib.rs`)
- Added `screenshot_directory: Option<String>` config field
- Added `~` (tilde) expansion for paths like `~/Pictures/project-x`

#### cli_interface (`cli_interface/src/main.rs`)
- Added signal handler using `signal-hook` crate (SIGINT/SIGTERM → `WindowCommand::Shutdown`)
- Added `atexit` cleanup as pragmatic fallback

#### windowing (`windowing/Cargo.toml`)
- Added `png` crate dependency

### Key Discoveries

1. **Root Cause of Washed-Out Colors**: MacroSilicon cameras output Full-range YUV (Y=182-255 for test content) but config had `yuv_color_range: limited`. The Limited shader couldn't handle Y=255 → pastel/pale appearance.

2. **Auto-Detection Working**: Logs confirm `"Applying detected range Full for feed 0 (config was Limited)"`. Auto-detection correctly identifies Full-range and switches shader pipeline.

3. **Screenshot Now Works**: GPU readback + PNG encoding functional. Ctrl+S to trigger. Configurable output dir (defaults to `/tmp`). Naming: `project-x-screenshot-{timestamp}.png`.

4. **Kill Command (UNSOLVED)**: Rust signal handlers don't fire when winit is running — winit/GDK override them. `kill <PID>` kills the process but leaves orphaned child processes. Workaround: `q q` keys for clean shutdown, or `pkill -9 project-x`.

### Status at End of Session
- **Color rendering**: ✅ Working — auto-detection correctly switches to Full-range shader
- **Screenshot**: ✅ Fully functional (GPU readback + PNG)
- **First frame**: ⚠️ May show incorrect colors before detection runs on first frame
- **Kill command**: ⚠️ Signal handlers unreliable; orphaned processes remain

---

## Regression Discovered: `view_formats` Change (May 30)

During the May 26 session, the `view_formats` configuration in `renderer.rs` was changed from advertising a linear view format to using only the sRGB format:

- **Before (working):** `view_formats = vec![Bgra8Unorm]` — wgpu implicitly converts linear→sRGB on present
- **After (broken):** `view_formats = vec![Bgra8UnormSrgb]` — no conversion applied, linear RGB written directly to sRGB texture

**Impact:** Washed-out/bright colors on ALL feeds. Elgato "regressed towards the end of the second session" because this change was made during that session.

**Fix applied (May 30):** Restored the linear view format advertising block. See `windowing/src/renderer.rs` lines ~367-381.

## Current Uncommitted Changes (14 files, +1137/-153 lines)

| Crate | File | Change Summary |
|-------|------|---------------|
| `windowing` | `renderer.rs` | Dual shader pipelines, screenshot capture, range auto-detection |
| `windowing` | `window.rs` | Range detection, brightness controls, signal handling, screenshot trigger |
| `windowing` | `lib.rs`, `config.rs` | Config wiring for screenshots and detection |
| `windowing` | `Cargo.toml` | Added `png` dependency |
| `windowing` | `input.rs` | Minor input handling updates |
| `cli_interface` | `main.rs` | Signal handlers, stdin commands, matrix passthrough fix |
| `cli_interface` | `Cargo.toml` | Added `signal-hook` dependency |
| `project-x-config` | `lib.rs` | `YuvColorMatrix`, `screenshot_directory`, tilde expansion |
| `core_pipeline` | `lib.rs`, `v4l2_capture.rs` | Frame metadata propagation (brightness/contrast) |
| `device_manager` | `lib.rs`, `monitor.rs`, `registry.rs` | Range detection support, config updates |
| Root | `Cargo.lock`, `AGENTS.md` | Dependency lock, BMad skill updates |

---

## Open Issues / Next Steps for Future Agents

### 1. First-Frame Color Glitch ⚠️
Auto-detection runs on the first frame, meaning there may be 1-2 frames of incorrect color before detection takes effect. Consider:
- Running detection during feed initialization (before display)
- Defaulting to a safe range while detection runs asynchronously

### 2. Kill Command / Signal Handling ⚠️
Signal handlers are unreliable with winit/GDK. Possible approaches:
- Use `systemd` socket activation or `--daemonize` flag
- Implement cooperative shutdown via shared state/atomic flag
- Document workaround: `q q` for clean shutdown

### 3. FFmpeg swscale CPU Path Gap ⚠️
The CPU path (`frame_converter.rs`) uses `sws_scale()` without configuring source/destination color ranges — assumes full-range for both input and output. This means any frames that go through the CPU converter will have incorrect limited-range handling.

### 4. FFmpeg NV12 Decode Format Gap ⚠️
The user noted a separate concern: Elgato NV12 data may not be getting decoded to RGB before shader processing, or the decode path may only use the first frame of each buffer chunk. This needs investigation in the decode pipeline — specifically whether `av_frame_get_buffer` is called for every frame and whether pixel format conversion (NV12→RGB) actually happens before the GPU upload.

### 5. Git Staging
All changes are currently **unstaged**. When ready:
- Review diffs carefully
- Stage with `git add -p` (patch mode) or `git add <files>`
- Commit with descriptive message covering both sessions

---

## Configuration Notes (User's `~/.config/project-x/config.yaml`)

| Device | yuv_color_matrix | yuv_color_range | Notes |
|--------|-----------------|-----------------|-------|
| Feed 0 (Elgato HD60 X) | bt709 | full (auto-detected as limited, then corrected) | NV12, 1440p |
| Feeds 1-2 (MacroSilicon) | bt601 | full (via Moonlight desktop capture) | MJPEG, 1080p |

---

## Raw Session Exports

Both session HTML files are stored in the project root:
- `pi-session-2026-05-22T11-45-57-237Z_019e4f81-a5f4-770e-81f2-e501e964e8ef.html` (11.4MB)
- `pi-session-2026-05-26T08-36-00-931Z_019e636d-3123-7881-b401-a5db24dc5575.html` (9.9MB)

These contain the full conversation transcripts if future agents need granular detail.
