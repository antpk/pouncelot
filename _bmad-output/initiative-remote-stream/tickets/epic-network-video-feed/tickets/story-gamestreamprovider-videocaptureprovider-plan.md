---
title: 'GameStreamProvider (VideoCaptureProvider)'
type: 'feature'
created: '2026-12-17'
status: 'ready-for-dev'
review_loop_iteration: 0
followup_review_recommended: false
context:
  - 'AGENTS.md'
warnings: []
deferred: []
---

## Intent

**Problem:** Story 2.1 landed the GameStream session thread that decodes network video into a bounded `crossbeam` channel of Annex-B `VideoFrame`s, but nothing consumes that channel. The capture thread (which the renderer already drives) needs a `VideoCaptureProvider` that turns those encoded frames into `PoolBuffer`s so a GameStream feed can flow through the existing capture/render path unchanged.

**Approach:** Add `GameStreamProvider` in the `gamestream_client` crate (so it depends on `core_pipeline` for the trait + pool, and `core_pipeline` never depends on `gamestream_client` — no dependency cycle). It owns an ffmpeg-next video decoder chosen from the incoming `video_format`, lazily created on the first frame and recreated when the format changes. `next_frame` blocks on the session's receiver with a short timeout (returns `Ok(None)` on timeout so the capture thread stays responsive), feeds each packet to the decoder, drains decoded frames into a pending queue, converts them to NV12, and writes them into `PoolBuffer`s acquired from the caller-supplied `FramePool`. Decode errors log + fire an injected IDR-request hook and keep going; a disconnected receiver flips `is_end_of_stream()` to true.

## Boundaries & Constraints

**Always:**
- No `.unwrap()` / `expect()` in production code — propagate with `?` (release uses `panic = "abort"`; a panic kills the app with no backtrace). FFmpeg device/format/decode calls must propagate errors.
- Log through `log` (`log::error!`/`warn!`/`debug!`); never `println!`/`eprintln!` outside `main`.
- One file per module: `gamestream_client/src/video.rs` (no nested module dirs).
- Add deps to `gamestream_client/Cargo.toml`, never the root `Cargo.toml`.
- Never shell out to the `ffmpeg` CLI from code (using it once manually to produce a test fixture is fine, but this story generates the fixture in-test with ffmpeg-next's encoder).
- `GameStreamProvider` must never panic on a corrupt packet, a decoder error, or a format change — it logs, fires the IDR hook, and returns `Ok(None)`.
- Output `PoolBuffer`s come from the supplied `FramePool` (acquire → fill → return), NOT `PoolBuffer::from_video` (which makes standalone, non-recycled buffers).

**Block If:**
- `cargo tree` reveals a dependency cycle introduced by `gamestream_client → core_pipeline` (would force a redesign — HALT).
- The system FFmpeg 9.x lacks an H.264 encoder entirely, making the in-test fixture impossible and no fallback encoder exists (HALT; libx264 confirmed present via `ffmpeg -encoders`).
- The decoder for a chosen format cannot be opened at all and the provider cannot make progress (this is a setup failure, handled as `Ok(None)` + IDR hook, not a HALT).

**Never:**
- Do not wire GameStream into the feed path / `create_capture_for_feed` / `spawn_capture_thread` (that is story 2.3). This story delivers the provider + its constructor/API only.
- Do not add a `core_pipeline → gamestream_client` dependency.
- Do not use `VideoConverter` for NV12 (it has no NV12 path and its methods return per-frame `Vec<u8>` — would violate the no-per-frame-allocation constraint). Convert NV12 manually into the pool frame's planes.
- Do not request AV1 unless `ffmpeg::codec::decoder::find(Id::AV1)` returns `Some` (skip AV1 silently if the decoder is unavailable).
- Do not touch CH9329 / input_forwarder or any audio path.

## I/O & Edge-Case Matrix

| Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----------|--------------|---------------------|----------------|
| Happy path (H.264) | Receiver yields valid Annex-B H.264 packets | `next_frame` returns `Ok(Some(PoolBuffer))` with decoded NV12, correct width/height, `BT709`/`MPEG` colour | — |
| Timeout | Receiver empty (no frame yet) | `next_frame` returns `Ok(None)` quickly (< 500 ms); `is_end_of_stream()` stays false | None |
| Corrupt packet | Receiver yields a malformed/corrupt H.264 packet that makes the decoder error | IDR-request hook called once; provider survives; `next_frame` returns `Ok(None)` (no panic) | Log `error!`; fire IDR hook; continue |
| Decoder open failure | `video_format` maps to a codec whose decoder cannot open | Log `error!`; fire IDR hook once; `next_frame` returns `Ok(None)` | Setup failure ≠ corruption; do not spam IDR per frame |
| Format change | First frames H.264, then an H.265 (or AV1) frame | Decoder recreated for the new format; decode succeeds before and after | Recreate lazily on format mismatch |
| Disconnected | All senders dropped / channel closed | `is_end_of_stream()` returns `true`; `next_frame` returns `Ok(None)` | None |
| Unknown / zero format | `video_format == 0` | Treated as H.264 (session.rs is "Simplified: always H.264") | None |
| AV1 unavailable | `video_format` is AV1 but `decoder::find(Id::AV1)` is `None` | Log `error!`; IDR hook; `Ok(None)` (skip, no panic) | Graceful skip |

## Code Map

- `gamestream_client/src/video.rs` -- NEW. The whole provider: `GameStreamProvider` struct, constructor, `impl VideoCaptureProvider`, decoder lifecycle, NV12 conversion, `#[cfg(test)] mod tests`.
- `gamestream_client/src/lib.rs` -- add `pub mod video;` and `pub use video::GameStreamProvider;` alongside existing module decls/re-exports.
- `gamestream_client/Cargo.toml` -- add deps: `core_pipeline = { path = "../core_pipeline" }`, `ffmpeg-next = "9.1"`, `ffmpeg-sys-next = "9.1"` (needed for `av_frame_unref` when reallocating; mirrors `core_pipeline/Cargo.toml`).
- `core_pipeline/src/lib.rs` -- REFERENCE ONLY (do not edit). `trait VideoCaptureProvider` at :44 (`next_frame`, `next_frame_raw_nv12`, `is_end_of_stream`); `use ffmpeg_next as ffmpeg;`; `pub mod buffer_pool;`; `use buffer_pool::FramePool;`; `use project_x_types::PoolBuffer;`.
- `core_pipeline/src/buffer_pool.rs` -- REFERENCE ONLY. `FramePool` (pub mod `buffer_pool`): `new(capacity)`, `with_capacity_and_format(cap,w,h,pixel_format)`, `acquire()->PoolBuffer`, `try_acquire()`, `capacity()`, `available_count()`, `DEFAULT_POOL_CAPACITY=16`. Pre-allocates `capacity × Video::empty()` (frames start EMPTY, w=0/h=0); recycled slots reuse the same physical frame.
- `project-x-types/src/frame.rs` -- REFERENCE ONLY. `PoolBuffer` (:158): `id()`, `from_video(id,frame)` (standalone — do NOT use), `as_mut_video()->&mut ffmpeg::frame::Video` (self-heals, never panics), `as_video()`, `into_video()`.
- `core_pipeline/src/v4l2_capture.rs` (:2833 `next_frame_yuyv`) -- REFERENCE ONLY. Canonical pool-fill pattern: `pool.acquire()` → `as_mut_video()` → `unsafe { av_frame_unref(video.as_ptr() as *mut AVFrame); video.alloc(Pixel::X,w,h); }` → row-by-row `copy_plane` honoring both strides. GameStreamProvider mirrors this but allocates CONDITIONALLY (see Design Notes).
- `gamestream_client/src/session.rs` -- REFERENCE ONLY (story 2.1). `VideoFrame { data: Vec<u8>, frame_type: i32, frame_number: i32, video_format: i32 }` (:33); `Session::video_receiver(&self) -> crossbeam::channel::Receiver<VideoFrame>` (:367); decode callback returns `-1` (DR_NEED_IDR) on overflow (:483).
- `moonlight_sys` -- REFERENCE ONLY. `LiRequestIdrFrame` (C fn, `Limelight.h:1059`) and `VIDEO_FORMAT_*` constants are bindgen-exported at the crate root (build.rs allowlists `Li.*` and `VIDEO_FORMAT_.*`). Story 2.3 wires `moonlight_sys::LiRequestIdrFrame` into the IDR hook.

## Tasks & Acceptance

**Execution:**
- `gamestream_client/Cargo.toml` -- add `core_pipeline`, `ffmpeg-next`, `ffmpeg-sys-next` deps -- provider needs the trait/pool and the ffmpeg bindings.
- `gamestream_client/src/video.rs` -- implement `GameStreamProvider` + `impl VideoCaptureProvider` + NV12 conversion + decoder lifecycle -- the deliverable.
- `gamestream_client/src/video.rs` (`#[cfg(test)] mod tests`) -- unit tests covering every I/O-matrix row -- no real host, no network; fixture generated in-test.
- `gamestream_client/src/lib.rs` -- `pub mod video; pub use video::GameStreamProvider;` -- expose the provider for story 2.3.

**Acceptance Criteria:**
- Given a `FramePool` and a `Receiver<VideoFrame>` fed valid H.264 Annex-B packets, when `next_frame` is called, then it returns `Ok(Some(PoolBuffer))` whose `as_video()` has the decoded width/height, NV12 pixel format, non-empty planes, and `BT709`/`MPEG` colour, and the buffer came from the supplied pool (not `from_video`).
- Given an empty receiver, when `next_frame` is called, then it returns `Ok(None)` in under 500 ms and `is_end_of_stream()` is false.
- Given a corrupt packet that triggers a decoder error, when `next_frame` is called, then the IDR-request hook is invoked and the provider returns `Ok(None)` without panicking.
- Given all senders dropped, when `is_end_of_stream()` is called, then it returns `true`.
- Given a format change mid-stream (H.264 → H.265), when decoding resumes, then the decoder is recreated and decoding succeeds.
- `cargo tree` shows no cycle: `core_pipeline` does not depend on `gamestream_client`.

## Design Notes

**Dependency direction (no cycle).** `gamestream_client` already depends on `core_pipeline`? — No: it does not yet. Adding `core_pipeline` as a dep of `gamestream_client` is safe because `core_pipeline` has no knowledge of `gamestream_client` (it only defines the `VideoCaptureProvider` trait + pools). `cargo tree` after the change must show `core_pipeline` NOT pulling `gamestream_client`. If a cycle appears, HALT.

**Zero-copy pool fill (conditional alloc).** The pool's frames start as `Video::empty()` (no buffer). V4l2's `next_frame_yuyv` unconditionally `av_frame_unref` + `alloc` every frame — that re-allocates per frame. To satisfy "no per-frame allocation," GameStreamProvider allocates ONLY when the frame's format/size/buffer don't already match:
```rust
let mut buf = self.pool.acquire();
let video = buf.as_mut_video();
let (w, h) = (decoded.width(), decoded.height());
let needs_alloc = video.format() != Pixel::NV12
    || video.width() != w || video.height() != h
    || video.data_mut(0).is_empty();
if needs_alloc {
    unsafe {
        av_frame_unref(video.as_ptr() as *mut AVFrame); // ffmpeg_sys_next
        video.alloc(Pixel::NV12, w, h);
    }
}
// then copy/convert decoded planes into video.data_mut(0)/data_mut(1), honoring video.stride(i)
```
First frame allocates; subsequent frames with the same size reuse the recycled frame's NV12 buffer in place. Resolution change (rare) triggers one realloc.

**Manual NV12 conversion (deviation from "existing converter path").** The ticket/architecture say "convert to NV12 via the existing converter path," but `VideoConverter` (frame_converter.rs) has NO NV12 path and its methods return `Option<Vec<u8>>` (per-frame allocation). So conversion is done manually: if the decoder emits NV12, copy the Y plane and interleaved UV plane into the pool frame's two planes; if it emits another 4:2:0 format (e.g. I420), interleave U/V into the NV12 UV plane. Any other pixel format → `log::error!` + skip that frame (no panic, no IDR spam). This is a documented deviation; rationale is the converter's missing NV12 + per-frame Vec allocation.

**Colour.** Every output frame: `set_color_space(ffmpeg::color::Space::BT709)` + `set_color_range(ffmpeg::color::Range::MPEG)` (MPEG = limited range). Feed-level `yuv_color_matrix`/`range` config wiring is story 2.3/2.4.

**Decoder lifecycle.** Map `video_format` → `ffmpeg::codec::Id` (constants from `Limelight.h`, also bindgen-exported via `moonlight_sys`):
- H.264: `VIDEO_FORMAT_H264=0x1`, `H264_HIGH8_444=0x4` → `Id::H264`
- HEVC: `H265=0x100`, `MAIN10=0x200`, `REXT8_444=0x400`, `REXT10_444=0x800` → `Id::HEVC`
- AV1: `AV1_MAIN8=0x1000`, `MAIN10=0x2000`, `HIGH8_444=0x4000` → `Id::AV1` (only if `decoder::find` → `Some`)
- `video_format == 0` → treat as H.264.
Creation: `decoder::find(id)` → `Context::new_with_codec(codec).decoder().open()?.video()?` → `decoder::video::Video`. Store as `Option`. Recreate when the incoming frame's mapped Id differs from the live decoder's Id. `find → None` or `open` error → `log::error!` + IDR hook once + `Ok(None)`.

**next_frame flow.** Keep a `pending: VecDeque<PoolBuffer>` for B-frame reorder.
1. If `pending` non-empty → `pop_front` and return.
2. Else `rx.recv_timeout(Duration::from_millis(100))`:
   - `Ok(vf)` → ensure decoder for `vf.video_format`; `Packet::copy(&vf.data)`; `send_packet`; drain `receive_frame` into `pending` (convert each); return `pending.pop_front()`.
   - `Err(Timeout)` → `Ok(None)`.
   - `Err(Disconnected)` → `self.eof = true; Ok(None)`.
3. Decode errors (`send_packet`/`receive_frame` returning `Err` that is not `EAGAIN`/`Eof`) → `log::error!` + IDR hook + `Ok(None)`. `EAGAIN` → `Ok(None)` (need more packets). `Eof` → `eof = true`.

**IDR hook.** Field `idr_request: Box<dyn FnMut()>`, called on decode error / decoder-open failure. Story 2.3 wires `moonlight_sys::LiRequestIdrFrame`. Tests pass a closure that bumps an `Arc<AtomicUsize>`/`Rc<Cell>`.

**ffmpeg-next API (verified against 9.1.0).** Decoder: `codec::decoder::find(Id)->Option<Codec>`; `codec::context::Context::new_with_codec(codec).decoder()` (`context.rs:70`); `Decoder::open()->Result<Opened>` (`decoder/decoder.rs:12`); `Opened::video(self)->Result<decoder::video::Video>` (`opened.rs:12`). `decoder::video::Video(pub Opened)` derefs to `Opened`: `send_packet<P: packet::Ref>(&mut self,&P)` (`opened.rs:36`; `Packet: packet::Ref` at `packet.rs:265`), `send_eof()` (:47), `receive_frame(&mut self,&mut Frame)` (:56 — pass `&mut frame::Video` via `DerefMut`). `decoder::video::Video`: `width()/height()/format()/color_space()/color_range()/has_b_frames()`. `frame::Video` (`util/frame/video.rs`): `unsafe alloc(&mut self, Pixel, u32, u32)` (:24), `empty()` (:37), `format()/width()/height()` (:52/114/126), `set_color_space(Space)` (:143), `set_color_range(Range)` (:155), `stride(usize)` (:213), `data_mut(usize)->&mut [u8]` (:323), `Deref/DerefMut → Frame` (:353/362). `Packet::copy(&[u8])->Self` exists (allocates); no `copy_from`.

**Test fixture.** Generate H.264 Annex-B ES in-test with ffmpeg-next's `libx264` encoder (present in system FFmpeg 9.1): `encoder::find(Id::H264)` → `Context::new_with_codec(codec).encoder().video()?` → set 64×48, `Pixel::YUV420P`, time base/frame rate → `open_with(Dictionary)` → `send_frame` a few gradient frames (`unsafe Video::alloc(YUV420P,...)`) → `send_eof()` → drain `receive_packet`. Helper converts to Annex-B: detect existing `00 00 00 01` start codes; else rewrite big-endian AVCC length prefixes as start codes (libx264 packet framing verified empirically in-test). Corrupt-packet case: feed a valid stream, then a packet with a corrupted SPS/headers — confirm the decoder errors and the IDR hook fires (h264 may conceal some corruption, so choose a corruption that reliably errors; verify empirically).

## Verification

**Commands:**
- `make native-check` -- expected: SUCCESS (clean `cargo check --all`, no errors/warnings in new code).
- `make native-test` -- expected: SUCCESS (all tests pass, single-threaded; read the output, do not trust `|| true`).
- `cargo tree -p gamestream_client` -- expected: shows `core_pipeline` as a dep and NO `core_pipeline` → `gamestream_client` cycle.

**Manual checks (if no CLI):**
- Inspect `video.rs`: no `.unwrap()`/`expect()` in production paths; `log::` used not `println!`; NV12 conversion honors `stride()`; colour set to BT709/MPEG on every output frame.