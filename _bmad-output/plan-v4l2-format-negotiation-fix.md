---
title: Fix V4L2 frame-interval units, format filtering, and negotiation ordering
type: bugfix
ticket: null
created: 2026-12-16
status: built
baseline_revision: d3b12e3
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
---

# Intent

The V4L2 ioctls were just fixed, so format enumeration/negotiation runs on real
hardware for the first time. Its untested logic had five bugs
(`core_pipeline/src/v4l2_capture.rs`):

1. **Unit error in `enumerate_frame_intervals`** — V4L2 frame intervals are
   TIME PER FRAME (1/60 s for 60 fps), but the code stored the raw kernel
   fraction as fps, so real fps came out ~0.0167. For STEPWISE/CONTINUOUS the
   fastest rate comes from the `min` interval, not `max`.
2. **`negotiate_format` picked undecodable formats and wrong resolutions** —
   formats the pipeline cannot decode (anything other than NV12/YUYV/MJPEG,
   e.g. P010, H264) were only sorted last instead of filtered out, and a
   larger resolution could replace an exact-resolution match.
3. **Enumeration reused one ioctl struct across iterations** — stale fields
   from the previous iteration leaked into the next `VIDIOC_ENUM_FRAMESIZES` /
   `VIDIOC_ENUM_FRAMEINTERVALS` call, and one EINVAL on a per-format
   sub-enumeration aborted the whole format list.
4. **`get_ext_control`/`set_ext_control` misused `v4l2_ext_controls`** —
   scalar (non-pointer) controls must carry `size == 0`, and `request_fd` is
   only meaningful with `which == V4L2_CTRL_WHICH_REQUEST_VAL`; both were set
   unconditionally.
5. **Card-name heuristic had to survive** — keep the MacroSilicon/Elgato
   device-name heuristic as the fallback path when enumeration fails entirely.

## Resolution

1. `interval_to_fps(numerator, denominator) -> Option<Fraction>` converts a
   kernel seconds-per-frame interval to an fps fraction
   (`Fraction { numerator: denominator, denominator: numerator }`, `None` when
   either side is 0). `enumerate_frame_intervals` now uses it and takes the
   FASTEST rate from the `min` interval for STEPWISE/CONTINUOUS (and the
   `discrete` value for DISCRETE). Unit tests feed kernel-shaped intervals
   (1/60) and assert 60 fps.
2. Selection extracted into a pure `select_best_format(supported, target,
   device_name)` and rewritten with a lexicographic sort key
   `(exact_resolution, meets_fps_target, Reverse(fps), format_priority,
   Reverse(pixels))` — smallest wins:
   - `is_decodable(pixelformat)` filters out anything the capture/convert path
     cannot handle (only NV12/YUYV/MJPEG have decode routes in `next_frame`),
     applied before ranking.
   - Exact requested resolution always outranks any other resolution; a larger
     resolution never replaces an exact match.
   - Among same-exactness candidates, highest fps that meets the target
     (within `FPS_TOLERANCE` = 5%) wins; fps target beats format priority when
     the preferred format cannot hit the target (YUYV 1080p@5 vs MJPG 1080p@60
     → MJPG).
   - Format priority (device-adjusted) breaks remaining ties; larger pixel
     count breaks equal-fps ties.
   - MacroSilicon stays a RANKING special case (YUYV first, MJPG still
     available as fallback), consistent with AGENTS.md: "MacroSilicon cards may
     lack NV12 and need the MJPEG fallback."
   - `negotiate_format` keeps the `res_too_small` guard and the
     card-name-fallback error path.
3. All three enumeration loops re-zero their ioctl struct each iteration
   (`std::mem::zeroed`), use a local index counter, and treat a failed
   per-format sub-enumeration (EINVAL on frame-size/frame-interval lists) as
   "skip this format and continue"; only EINVAL on index N of the outer
   `VIDIOC_ENUM_FMT` loop ends enumeration.
4. `get_ext_control`/`set_ext_control` set `size = 0` and `request_fd = 0` for
   scalar controls and use `which = V4L2_CTRL_WHICH_CUR_VAL` (0), per
   `/usr/include/linux/videodev2.h`.
5. The device-name heuristic is untouched and remains the fallback when
   enumeration yields nothing.

Tests: `make_format` now feeds kernel-shaped intervals through
`interval_to_fps` (same path as real enumeration); all existing negotiation
tests converted to kernel data. New: `test_interval_to_fps`,
`test_make_format_converts_kernel_intervals`, and
`test_select_best_format_table` — 8 table-driven cases covering the Elgato
scenario (P010 filtered, exact 1440p60 NV12 beats YUYV), the MacroSilicon
scenario (YUYV capped at 5 fps → MJPG 1080p60 fallback), exact-resolution
dominance (both directions), fps-target-beats-priority, undecodable-only →
`None`, exact-resolution-wins-even-missing-fps, and MacroSilicon equal-fps
YUYV-over-MJPG priority.

## Verification

- `make native-check` — pass
- `make native-test` — pass (core_pipeline 160 passed / 0 failed; all 13
  v4l2 interval + negotiation tests green, including the 3 new ones)
