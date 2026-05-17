---
title: 'MJPEG Decode Fallback for MacroSilicon Cards'
type: 'feature'
created: '2026-05-12'
status: 'todo'
baseline_commit: ''
context: []
---

## Intent

**Problem:** The two MACROSILICON USB3 capture cards support MJPG as one of their formats. When the format negotiation (Story 9.0) selects MJPG as a fallback (after NV12 and YUYV are exhausted), the current `next_frame()` returns a decode error because MJPEG is compressed data — it cannot be directly mapped to an FFmpeg frame like NV12 or YUYV.

**Approach:** Use FFmpeg's `avcodec` to decode MJPEG frames from the V4L2 buffer into a planar YUV420P frame, then route through the existing two-plane split path. This is a CPU-intensive path compared to NV12, but it's the only way to handle MJPEG without adding a separate VA-API / hardware decode dependency.

## Boundaries & Constraints

**Always:**
- MJPEG decode must happen in `V4l2CaptureProvider::next_frame()` — no changes to the higher-level pipeline.
- The decoded output must be a standard FFmpeg YUV420P frame that downstream code already handles.
- Decode errors must be gracefully handled — don't crash the capture loop on a single bad frame.

**Ask First:**
- If MJPEG decode throughput is insufficient for the target framerate (e.g., can't sustain 30fps at 1440p on the host CPU).
- If hardware-accelerated MJPEG decode (VA-API) is available and worth adding as an alternative path.

**Never:**
- Do not add a separate MJPEG decode thread — keep it in the capture thread to maintain latency characteristics.
- Do not modify the renderer or shader code.
- Do not change the V4L2 streaming/buffer management logic.

## I/O & Edge-Case Matrix

| Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----------|--------------|---------------------------|----------------|
| MJPEG frame from MacroSilicon at 1080p60 | Compressed JPEG data in V4L2 buffer | Decoded to YUV420P, split into planes, GPU rendered | Single bad frame → log warning, skip frame |
| MJPEG frame at 1440p30 | Larger compressed frame | Decoded at lower framerate, less CPU pressure | Same as above |
| Corrupted MJPEG data | Truncated or malformed JPEG | Decode returns error | Frame dropped, debug log, continue to next frame |
| MJPG format not supported by device | Device only has YUYV | Negotiation picks YUYV instead — this story is never triggered | N/A |

## Code Map

- `core_pipeline/src/v4l2_capture.rs` -- Add MJPEG decoder context in `V4l2CaptureProvider`, decode path in `next_frame()`
- `core_pipeline/src/lib.rs` -- No changes needed (YUV420P already handled by existing paths)

## Tasks & Acceptance

### 9.3.1: Add MJPEG decoder context to `V4l2CaptureProvider`

**File:** `core_pipeline/src/v4l2_capture.rs`

Add FFmpeg codec initialization for MJPEG decoding:

```rust
use ffmpeg_next::codec::decoder;
use ffmpeg_next::codec::parser;
use ffmpeg_next::frame::Video as FfmpegVideo;
use ffmpeg_next::format::pixel::Pixel;

pub struct V4l2CaptureProvider {
    fd: RawFd,
    pool: FramePool,
    width: u32,
    height: u32,
    format: CaptureFormatKind,
    buffers: Vec<BufferMapping>,
    frame_count: std::cell::Cell<u64>,
    /// MJPEG decoder — only initialized if format is MJPG.
    mjpeg_decoder: Option<MjpegDecoder>,
}

/// Lightweight MJPEG decoder wrapper around FFmpeg avcodec.
pub struct MjpegDecoder {
    codec: decoder::Video,
    /// Reusable decoded frame — allocated once, reused across calls.
    decoded_frame: FfmpegVideo,
    /// Parser for splitting MJPEG bitstream into frames.
    parser: Option<parser::Context>,
}

impl MjpegDecoder {
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        // Get the MJPEG codec
        let codec = ffmpeg_next::codec::decoder::Video::new(
            &ffmpeg_next::codec::Context::find_by_name("mjpeg")
                .ok_or_else(|| "MJPEG codec not found".to_string())?
                .id(),
        );

        // Configure the decoder
        let mut context = codec.context();
        context.set_width(width);
        context.set_height(height);
        // MJPEG doesn't have a strict pixel format — accept whatever the stream provides
        context.set_pixel_format(Pixel::NV12); // prefer NV12 output

        let codec = context.decoder().video().map_err(|e| {
            format!("Failed to create MJPEG video decoder: {}", e)
        })?;

        Ok(Self {
            codec,
            decoded_frame: FfmpegVideo::empty(),
            parser: None,
        })
    }

    /// Decode a single MJPEG frame from compressed data.
    /// Returns YUV420P pixel data as (y_plane, uv_plane).
    pub fn decode_frame(&mut self, compressed_data: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
        // Send the compressed MJPEG data to the decoder
        self.codec.send_packet(&ffmpeg_next::Packet::from_data(compressed_data))
            .map_err(|e| format!("MJPEG decode send error: {}", e))?;

        // Receive the decoded frame
        self.codec.receive_frame(&mut self.decoded_frame)
            .map_err(|e| format!("MJPEG decode receive error: {}", e))?;

        // Extract Y and UV planes from the decoded frame
        let y_plane = self.decoded_frame.data(0).to_vec();
        let uv_plane = self.decoded_frame.data(1).to_vec();

        Ok((y_plane, uv_plane))
    }
}
```

Update `V4l2CaptureProvider::new()` to initialize the MJPEG decoder when format is MJPG:

```rust
Ok(Self {
    fd,
    pool,
    width,
    height,
    buffers,
    frame_count: std::cell::Cell::new(0),
    mjpeg_decoder: if format == CaptureFormatKind::MJPG {
        Some(MjpegDecoder::new(width, height)?)
    } else {
        None
    },
})
```

**Acceptance:**
- [ ] MJPEG codec is found and initialized by FFmpeg
- [ ] `MjpegDecoder` can decode a single MJPEG frame to YUV420P
- [ ] Unit test: decode a known MJPEG frame and verify output dimensions
- [ ] Non-MJPG devices don't initialize the decoder (zero overhead)

### 9.3.2: Implement MJPEG decode path in `next_frame()`

**File:** `core_pipeline/src/v4l2_capture.rs`

Replace the MJPEG error case with actual decoding:

```rust
CaptureFormatKind::MJPG => {
    // MJPEG is compressed — decode via FFmpeg avcodec
    let decoder = self.mjpeg_decoder.as_mut()
        .ok_or_else(|| "MJPEG decoder not initialized".to_string())?;

    match decoder.decode_frame(data) {
        Ok((y_plane, uv_plane)) => {
            let mut pool_buf = self.pool.acquire();
            let video = pool_buf.as_mut_video();
            unsafe {
                let raw_ptr = video.as_ptr() as *mut AVFrame;
                av_frame_unref(raw_ptr);
                video.alloc(Pixel::NV12, self.width, self.height);
            }

            // Copy decoded planes into the FFmpeg frame
            let y_dst = video.data_mut(0);
            let copy_y = std::cmp::min(y_plane.len(), y_dst.len());
            y_dst[..copy_y].copy_from_slice(&y_plane[..copy_y]);

            let uv_dst = video.data_mut(1);
            let copy_uv = std::cmp::min(uv_plane.len(), uv_dst.len());
            uv_dst[..copy_uv].copy_from_slice(&uv_plane[..copy_uv]);

            if let Err(e) = self.qbuf(buf_idx) {
                eprintln!("V4L2 qbuf error on MJPEG frame {}: {}", count, e);
            }

            Ok(Some(pool_buf))
        }
        Err(e) => {
            // Decode error — log and skip this frame
            log::warn!("MJPEG decode error on frame {}: {}", count, e);
            // Still re-queue the buffer so we can get the next frame
            self.qbuf(buf_idx).ok();
            Err(ffmpeg_next::Error::DecodeError)
        }
    }
}
```

**Acceptance:**
- [ ] MJPEG frames decode to YUV420P correctly
- [ ] Decoded planes are copied into pool buffers without extra copies
- [ ] Decode errors are logged and the frame is skipped (capture loop continues)
- [ ] Integration test: capture from MacroSilicon at MJPG format, verify visual output

### 9.3.3: Update `capture_and_split_planes()` for decoded NV12 frames

**File:** `core_pipeline/src/lib.rs`

The decoded MJPEG frame is already in NV12 format (we configured the decoder to output NV12). The existing NV12 path in `capture_and_split_planes()` should handle it. Just add a comment:

```rust
// Note: NV12 frames can come from two sources:
// 1. Direct V4L2 NV12 capture (Elgato HD60 X) — no CPU decode needed
// 2. MJPEG decode via avcodec (MacroSilicon cards) — decoded to NV12 above
// Both paths produce the same frame layout and are handled identically downstream.
```

**Acceptance:**
- [ ] No code changes needed — existing NV12 path handles both sources
- [ ] Comment added for clarity

### 9.3.4: Performance validation for MJPEG decode path

**File:** `core_pipeline/src/benchmark.rs` (new benchmark section) or integration test

```rust
/// Benchmark MJPEG decode throughput at various resolutions.
/// Run with: cargo bench --bench mjpeg_decode
#[cfg(feature = "benchmark")]
pub fn benchmark_mjpeg_decode() {
    // This is a manual benchmark — requires actual MJPEG frames from the MacroSilicon cards
    // to produce meaningful results. The goal is to confirm that decode at 1080p60 and
    // 1440p30 completes within the frame budget.

    // At 1080p60: ~16.67ms frame budget, MJPEG decode should complete in < 5ms
    // At 1440p30: ~33.33ms frame budget, MJPEG decode should complete in < 8ms
    println!("MJPEG decode benchmark requires live capture data.");
    println!("Run with a MacroSilicon card connected and capture test frames.");
}
```

**Acceptance:**
- [ ] Benchmark code exists and can be run with live hardware
- [ ] MJPEG decode at 1080p60 completes within frame budget
- [ ] MJPEG decode at 1440p30 completes within frame budget
- [ ] If decode is too slow, flag for VA-API hardware acceleration in a future epic

## Verification

**Before this story:** MacroSilicon cards with MJPG format fail to capture (decode error).

**After this story:**
- MacroSilicon #1 captures at 1080p60 via MJPEG decode → YUV420P → GPU shader
- MacroSilicon #2 captures at 1440p30 via MJPEG decode → YUV420P → GPU shader
- Visual output is correct (may have slightly higher CPU than NV12 due to decode)
- CPU usage on MacroSilicon cards: ~10-15% (higher than NV12's 3-5%, but acceptable)

**Note:** If MJPEG decode CPU is too high, the alternative is to configure both MacroSilicon cards to use YUYV instead of MJPG. The format negotiation priority (NV12 > YUYV > MJPG) already handles this — YUYV will be preferred over MJPG unless explicitly overridden. This story exists as a fallback path for when YUYV isn't available or the user prefers MJPG for bandwidth reasons.
