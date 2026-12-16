---
title: Fix V4L2 no-signal hang and use-after-QBUF in capture path
type: bugfix
ticket: null
created: 2026-12-15
status: built
baseline_revision: 94265369a9193d6a35ad59a1e4d29fb7999d7a48
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
---

# Intent

Two bugs in `core_pipeline/src/v4l2_capture.rs`, plus a capture-loop error-counter bug in `cli_interface/src/main.rs`:

- **Bug A — no-signal hang.** When DQBUF returns EAGAIN (capture card with no HDMI signal — normal for a KVM tool whose target PC is asleep/rebooting), `dqbuf` polls the fd for 1 s and on timeout (`ret == 0`) `continue`s forever. The capture thread never returns, so it never checks the shutdown flag or a feed-switch request, and quitting hangs. Fix: on poll timeout, return a "no frame available" result that propagates as a non-error (`None`) through the Option-returning capture API to `cli_interface/src/main.rs`'s capture loop, which must then check shutdown/feed-switch and try again. A timeout must NOT count toward the capture thread's error counter.
- **Bug B — use-after-QBUF.** In the MJPEG raw-YUV fallback path, `qbuf` returns the buffer to the kernel for DMA while the mmap slice `data` is still read by `extract_raw_yuv_from_mjpg_buffer`, and some paths queue the same buffer twice (break-out arm at ~:1897 and again post-loop at ~:1925). Fix: every dequeued buffer is re-queued exactly once, only after all reads of its mmap data finish. Single qbuf per dqbuf on every path.
- **Bug C — error counter never reset.** `cli_interface/src/main.rs` ~:364/:413-493 has an `errors` counter that is never reset on a successful frame, so the thread exits after 11 *cumulative* (not consecutive) errors despite the "Too many consecutive errors" message. Reset it to 0 after each successful frame.

## Verification

- `make native-check`
- `make native-test`

## Build Log (2026-12-15)

Implemented directly (route=oneshot, review=none). Changed files:

- `core_pipeline/src/v4l2_capture.rs` — Bug A: `dqbuf()` returns `Result<Option<usize>, String>`; poll timeout (1 s) now returns `Ok(None)` instead of looping forever, so the capture thread regains control each second and can check shutdown/feed-switch. `next_frame_raw_nv12` returns new `RawNv12Outcome` (Frame/NoFrame/Unavailable/Failed); `frame_count` only increments after a successful dequeue. Bug B: MJPG raw-YUV fallback now has exactly one `qbuf` per `dqbuf` on every path — extraction happens first, re-queue after all mmap reads; added pure helper `classify_raw_buffer_layout()` (YUYV-first size check) replacing the inline heuristic; redundant `eprintln!` on qbuf errors replaced with `log::error!`.
- `core_pipeline/src/lib.rs` — `RawNv12Outcome` enum; `capture_and_split_planes` maps `NoFrame`/EOF to `Ok(None)` (non-error, retryable) and `Failed` to `Err`.
- `cli_interface/src/main.rs` — capture loop: `Ok(None)` arm logs at debug, sleeps 100 ms, and `continue`s (loop top re-checks shutdown flag and feed-switch); timeout never touches the `errors` counter. Fixed cumulative-error bug: `errors = 0` after each successful frame (was: thread exited after 11 cumulative, not consecutive, errors).

Tests added (no hardware needed): 4× `test_classify_raw_buffer_layout_*` (v4l2_capture.rs), `test_trait_default_raw_nv12_is_unavailable` and `test_capture_and_split_planes_no_frame_is_not_error` (lib.rs).

Results: `make native-check` clean; `make native-test` — all crates pass (core_pipeline 154 passed / 0 failed / 3 ignored, cli_interface 24, input_forwarder 90, device_manager 48, windowing 32, project_x_types 12, project_x_config 5, integration 2, doc-tests 1). Workspace-wide failure in `input_forwarder` mid-run was another agent's in-progress edit; resolved by the time of the final run.

## Implementation Notes

Why: a KVM capture tool's normal operating state includes "no signal" (target off/rebooting); the current code treats that as an infinite retry, hanging shutdown and feed switching, and the MJPEG fallback races the kernel on returned buffers.

Changes (all in scope: `core_pipeline/src/v4l2_capture.rs`, `core_pipeline/src/lib.rs`, `cli_interface/src/main.rs`):

1. `core_pipeline/src/lib.rs`: add `pub enum RawNv12Outcome { Frame(u32, u32, Vec<u8>, Vec<u8>), NoFrame, Unavailable, Failed(String) }` and change the `VideoCaptureProvider::next_frame_raw_nv12` trait method to return `RawNv12Outcome` (default `Unavailable`), so "no frame available yet" is distinguishable from "no fast path" and "error". `capture_and_split_planes` matches on it: `Frame` → success; `NoFrame` → `Ok(None)` (non-error, no fallback); `Failed` → `Err`; `Unavailable` → fall through to the Video-frame fallback. The fallback treats `next_frame() == None` (EOF/exhaustion) as `Ok(None)` instead of an error string.
2. `core_pipeline/src/v4l2_capture.rs` `dqbuf`: return `Result<Option<usize>, String>`; poll timeout returns `Ok(None)` instead of `continue`.
3. `v4l2_capture.rs` `next_frame`: handle `Ok(None)` → return `Ok(None)` (log at debug, not error); move the `frame_count` increment to after a successful dqbuf so no-frame outcomes don't inflate the frame counter.
4. MJPG arm: remove the premature `qbuf` on the raw-YUV break-out (~:1897) so the buffer flows to the post-loop extraction path which owns the single re-queue; add an `Ok(None)` arm to the retry `dqbuf` call (buffer already re-queued there); remove the post-loop `qbuf` (~:1925) before extraction reads the mmap slice; replace `eprintln!` with `error!` per project convention.
5. `v4l2_capture.rs` `extract_raw_yuv_from_mjpg_buffer`: qbuf exactly once on EVERY path — add the missing qbuf on the too-small-buffer branch and on the NV12 success path (after all copies, before returning the frame). Doc comment states the ownership rule.
6. Extract pure helper `classify_raw_buffer_layout(data_len, width, height) -> RawBufferLayout` (`Yuyv422 | Nv12 | TooSmall`) used by the extract function; unit-test boundaries without hardware.
7. `v4l2_capture.rs` `next_frame_raw_nv12` override: return `NoFrame` on dqbuf timeout, `Failed` on error, `Frame` on success, `Unavailable` for non-NV12 formats.
8. `cli_interface/src/main.rs`: `Ok(None)` arm in the capture loop → debug log + continue (no error count, no break); `Ok(Some)` arm resets `errors = 0` so the counter means consecutive errors.

Tests (no hardware): boundary tests for `classify_raw_buffer_layout`; a mock-backed test that `capture_and_split_planes` never returns `Err` on an exhausted mock provider and eventually yields `Ok(None)`.

Constraints honored: dirty tree untouched otherwise (no revert/stage/commit); no plain cargo; never mock hardware; `input_forwarder/`, `windowing/`, `project-x-types/` untouched.

## Plan Change Log

- 2026-12-15: Plan created from oneshot route (pinned), review none (pinned).

## Review Triage Log

(none — review route pinned to none)