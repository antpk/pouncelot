---
title: 'V4L2 row-stride aware frame copies (bytesperline, bytesused, error flags)'
type: bugfix
ticket: ''
created: '2026-12-16'
status: built
baseline_revision: '719a039'
route: 'oneshot'
route_source: 'pinned'
risk: 'medium'
review: 'none'
review_source: 'pinned'
lenses_ran: []
review_loop_iteration: 0
context:
  - 'core_pipeline/src/v4l2_capture.rs'
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** Now that VIDIOC_G_FMT/S_FMT work, the driver's row stride
(`v4l2_pix_format.bytesperline`) is available but ignored. All frame copies are
flat: they assume source rows are exactly `width * bpp` bytes and destination
AVFrame rows are exactly `width` bytes, while ffmpeg AVFrames have padded
linesizes (`frame.stride(plane)`) and some drivers pad source rows. Result:
sheared images at widths like 1366/1440 or on padded drivers. Additionally
`dqbuf` slices by `buf.length` instead of the valid `buf.bytesused`, and
frames flagged `V4L2_BUF_FLAG_ERROR` (0x0040) are not skipped.

**Approach:** Store the negotiated `bytesperline`/`sizeimage` after
S_FMT/G_FMT, add one pure `copy_plane(src, src_stride, dst, dst_stride,
row_bytes, rows)` helper that copies row-by-row with bounds checks, and use it
at every copy site with the correct per-plane strides. Use `bytesused` for the
valid slice length (MJPEG gets only `bytesused` bytes) and skip error-flagged
buffers while re-queueing them exactly once.

</frozen-after-approval>

## Implementation Notes

Oneshot route: single-file change in `core_pipeline/src/v4l2_capture.rs`,
direct bug report with a fully specified fix; no ticket tree, no gaps to
clarify.

Decisions:

- `copy_plane` breaks at the first row that does not fit in src or dst (offsets
  are monotonic, so this copies the minimum available rows without panicking).
- Effective source stride = driver `bytesperline` when it is at least
  `row_bytes`, else `row_bytes` fallback (covers drivers reporting 0). Per
  format: NV12 luma and UV = bytesperline; YUYV422 packed = bytesperline
  (default width*2); planar YUV420 U/V (MJPEG decode result planes) =
  bytesperline/2 where applicable — but MJPEG decode planes come from
  `extract_plane`, which already de-pads the decoded frame, so their source
  stride is the decoded plane width; only the dst AVFrame stride needs fixing
  there.
- NV12 kernel layout: UV plane starts at `bytesperline * height` when the
  driver pads rows; else the legacy flat `width * height` offset.
- `V4L2_BUF_FLAG_ERROR` handling lives inside `dqbuf`: an error-flagged buffer
  is re-queued there (dqbuf owns re-queue, so exactly once) and draining
  continues; it is never returned to callers.
- `dqbuf` now returns `(index, bytesused)`; callers clamp the mmap slice to
  `bytesused` when it is non-zero and within `length`.
- The NV12 fast path (`next_frame_nv12_fast`, uses `extend_from_slice` so the
  grep for `copy_from_slice` missed it) has the same flat assumption and is
  fixed too.
- Scope guard: `core_pipeline/src/lib.rs` and the `eprintln!`/log lines in
  `v4l2_capture.rs` are owned by another agent — not touched.

Files touched: `core_pipeline/src/v4l2_capture.rs` (only).

## Plan Change Log

- 2026-12-16: implemented as planned; one deviation — the U/V deinterleave in
  `extract_raw_yuv_from_mjpg_buffer` runs as two sequential passes (U then V)
  because a single loop holding both `data_mut(1)` and `data_mut(2)` borrows
  fails E0499. Same semantics, bounds-checked.

## Review Triage Log

Review route pinned to 'none' — no lenses ran.

## Verification

**Commands:**
- `make native-check` -- SUCCESS, no warnings in changed code
- `make native-test` -- SUCCESS: core_pipeline 164 passed / 0 failed / 3 ignored,
  including `test_copy_plane_equal_strides`, `test_copy_plane_padded_src_and_dst`
  (width 1366, src stride 1376, dst stride 1408), `test_copy_plane_short_source_no_panic`,
  `test_copy_plane_short_dst_no_panic`; all other crates green.

**Result:** built. New unit tests cover equal strides, padded src/dst strides,
and short source/destination without panics. Real-camera verification
(`/dev/video0` via `make dev-test`) not run in this worktree.