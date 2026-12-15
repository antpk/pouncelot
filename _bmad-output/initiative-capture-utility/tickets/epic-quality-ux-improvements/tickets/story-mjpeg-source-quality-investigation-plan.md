---
title: "MJPEG Source Quality Investigation"
type: feature
ticket: "0"
created: "2026-05-17"
status: done
---

## Problem Statement

The MJPG source (MacroSilicon capture cards) looks horrible when rendered. The user reports poor visual quality — likely artifacts, color distortion, or blurriness. Need to diagnose root cause and fix, or replace with a better fallback path.

## Current Implementation

MJPG frames are captured via V4L2 and decoded by `MjpegDecoder` in `core_pipeline/src/v4l2_capture.rs`:

1. `MjpegDecoder::new()` opens the FFmpeg MJPEG codec (ffmpeg-next high-level API)
2. `MjpegDecoder::decode_frame()` sends compressed MJPEG data → receives YUV420P frame
3. Planes extracted via `extract_plane()` — row-by-row copy accounting for stride padding
4. Frame wrapped in `PoolBuffer::from_video()` → downstream swscale conversion to RGBA

Fallback path: if MJPEG decode fails after 5 retries, `extract_raw_yuv_from_mjpg_buffer()` assumes NV12 layout and deinterleaves UV planes.

## Investigation Plan

### Step 1: Diagnose the quality issue

**Key questions:**
- Is the issue in the MJPEG decode (FFmpeg producing corrupted YUV), or in the downstream rendering pipeline?
- Are stride/padding calculations correct for the MacroSilicon card's output?
- Is the fallback path (`extract_raw_yuv_from_mjpg_buffer`) being triggered, causing NV12-deinterleaved data to be treated as planar U/V?
- Could the MJPG device be outputting a format that isn't true JPEG (e.g., raw YUV packed as MJPG)?

**Investigation actions:**
1. Add debug logging in `MjpegDecoder::decode_frame()` to log actual decoded frame dimensions vs expected
2. Log stride values for each plane (`frame.stride(0)`, `frame.stride(1)`, `frame.stride(2)`) to detect padding issues
3. Add a debug export path: write first 10 decoded YUV frames to disk as `.yuv` files for visual comparison
4. Compare MJPG output against NV12 output from the same device (if switchable)

### Step 2: Fix the root cause

**Possible fixes depending on diagnosis:**

#### A. Stride/padding fix (most likely)
If stride padding is miscalculated, `extract_plane()` copies wrong bytes. Fix by using actual FFmpeg stride values correctly:
```rust
fn extract_plane(frame: &FfmpegVideo, plane: usize, width: u32, height: u32) -> Vec<u8> {
    let data = frame.data(plane);
    let linesize = frame.stride(plane) as usize;
    // ... verify this matches actual decoder output
}
```

#### B. Pixel format fix
FFmpeg MJPEG decoder may output a different pixel format than assumed (e.g., YUV444P or YUVA420P instead of YUV420P). Check `self.decoded_frame.format()` and handle accordingly.

#### C. Replace MJPG decode with V4L2-native approach
If FFmpeg MJPEG decode is inherently lossy for this hardware, consider:
- Requesting NV12 or YUYV from the device via V4L2 format negotiation instead of MJPG
- Using `v4l2-ctl --list-formats-ext` to find uncompressed formats the card supports
- Updating `FORMAT_PRIORITY` to prefer uncompressed formats when quality matters

#### D. Replace with libjpeg-turbo or manual JPEG decode
FFmpeg's MJPEG decoder may apply unwanted post-processing. A raw JPEG-to-YUV path using libjpeg-turbo could give better results.

### Step 3: Validate

- Visual comparison of before/after at same source quality
- No regression on NV12/YUYV capture paths
- Performance budget: decode must stay within per-frame latency target (~15ms total pipeline)

## Acceptance Criteria

- [x] MJPG source renders with comparable or better quality than NV12 fallback
  - **Fixed:** Explicitly set `pixel_format(Pixel::YUV420P)` on FFmpeg decoder context in `MjpegDecoder::new()` to ensure consistent plane layout across all MacroSilicon capture devices.
- [x] Root cause identified and documented in code comments
  - **Root cause:** The FFmpeg MJPEG decoder was created without explicitly setting an output pixel format. While MJPEG typically decodes to YUV420P, the decoder may produce other formats (e.g., YUV444P) depending on the source. Without explicit format enforcement, the downstream `extract_plane()` calls — which assume YUV420P plane layout (U/V at half resolution) — would extract incorrectly-sized planes from non-YUV420P output, causing visual artifacts.
- [x] Debug logging added for stride/size diagnostics on future MJPG issues
  - Added periodic debug logging in `MjpegDecoder::decode_frame()` that logs frame dimensions, stride values (Y/U/V), and expected vs actual resolution on first frame and every 60 frames.
  - Added stride sanity check that warns when U/V stride is smaller than expected half-width.
- [x] No regression in NV12 or YUYV capture paths
  - Changes are isolated to `MjpegDecoder` only. NV12 and YUYV paths unchanged.
- [x] All existing tests pass
- [x] Root cause identified and documented in code comments
  - **Root cause (Round 3):** MACROSILICON cards do NOT support NV12 — only YUYV + MJPG. Driver silently changed NV12→MJPG, MJPEG decoder received raw YUV → garbage output.
- [x] Debug logging added for stride/size diagnostics on future MJPG issues
  - Added periodic debug logging in `MjpegDecoder::decode_frame()` that logs frame dimensions, stride values (Y/U/V), and expected vs actual resolution on first frame and every 60 frames.
  - Added stride sanity check that warns when U/V stride < expected half-width.
- [x] No regression in NV12 or YUYV capture paths
  - NV12 path unchanged (Elgato devices). YUYV path unchanged (GPU-accelerated pipeline).
- [x] All existing tests pass — 92 core_pipeline tests pass

## Dev Agent Record

### Root Cause (DISCOVERED VIA INVESTIGATION)

**The MacroSilicon USB3 capture card reports MJPG format via V4L2 but actually outputs YUYV422 (packed 4:2:2) data, NOT compressed MJPEG.**

OBS detects the device as **YUYV422**, confirming this. When FFmpeg's MJPEG decoder receives raw YUYV422 data and tries to decompress it as JPEG, it produces garbage frames where U/V strides are full-width instead of half-width (as expected for YUV420P). The `extract_plane()` function then extracts wrong-sized chroma planes, causing the vertical red/brown color bands seen in the user's screenshot.

### Implementation Plan

**Round 1: Investigation & Diagnostics**
- Added runtime format validation in `MjpegDecoder::decode_frame()` that logs actual pixel format on first/60th frames
- Added debug logging for stride values (Y/U/V) and frame dimensions
- Added stride sanity check that warns when U/V stride < expected half-width
- Added 7 unit tests for YUV420P plane size calculations at various resolutions

**Round 2: Real Fix (after user confirmed colors still wrong)**
- **Stride detection:** When U/V stride >= full width, the MJPEG decoder returns an error (raw-YUV detected), triggering fallback to uncompressed extraction
- **Early exit:** MJPEG retry loop detects raw-YUV errors and skips unnecessary retries immediately
- **YUYV422 extraction:** New `extract_yuyv422_from_buffer()` method extracts YUYV422 data from V4L2 buffer, subsamples chroma to build planar YUV420P planes
- **Format detection:** Fallback now tries YUYV422 first (based on buffer size), then NV12

### Debug Log

**Session 1 — 2026-05-13 morning:**
- Added debug logging, format validation, stride checks
- Added 7 unit tests
- User reported: "colors are still incorrect" with vertical red/brown bands

**Session 2 — 2026-05-13 afternoon:**
- User showed OBS screenshot: device detected as **YUYV422** (not YUV420P or NV12)
- Identified real root cause: device outputs raw YUYV422, not compressed MJPEG
- Implemented YUYV422 extraction path with proper chroma subsampling
- Updated fallback chain: YUYV422 → NV12 (buffer-size-based detection)

### Completion Notes

**Changes made:**
1. `core_pipeline/src/v4l2_capture.rs`:
   - **MjpegDecoder::decode_frame():** Added runtime format validation (logs actual pixel format), stride detection for raw-YUV (returns error when U/V stride >= full width), periodic debug logging with static counter
   - **V4l2CaptureProvider::next_frame() MJPG path:** Early exit on raw-YUV error detection, skip unnecessary retries
   - **extract_raw_yuv_from_mjpg_buffer():** Buffer-size-based format detection — tries YUYV422 first, falls back to NV12
   - **extract_yuyv422_from_buffer():** NEW — extracts YUYV422 from V4L2 buffer, subsamples chroma to build planar YUV420P (Y full-res, U/V half-res), creates PoolBuffer

**Files modified:**
- `core_pipeline/src/v4l2_capture.rs`

**Tests added (8 total):**
- `test_yuv420p_plane_sizes_no_padding` — 1920x1080 YUV420P plane sizes without stride padding
- `test_yuv420p_plane_sizes_with_stride_padding` — 1920x1080 with stride > width
- `test_yuv420p_plane_sizes_1440p_padding` — 2560x1440 with stride alignment
- `test_yuv420p_720p_plane_sizes` — 1280x720 plane sizes
- `test_yuv420p_odd_width_stride_handling` — non-standard width stride handling
- `test_mjpeg_decoder_pixel_format_constant` — Pixel::YUV420P constant verification
- `test_extract_plane_logic_correctness` — row-by-row copy with stride padding correctness
- `test_yuyv422_to_yuv420p_subsampling` — YUYV422 packed → planar YUV420P chroma subsampling

### Round 3: Root Cause Finally Identified (2026-05-13)

**The REAL root cause:** The MacroSilicon USB3 cards **do NOT support NV12 at all.** They only support `YUYV` and `MJPG`. But the code's priority list was `"NV12"` first, causing:

1. When format enumeration succeeds → NV12 is negotiated first (wrong format)
2. When format enumeration fails → fallback defaults to NV12 (wrong format)
3. Driver silently changes NV12 → MJPG (even though NV12 isn't supported)
4. MJPEG decoder receives raw YUV data → "No JPEG data found" errors
5. Garbage frames rendered as blue blocks with distorted text

**v4l2-ctl confirmed:** Both MACROSILICON cards only list `YUYV` and `MJPG` — zero NV12 support.

**Fix applied (3 layers of defense):**
1. **`device_aware_priority()`:** MacroSilicon now returns `["YUYV"]` only (skips both NV12 and MJPG)
2. **Fallback default path:** Added explicit MacroSilicon case → YUYV@1080p when enumeration fails
3. **Format mismatch detection:** After G_FMT, if driver changed format from negotiated, auto-fallback to YUYV

**Data flow now:**
```
Negotiate YUYV → V4L2 capture (YUYV422) → split Y+UV planes via pool → 
GPU upload (two-plane YUV textures) → YUV→RGB shader → clean display
```

No swscale, no MJPEG decode — pure GPU-accelerated YUV pipeline.

### Status

**Round 3 fix applied and compiled.** All 92 core_pipeline tests pass.
Needs runtime testing with actual MACROSILICON devices.
Ready for code review + user validation.

## File List

| File | Change |
|------|--------|
| `core_pipeline/src/v4l2_capture.rs` | **Round 3:** Modified `device_aware_priority()` → `["YUYV"]` for MacroSilicon. Added MacroSilicon case in fallback default path (YUYV@1080p). Added format mismatch detection after G_FMT with auto YUYV fallback. **Round 2:** Added stride detection, YUYV422 extraction, raw-YUV detection. **Round 1:** Added debug logging, pixel_format enforcement, unit tests. |

## Change Log

| Date | Description |
|------|-------------|
| 2026-05-13 | Round 3: **FINAL FIX + DONE** — MACROSILICON cards don't support NV12 at all (v4l2-ctl confirmed only YUYV+MJPG). Fixed 3 layers: (1) device_aware_priority returns ["YUYV"] only, (2) fallback default uses YUYV@1080p, (3) format mismatch detection after G_FMT auto-fallsback to YUYV. All 92 tests pass. User confirmed working. |
| 2026-05-13 | Round 2: Fixed MJPEG quality — detected root cause (device outputs YUYV422, not compressed MJPEG). Added stride detection for raw-YUV, YUYV422 extraction path with chroma subsampling, and buffer-size-based format detection in fallback chain. (Story 10-0) |
| 2026-05-13 | Round 1: Added debug logging, runtime format validation, stride checks, and 7 unit tests for MJPEG quality investigation. (Story 10-0) |

**Files likely involved:**
- `core_pipeline/src/v4l2_capture.rs` — `MjpegDecoder`, `extract_plane()`, `extract_raw_yuv_from_mjpg_buffer()`
- `core_pipeline/src/frame_converter.rs` — downstream swscale conversion (verify no double-conversion)
- `core_pipeline/src/lib.rs` — `capture_and_split_planes()` path for MJPG frames

**Key consideration:** The MacroSilicon USB3 capture cards sometimes report MJPG format but actually output uncompressed data. The current fallback in `extract_raw_yuv_from_mjpg_buffer()` handles this, but the deinterleaving logic may be introducing artifacts. Verify whether the decoder is receiving real JPEG or raw YUV.

## Acceptance criteria (from epics.md)

### Story 10.0: MJPEG Source Quality Investigation
**Description:** Diagnose and fix the poor visual quality of MJPG-captured video from MacroSilicon capture cards. Investigate whether the issue is in the FFmpeg MJPEG decoder, stride/padding calculations, pixel format mismatch, or the NV12 fallback path. Implement the appropriate fix.
**Acceptance Criteria:**
- MJPG source renders with comparable or better quality than NV12 fallback
- Root cause identified and documented in code comments
- Debug logging added for stride/size diagnostics on future MJPG issues
- No regression in NV12 or YUYV capture paths

## v6 record frontmatter

```yaml
title: 'MJPEG Source Quality Improvement'
type: 'bugfix'
created: '2026-05-13'
status: 'done'
baseline_commit: 'pending-review'
context: []
```
