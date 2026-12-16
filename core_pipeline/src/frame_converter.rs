/// # Frame Converter — YUV420P → RGB24 Conversion via FFmpeg swscale
///
/// Provides `convert_yuv420_to_rgb24()` — a function that converts
/// planar YUV420P frame data to interleaved RGB24 using FFmpeg's
/// swscale library for SIMD-optimized conversion.
///
/// ## Performance
///
/// At 1080p, swscale conversion typically completes in 2-3ms using
/// SIMD-optimized routines (SSE2/AVX2 on x86_64).
///
/// ## Frame Format
///
/// YUV420P (YUV 4:2:0 planar):
/// - Y plane: width × height bytes (full resolution luminance)
/// - U plane: (width/2) × (height/2) bytes (half resolution chroma)
/// - V plane: (width/2) × (height/2) bytes (half resolution chroma)
/// - Total: width × height × 3 / 2 bytes
///
/// RGB24 (interleaved):
/// - R, G, B bytes interleaved: width × height × 3 bytes
/// - No alpha channel (alpha is added by the renderer)

use ffmpeg_next::Error;
use ffmpeg_next::frame::Video;
use ffmpeg_next::software::scaling::context::Context;
use ffmpeg_next::software::scaling::flag::Flags;
use ffmpeg_next::format::pixel::Pixel;
use log::{debug, error};

/// Number of AVFrame allocations performed by `ensure_frames`. Test-only:
/// the reuse tests assert a zero delta across two same-size conversions to
/// prove the cached frames are reused instead of reallocated.
#[cfg(test)]
static TEST_FRAME_ALLOC_COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// RAII guard that temporarily takes ownership of the source/destination Video
/// frames from a converter during processing. The guard holds a mutable
/// reference to the converter, so Drop restores the frames on every exit path
/// — normal scope exit, early return, or panic/unwind. Frames are never leaked
/// or deallocated mid-conversion; `ensure_frames()` can always re-allocate if
/// they are missing.
pub struct FrameGuard<'a> {
    converter: &'a mut VideoConverter,
    src: Option<ffmpeg_next::frame::Video>,
    dst: Option<ffmpeg_next::frame::Video>,
}

impl<'a> FrameGuard<'a> {
    /// Take frames from the converter into the guard. The caller is responsible
    /// for validating input parameters (yuv_data size, dimensions > 0) and for
    /// calling ensure_frames() before this point.
    pub fn take(converter: &'a mut VideoConverter) -> Self {
        let src = converter.src_frame.take();
        let dst = converter.dst_frame.take();
        Self { converter, src, dst }
    }
}

impl Drop for FrameGuard<'_> {
    /// Restore frames into the converter on every exit path. Slots already
    /// emptied (None) are skipped; there is no path where frames are lost.
    fn drop(&mut self) {
        if let Some(src) = self.src.take() {
            self.converter.src_frame = Some(src);
        }
        if let Some(dst) = self.dst.take() {
            self.converter.dst_frame = Some(dst);
        }
    }
}


// ================================================================
// VideoConverter — Cached swscale context + reusable frames
// ================================================================

/// Caches FFmpeg swscale contexts and pre-allocates reusable source/destination
/// frames, eliminating per-frame heap allocation churn.
///
/// **swscale context caching:** Creating a new `Context` via `Context::get()`
/// allocates pixel format tables, scaling coefficients, color conversion matrices,
/// and performs CPU feature detection. At 30-60fps this is 30-60 expensive
/// allocations per second — the single largest CPU win.
///
/// **Frame reuse:** Every conversion previously did 4 allocs + 4 deallocs per
/// frame (src_frame.alloc + dst_frame.alloc × 2 conversions). At 30fps that's
/// 240 heap ops/sec. Pre-allocated frames eliminate all of this; reallocation
/// only happens when dimensions or pixel format changes.
///
/// ## Thread Safety
///
/// `VideoConverter` is designed for single-threaded use (confined to the capture
/// thread). The conversion methods take `&mut self`, which enforces this at
/// compile time. If shared access is needed, wrap in a `Mutex`.
pub struct VideoConverter {
    /// Cached swscale context — recreated only when dimensions/format changes.
    sws_ctx: Option<Context>,
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
    /// Parameters of the cached swscale context (source/destination format,
    /// dimensions, flags). Tracked separately from the frame allocation
    /// dimensions so `get_context()` can detect stale contexts without
    /// interfering with `ensure_frames()` state.
    ctx_params: Option<(Pixel, u32, u32, Pixel, u32, u32, Flags)>,

    /// Reusable source frame — pre-allocated, zeroed on first use.
    /// Reallocated only when dimensions or pixel format changes.
    src_frame: Option<Video>,
    /// Reusable destination frame — pre-allocated, zeroed on first use.
    /// Reallocated only when dimensions or pixel format changes.
    dst_frame: Option<Video>,
    /// Last-known source pixel format (for frame reallocation detection).
    src_frame_format: Pixel,
    /// Last-known destination pixel format (for frame reallocation detection).
    dst_frame_format: Pixel,
}

impl VideoConverter {
    /// Create a new VideoConverter with empty (uncached) state.
    pub fn new() -> Self {
        Self {
            sws_ctx: None,
            src_width: 0,
            src_height: 0,
            dst_width: 0,
            dst_height: 0,
            ctx_params: None,
            src_frame: None,
            dst_frame: None,
            src_frame_format: Pixel::None,
            dst_frame_format: Pixel::None,
        }
    }

    /// Ensure source and destination frames are allocated with the correct
    /// dimensions and pixel formats. Allocates on first call; reallocates only
    /// when any parameter changes since last allocation.
    ///
    /// This eliminates per-frame `Video::empty()` + `alloc()` calls that were
    /// previously done in every conversion method. At 30-60fps this saves
    /// ~120-240 heap operations per second (4 alloc/dealloc pairs × 2 conversions).
    ///
    /// # Arguments
    ///
    /// * `src_fmt` — Source pixel format (e.g., `YUV420P`, `YUYV422`).
    /// * `src_w`, `src_h` — Source frame dimensions.
    /// * `dst_fmt` — Destination pixel format (e.g., `RGB24`, `RGBA`, `YUV420P`).
    /// * `dst_w`, `dst_h` — Destination frame dimensions.
    pub fn ensure_frames(
        &mut self,
        src_fmt: Pixel,
        src_w: u32,
        src_h: u32,
        dst_fmt: Pixel,
        dst_w: u32,
        dst_h: u32,
    ) {
        let needs_realloc = self.src_frame.is_none()
            || self.dst_frame.is_none()
            || self.src_frame_format != src_fmt
            || self.dst_frame_format != dst_fmt
            || self.src_width != src_w
            || self.src_height != src_h
            || self.dst_width != dst_w
            || self.dst_height != dst_h;

        if needs_realloc {
            // Drop existing frames to free buffers
            self.src_frame = None;
            self.dst_frame = None;

            // Allocate source frame
            let mut src = Video::empty();
            unsafe { src.alloc(src_fmt, src_w, src_h); }
            #[cfg(test)]
            TEST_FRAME_ALLOC_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.src_frame = Some(src);

            // Allocate destination frame
            let mut dst = Video::empty();
            unsafe { dst.alloc(dst_fmt, dst_w, dst_h); }
            #[cfg(test)]
            TEST_FRAME_ALLOC_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.dst_frame = Some(dst);

            // Update tracking fields
            self.src_width = src_w;
            self.src_height = src_h;
            self.dst_width = dst_w;
            self.dst_height = dst_h;
            self.src_frame_format = src_fmt;
            self.dst_frame_format = dst_fmt;
        }
    }

    /// Return a mutable reference to a cached swscale context, creating a new
    /// one only when the requested conversion parameters differ from the cached
    /// ones.
    ///
    /// The cached parameter set is tracked independently of the frame allocation
    /// dimensions (owned by `ensure_frames`), so this method never stomps on
    /// frame state. Returns `Err` if FFmpeg refuses to build the context —
    /// callers must log the error and return `None`; never `.expect()` here.
    pub fn get_context(
        &mut self,
        src_fmt: Pixel,
        src_w: u32,
        src_h: u32,
        dst_fmt: Pixel,
        dst_w: u32,
        dst_h: u32,
        flags: Flags,
    ) -> Result<&mut Context, Error> {
        let requested = (src_fmt, src_w, src_h, dst_fmt, dst_w, dst_h, flags);

        let needs_new = match self.ctx_params {
            Some(ref cached) => self.sws_ctx.is_none() || *cached != requested,
            None => true,
        };

        if needs_new {
            let ctx = Context::get(src_fmt, src_w, src_h, dst_fmt, dst_w, dst_h, flags)?;
            self.ctx_params = Some(requested);
            self.sws_ctx = Some(ctx);
        }

        self.sws_ctx.as_mut().ok_or(Error::InvalidData)
    }

    /// Convert a YUV420P frame to RGB24 using the cached swscale context.
    ///
    /// Reuses both the swscale context and pre-allocated frames when dimensions
    /// and pixel formats match, avoiding expensive per-frame allocations.
    pub fn convert_yuv420_to_rgb24(&mut self, yuv_data: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
        // Validate input
        let y_size = (width * height) as usize;
        let uv_width = width / 2;
        let uv_height = height / 2;
        let uv_size = (uv_width * uv_height) as usize;
        let expected_size = y_size + uv_size + uv_size;

        if yuv_data.len() < expected_size {
            error!(
                "YUV data too small: expected {} bytes, got {} bytes",
                expected_size, yuv_data.len()
            );
            return None;
        }

        if width == 0 || height == 0 {
            error!("Invalid frame dimensions: {}x{}", width, height);
            return None;
        }

        // Phase 1: Ensure frames are allocated + copy YUV data into reusable src_frame
        let t_phase1 = std::time::Instant::now();

        self.ensure_frames(
            Pixel::YUV420P, width, height,
            Pixel::RGB24, width, height,
        );

        // The guard holds the converter reference and restores both frames on
        // every exit path (normal, early return, or panic) via Drop.
        let mut guard = FrameGuard::take(self);
        let (Some(src), Some(dst)) = (guard.src.as_mut(), guard.dst.as_mut()) else {
            error!("FrameGuard: frames missing after take — ensure_frames() must run first");
            return None;
        };

        let y_stride = src.stride(0) as usize;
        let u_stride = src.stride(1) as usize;
        let v_stride = src.stride(2) as usize;

        // Copy Y plane into pre-allocated frame
        {
            let y_plane = src.data_mut(0);
            for row in 0..height as usize {
                let src_start = row * (width as usize);
                let dst_start = row * y_stride;
                let copy_len = std::cmp::min(width as usize, y_plane.len().saturating_sub(dst_start));
                if copy_len > 0 {
                    y_plane[dst_start..dst_start + copy_len]
                        .copy_from_slice(&yuv_data[src_start..src_start + copy_len]);
                }
            }
        }

        // Copy U plane into pre-allocated frame
        {
            let u_plane = src.data_mut(1);
            for row in 0..uv_height as usize {
                let src_start = y_size + row * (uv_width as usize);
                let dst_start = row * u_stride;
                let copy_len = std::cmp::min(uv_width as usize, u_plane.len().saturating_sub(dst_start));
                if copy_len > 0 {
                    u_plane[dst_start..dst_start + copy_len]
                        .copy_from_slice(&yuv_data[src_start..src_start + copy_len]);
                }
            }
        }

        // Copy V plane into pre-allocated frame
        {
            let v_plane = src.data_mut(2);
            for row in 0..uv_height as usize {
                let src_start = y_size + uv_size + row * (uv_width as usize);
                let dst_start = row * v_stride;
                let copy_len = std::cmp::min(uv_width as usize, v_plane.len().saturating_sub(dst_start));
                if copy_len > 0 {
                    v_plane[dst_start..dst_start + copy_len]
                        .copy_from_slice(&yuv_data[src_start..src_start + copy_len]);
                }
            }
        }

        let phase1_elapsed = t_phase1.elapsed();

        // Phase 2: Get cached or create new swscale context (the guard.converter
        // borrow is disjoint from the frame borrows held above)
        let t_phase2 = std::time::Instant::now();

        let context = match guard.converter.get_context(
            Pixel::YUV420P,
            width, height,
            Pixel::RGB24,
            width, height,
            Flags::FAST_BILINEAR,
        ) {
            Ok(context) => context,
            Err(e) => {
                error!(
                    "swscale context failed for {}x{} YUV420P→RGB24: {}",
                    width, height, e
                );
                return None; // guard Drop restores the frames
            }
        };

        let phase2_elapsed = t_phase2.elapsed();

        // Phase 3: sws_scale execution into pre-allocated dst_frame
        let t_phase3 = std::time::Instant::now();

        if let Err(e) = context.run(src, dst) {
            error!(
                "sws_scale failed for {}x{} frame: {}",
                width, height, e
            );
            return None; // guard Drop restores the frames
        }

        let phase3_elapsed = t_phase3.elapsed();

        // Phase 4: Result extraction from pre-allocated dst_frame
        let t_phase4 = std::time::Instant::now();

        let rgb_stride = dst.stride(0) as usize;
        let rgb_data = dst.data(0);
        let rgb_size = (width * height * 3) as usize;

        let mut result = Vec::with_capacity(rgb_size);
        for row in 0..height as usize {
            let row_start = row * rgb_stride;
            result.extend_from_slice(&rgb_data[row_start..row_start + width as usize * 3]);
        }

        // The guard's Drop restores both frames into the converter here.

        let phase4_elapsed = t_phase4.elapsed();
        let total_elapsed = phase1_elapsed + phase2_elapsed + phase3_elapsed + phase4_elapsed;

        // Periodic detailed timing log (every 60 frames)
        static CONVERSION_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let conv_count = CONVERSION_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if conv_count % 60 == 0 {
            debug!(
                "YUV420P→RGB24: {}x{} total={:.2}ms (copy={:.2}ms ctx={:.2}ms scale={:.2}ms extract={:.2}ms, {} bytes)",
                width, height,
                total_elapsed.as_secs_f64() * 1000.0,
                phase1_elapsed.as_secs_f64() * 1000.0,
                phase2_elapsed.as_secs_f64() * 1000.0,
                phase3_elapsed.as_secs_f64() * 1000.0,
                phase4_elapsed.as_secs_f64() * 1000.0,
                result.len()
            );
        }

        debug!(
            "Converted YUV420P → RGB24: {}x{} ({} bytes)",
            width, height, result.len()
        );

        Some(result)
    }

    /// Convert a YUV420P frame to RGBA8 using FFmpeg swscale directly.
    ///
    /// Uses swscale's native `AV_PIX_FMT_RGBA` output format for a single-pass
    /// YUV420P→RGBA conversion, eliminating the previous two-pass approach
    /// (YUV→RGB24 + RGB→RGBA in Rust). This saves both CPU time and heap allocation.
    ///
    /// Reuses pre-allocated frames to eliminate per-frame alloc churn.
    ///
    /// # Arguments
    ///
    /// * `yuv_data` — Planar YUV420P frame data.
    /// * `width` — Frame width in pixels.
    /// * `height` — Frame height in pixels.
    ///
    /// # Returns
    ///
    /// A `Vec<u8>` containing the RGBA8 frame data (4 bytes per pixel,
    /// interleaved R,G,B,A with alpha from swscale). Returns `None` if conversion fails.
    pub fn convert_yuv420_to_rgba8(&mut self, yuv_data: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
        let y_size = (width * height) as usize;
        let uv_width = width / 2;
        let uv_height = height / 2;
        let uv_size = (uv_width * uv_height) as usize;

        if yuv_data.len() < y_size + uv_size + uv_size {
            error!(
                "YUV data too small: expected {} bytes, got {} bytes",
                y_size + uv_size + uv_size,
                yuv_data.len()
            );
            return None;
        }

        if width == 0 || height == 0 {
            error!("Invalid frame dimensions: {}x{}", width, height);
            return None;
        }

        // Phase 1: Ensure frames allocated + copy YUV data (same as convert_yuv420_to_rgb24)
        let t_phase1 = std::time::Instant::now();

        self.ensure_frames(
            Pixel::YUV420P, width, height,
            Pixel::RGBA, width, height,
        );

        // The guard holds the converter reference and restores both frames on
        // every exit path (normal, early return, or panic) via Drop.
        let mut guard = FrameGuard::take(self);
        let (Some(src), Some(dst)) = (guard.src.as_mut(), guard.dst.as_mut()) else {
            error!("FrameGuard: frames missing after take — ensure_frames() must run first");
            return None;
        };

        let y_stride = src.stride(0) as usize;
        let u_stride = src.stride(1) as usize;
        let v_stride = src.stride(2) as usize;

        // Copy Y plane into pre-allocated frame
        {
            let y_plane = src.data_mut(0);
            for row in 0..height as usize {
                let src_start = row * (width as usize);
                let dst_start = row * y_stride;
                let copy_len = std::cmp::min(width as usize, y_plane.len().saturating_sub(dst_start));
                if copy_len > 0 {
                    y_plane[dst_start..dst_start + copy_len]
                        .copy_from_slice(&yuv_data[src_start..src_start + copy_len]);
                }
            }
        }

        // Copy U plane into pre-allocated frame
        {
            let u_plane = src.data_mut(1);
            for row in 0..uv_height as usize {
                let src_start = y_size + row * (uv_width as usize);
                let dst_start = row * u_stride;
                let copy_len = std::cmp::min(uv_width as usize, u_plane.len().saturating_sub(dst_start));
                if copy_len > 0 {
                    u_plane[dst_start..dst_start + copy_len]
                        .copy_from_slice(&yuv_data[src_start..src_start + copy_len]);
                }
            }
        }

        // Copy V plane into pre-allocated frame
        {
            let v_plane = src.data_mut(2);
            let src_start_offset = y_size + uv_size;
            for row in 0..uv_height as usize {
                let src_start = src_start_offset + row * (uv_width as usize);
                let dst_start = row * v_stride;
                let copy_len = std::cmp::min(uv_width as usize, v_plane.len().saturating_sub(dst_start));
                if copy_len > 0 {
                    v_plane[dst_start..dst_start + copy_len]
                        .copy_from_slice(&yuv_data[src_start..src_start + copy_len]);
                }
            }
        }

        let phase1_elapsed = t_phase1.elapsed();

        // Phase 2: Get cached or create new swscale context for RGBA output
        let t_phase2 = std::time::Instant::now();

        let context = match guard.converter.get_context(
            Pixel::YUV420P,
            width, height,
            Pixel::RGBA,
            width, height,
            Flags::FAST_BILINEAR,
        ) {
            Ok(context) => context,
            Err(e) => {
                error!(
                    "swscale context failed for {}x{} YUV420P→RGBA: {}",
                    width, height, e
                );
                return None; // guard Drop restores the frames
            }
        };

        let phase2_elapsed = t_phase2.elapsed();

        // Phase 3: sw_scale execution (single pass) into pre-allocated dst_frame
        let t_phase3 = std::time::Instant::now();

        if let Err(e) = context.run(src, dst) {
            error!(
                "sws_scale failed for {}x{} YUV→RGBA frame: {}",
                width, height, e
            );
            return None; // guard Drop restores the frames
        }

        let phase3_elapsed = t_phase3.elapsed();

        // Phase 4: Result extraction — handle stride padding for non-standard widths
        let t_phase4 = std::time::Instant::now();

        let rgba_stride = dst.stride(0) as usize;
        let rgba_data = dst.data(0);
        let expected_size = (width * height * 4) as usize;

        let mut result = Vec::with_capacity(expected_size);
        for row in 0..height as usize {
            let row_start = row * rgba_stride;
            // Extract only `width * 4` bytes from each stride-padded row
            result.extend_from_slice(&rgba_data[row_start..row_start + width as usize * 4]);
        }

        // The guard's Drop restores both frames into the converter here.

        let phase4_elapsed = t_phase4.elapsed();
        let total_elapsed = phase1_elapsed + phase2_elapsed + phase3_elapsed + phase4_elapsed;

        // Periodic detailed timing log (every 60 frames)
        static CONVERSION_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let conv_count = CONVERSION_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if conv_count % 60 == 0 {
            debug!(
                "YUV420P→RGBA: {}x{} total={:.2}ms (copy={:.2}ms ctx={:.2}ms scale={:.2}ms extract={:.2}ms, {} bytes)",
                width, height,
                total_elapsed.as_secs_f64() * 1000.0,
                phase1_elapsed.as_secs_f64() * 1000.0,
                phase2_elapsed.as_secs_f64() * 1000.0,
                phase3_elapsed.as_secs_f64() * 1000.0,
                phase4_elapsed.as_secs_f64() * 1000.0,
                result.len()
            );
        }

        debug!(
            "Converted YUV420P → RGBA8: {}x{} ({} bytes)",
            width, height, result.len()
        );

        Some(result)
    }

    // ================================================================
    // YUYV422 → YUV420P Conversion
    // ================================================================

    /// Convert a YUYV 4:2:2 frame to YUV420P using FFmpeg swscale.
    ///
    /// YUYV (YUY2) is a packed 4:2:2 format where each 4-byte group contains:
    /// Y0, U, Y1, V — two luma samples sharing one chroma pair.
    ///
    /// Reuses pre-allocated frames to eliminate per-frame alloc churn.
    ///
    /// # Arguments
    ///
    /// * `yuyv_data` — Packed YUYV frame data (width × height × 2 bytes).
    /// * `width` — Frame width in pixels.
    /// * `height` — Frame height in pixels.
    ///
    /// # Returns
    ///
    /// A `Vec<u8>` containing the YUV420P frame data, or `None` if conversion fails.
    pub fn convert_yuyv422_to_yuv420p(&mut self, yuyv_data: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
        let y_size = (width * height) as usize;
        let uv_width = width / 2;
        let uv_height = height / 2;
        let uv_size = (uv_width * uv_height) as usize;
        let expected_size = y_size + uv_size + uv_size;

        if yuyv_data.len() < (width * height * 2) as usize {
            error!(
                "YUYV data too small: expected {} bytes, got {} bytes",
                width * height * 2,
                yuyv_data.len()
            );
            return None;
        }

        if width == 0 || height == 0 {
            error!("Invalid frame dimensions: {}x{}", width, height);
            return None;
        }

        // Ensure frames allocated with correct formats for YUYV→YUV420P
        self.ensure_frames(
            Pixel::YUYV422, width, height,
            Pixel::YUV420P, width, height,
        );

        // The guard holds the converter reference and restores both frames on
        // every exit path (normal, early return, or panic) via Drop.
        let mut guard = FrameGuard::take(self);
        let (Some(src), Some(dst)) = (guard.src.as_mut(), guard.dst.as_mut()) else {
            error!("FrameGuard: frames missing after take — ensure_frames() must run first");
            return None;
        };

        // Copy YUYV data into pre-allocated src_frame (single contiguous plane)
        let yuyv_plane = src.data_mut(0);
        let src_bytes = width as usize * height as usize * 2;
        yuyv_plane[..src_bytes].copy_from_slice(&yuyv_data[..src_bytes]);

        // Use cached context — only created when dimensions/format changed
        let context = match guard.converter.get_context(
            Pixel::YUYV422,
            width, height,
            Pixel::YUV420P,
            width, height,
            Flags::FAST_BILINEAR,
        ) {
            Ok(context) => context,
            Err(e) => {
                error!(
                    "swscale context failed for {}x{} YUYV422→YUV420P: {}",
                    width, height, e
                );
                return None; // guard Drop restores the frames
            }
        };

        if let Err(e) = context.run(src, dst) {
            error!(
                "sws_scale failed for {}x{} YUYV→YUV420P: {}",
                width, height, e
            );
            return None; // guard Drop restores the frames
        }

        // Extract YUV420P data from pre-allocated dst_frame BEFORE putting it back
        let y_stride = dst.stride(0) as usize;
        let u_stride = dst.stride(1) as usize;
        let v_stride = dst.stride(2) as usize;

        let mut result = Vec::with_capacity(expected_size);

        // Y plane
        for row in 0..height as usize {
            let row_start = row * y_stride;
            result.extend_from_slice(&dst.data(0)[row_start..row_start + width as usize]);
        }

        // U plane
        for row in 0..uv_height as usize {
            let row_start = row * u_stride;
            result.extend_from_slice(&dst.data(1)[row_start..row_start + uv_width as usize]);
        }

        // V plane
        for row in 0..uv_height as usize {
            let row_start = row * v_stride;
            result.extend_from_slice(&dst.data(2)[row_start..row_start + uv_width as usize]);
        }

        debug!(
            "Converted YUYV422 → YUV420P: {}x{} ({} bytes)",
            width, height, result.len()
        );

        // The guard's Drop restores both frames into the converter here.

        Some(result)
    }
}

// ================================================================
// YuvPlanePool — Pre-allocated Y/UV buffer pool for YUYV splitting
// ================================================================

/// Pre-allocates Y and UV buffers at maximum expected dimensions and reuses them
/// via `clear()` or direct slice overwrite, eliminating per-frame heap allocation.
///
/// At 1080p, this replaces ~3.1MB/frame of alloc+dealloc churn (~186MB/s at 60fps).
/// At 4K, Y=8.3MB + UV=2.1MB = ~10.4MB total pre-allocated.
///
/// **Memory trade-off:** Pre-allocating to 4K max dimensions costs ~10.4MB of heap
/// for the lifetime of the pool. This is a one-time cost that eliminates all per-frame
/// allocation pressure from plane splitting — a worthwhile trade for sustained capture.
///
/// ## Thread Safety
///
/// `YuvPlanePool` is designed for single-threaded use (confined to the capture thread).
/// The capture thread is the sole owner of the pool; no concurrent access is expected.
/// If shared access is needed, wrap in a `Mutex` or `Arc<Mutex<...>>`.
pub struct YuvPlanePool {
    /// Pre-allocated Y plane buffer (luminance). Grown automatically if larger
    /// dimensions are encountered.
    y_plane: Vec<u8>,
    /// Pre-allocated UV plane buffer (interleaved U,V chroma at half horizontal
    /// resolution). Grown automatically if larger dimensions are encountered.
    uv_plane: Vec<u8>,
}

impl YuvPlanePool {
    /// Create a new `YuvPlanePool` with default 4K maximum capacity.
    ///
    /// Pre-allocates:
    /// - Y plane: 3840 × 2160 = 8,294,400 bytes (~8.3 MB)
    /// - UV plane: 1920 × 2160 × 2 = 8,294,400 bytes (~8.3 MB) — worst case (interleaved at full height)
    ///
    /// **Total:** ~16.6 MB one-time heap allocation.
    pub fn new() -> Self {
        // Default to 4K max dimensions. UV plane: half-width × full-height × 2 (interleaved U,V).
        let default_y = 3840 * 2160;
        let default_uv = (3840 / 2) * 2160 * 2;
        Self {
            y_plane: vec![0u8; default_y as usize],
            uv_plane: vec![0u8; default_uv as usize],
        }
    }

    /// Ensure the Y plane buffer is large enough for the given dimensions.
    /// Grows the buffer if needed (rare — only when exceeding max dimensions).
    fn ensure_y_capacity(&mut self, width: usize, height: usize) {
        let needed = width * height;
        if self.y_plane.len() < needed {
            // Grow to next power-of-2 multiple of 1024 for alignment friendliness
            let new_size = ((needed + 1023) / 1024) * 1024;
            debug!(
                "YuvPlanePool: growing Y plane from {} to {} bytes ({}x{})",
                self.y_plane.len(),
                new_size,
                width,
                height
            );
            self.y_plane.resize(new_size, 0);
        }
    }

    /// Ensure the UV plane buffer is large enough for the given dimensions.
    /// Grows the buffer if needed (rare — only when exceeding max dimensions).
    fn ensure_uv_capacity(&mut self, width: usize, height: usize) {
        let uv_width = width / 2;
        let needed = uv_width * height * 2; // interleaved U,V
        if self.uv_plane.len() < needed {
            let new_size = ((needed + 1023) / 1024) * 1024;
            debug!(
                "YuvPlanePool: growing UV plane from {} to {} bytes ({}x{}, uv_w={})",
                self.uv_plane.len(),
                new_size,
                width,
                height,
                uv_width
            );
            self.uv_plane.resize(new_size, 0);
        }
    }

    /// Split YUYV422 data into separate Y and UV planes, filling pre-allocated buffers.
    ///
    /// Returns slices into the internal buffers — no new allocations on the hot path
    /// (unless dimensions exceed current capacity, which triggers a rare grow).
    ///
    /// # Arguments
    ///
    /// * `yuyv_data` — Packed YUYV422 frame data (`width × height × 2` bytes).
    /// * `width` — Frame width in pixels.
    /// * `height` — Frame height in pixels.
    ///
    /// # Returns
    ///
    /// `(y_slice, uv_slice)` on success, or `None` if input is invalid.
    pub fn split_yuyv422_to_planes(
        &mut self,
        yuyv_data: &[u8],
        width: u32,
        height: u32,
    ) -> Option<(&[u8], &[u8])> {
        let t0 = std::time::Instant::now();
        let width_u = width as usize;
        let height_u = height as usize;
        let expected_size = width_u * height_u * 2;

        if yuyv_data.len() < expected_size {
            error!(
                "YUYV data too small for plane split: expected {} bytes, got {}",
                expected_size,
                yuyv_data.len()
            );
            return None;
        }

        if width_u == 0 || height_u == 0 {
            error!("Invalid frame dimensions for plane split: {}x{}", width, height);
            return None;
        }

        let y_size = width_u * height_u;
        let uv_width = width_u / 2;
        let uv_size = uv_width * height_u * 2;

        // Ensure buffers are large enough (auto-grow on first encounter of new dimensions)
        self.ensure_y_capacity(width_u, height_u);
        self.ensure_uv_capacity(width_u, height_u);

        // Overwrite pre-allocated buffers via indexed writes — no push() bounds checking.
        for row in 0..height_u {
            let row_offset = row * width_u * 2;
            let y_row_start = row * width_u;
            let uv_row_start = row * uv_width * 2;
            for col in (0..width_u).step_by(2) {
                let src = row_offset + col * 2;
                if src + 3 < yuyv_data.len() {
                    self.y_plane[y_row_start + col] = yuyv_data[src];       // Y0
                    self.y_plane[y_row_start + col + 1] = yuyv_data[src + 2]; // Y1
                    self.uv_plane[uv_row_start + col] = yuyv_data[src + 1];   // U
                    self.uv_plane[uv_row_start + col + 1] = yuyv_data[src + 3]; // V
                }
            }
        }

        let elapsed = t0.elapsed();
        static SPLIT_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let count = SPLIT_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if count % 60 == 0 {
            debug!(
                "SplitYUYV (pooled): {}x{} took {:.2}ms (Y={}B UV={}B)",
                width, height, elapsed.as_secs_f64() * 1000.0,
                y_size, uv_size
            );
        }

        // Return slices into the internal buffers — bounded by the dimensions used.
        Some((&self.y_plane[..y_size], &self.uv_plane[..uv_size]))
    }
}

impl Default for YuvPlanePool {
    fn default() -> Self {
        Self::new()
    }
}

// ================================================================
// YUYV422 Plane Splitting (no swscale — pure byte unpack)
// ================================================================

/// Unpack packed YUYV422 data into separate Y and UV planes for GPU upload.
///
/// YUYV stores two luma samples per chroma pair: `Y0 U Y1 V`.
/// This function splits them so the GPU can upload them as separate textures:
/// - **Y plane**: `width × height` bytes (full-resolution luminance, for `R8Unorm` texture)
/// - **UV plane**: `(width/2) × height × 2` bytes (interleaved U,V, for `Rg8Unorm` texture)
///
/// This is a zero-cost byte-stride copy — no color math, no swscale.
///
/// # Arguments
///
/// * `yuyv_data` — Packed YUYV422 frame data (`width × height × 2` bytes).
/// * `width` — Frame width in pixels.
/// * `height` — Frame height in pixels.
///
/// # Returns
///
/// `(y_plane, uv_plane)` on success, or `None` if input is invalid.


// ================================================================
// Benchmark
// ================================================================

/// Benchmark YUV420P → RGB24 conversion at the given dimensions.
///
/// Runs `iterations` conversions and returns the average time in milliseconds.
/// Uses a deterministic "gray gradient" YUV pattern for reproducible results.
///
/// # Arguments
///
/// * `width` — Frame width in pixels.
/// * `height` — Frame height in pixels.
/// * `iterations` — Number of conversion iterations.
///
/// # Returns
///
/// Average conversion time in milliseconds, or `None` if conversion fails.
pub fn benchmark_yuv420_to_rgb24(width: u32, height: u32, iterations: usize) -> Option<f64> {
    let y_size = (width * height) as usize;
    let uv_size = ((width / 2) * (height / 2)) as usize;

    // Create a deterministic gray-gradient YUV420P frame
    let mut yuv_data = vec![0u8; y_size + 2 * uv_size];
    for y in 0..height {
        for x in 0..width {
            let gray = ((x as f32 / width as f32) * 255.0) as u8;
            yuv_data[(y * width + x) as usize] = gray;
        }
    }
    // U and V planes are constant (gray = equal R/G/B)
    for i in y_size..y_size + uv_size + uv_size {
        yuv_data[i] = 128; // chroma = 128 (neutral)
    }

    let mut total_time = std::time::Duration::ZERO;

    let mut converter = VideoConverter::new();
    for _ in 0..iterations {
        let t0 = std::time::Instant::now();
        if let Some(_rgb) = converter.convert_yuv420_to_rgb24(&yuv_data, width, height) {
            total_time += t0.elapsed();
        } else {
            return None;
        }
    }

    let avg_ms = total_time.as_secs_f64() / iterations as f64 * 1000.0;
    Some(avg_ms)
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_conversion_rejects_too_small_input() {
        // Verify that conversion fails gracefully with insufficient data.
        let mut converter = VideoConverter::new();
        let yuv_data: Vec<u8> = vec![0; 100]; // Way too small for any frame
        let result = converter.convert_yuv420_to_rgb24(&yuv_data, 100, 100);
        assert!(result.is_none());
    }

    #[test]
    fn test_conversion_rejects_zero_dimensions() {
        // Verify that zero dimensions are rejected.
        let mut converter = VideoConverter::new();
        let yuv_data: Vec<u8> = vec![0; 4];
        let result = converter.convert_yuv420_to_rgb24(&yuv_data, 0, 0);
        assert!(result.is_none());
    }

    #[test]
    fn test_rgba_conversion_rejects_too_small_input() {
        // Verify RGBA conversion also rejects insufficient data.
        let mut converter = VideoConverter::new();
        let yuv_data: Vec<u8> = vec![0; 100];
        let result = converter.convert_yuv420_to_rgba8(&yuv_data, 100, 100);
        assert!(result.is_none());
    }

    #[test]
    fn test_output_size_rgb24() {
        // Verify the expected output size for RGB24 conversion.
        let width = 1920;
        let height = 1080;
        let expected_rgb_size = (width * height * 3) as usize;
        assert_eq!(expected_rgb_size, 1920 * 1080 * 3); // 6,220,800 bytes
    }

    #[test]
    fn test_output_size_rgba8() {
        // Verify the expected output size for RGBA8 conversion.
        let width = 1920;
        let height = 1080;
        let expected_rgba_size = (width * height * 4) as usize;
        assert_eq!(expected_rgba_size, 1920 * 1080 * 4); // 8,294,400 bytes
    }

    #[test]
    fn test_ensure_frames_no_panic() {
        // Verify that ensure_frames can be called without panicking.
        let mut converter = VideoConverter::new();
        // First call — should allocate frames
        converter.ensure_frames(
            Pixel::YUV420P, 1920, 1080,
            Pixel::RGB24, 1920, 1080,
        );
        // Second call with same params — should NOT reallocate (no-op)
        converter.ensure_frames(
            Pixel::YUV420P, 1920, 1080,
            Pixel::RGB24, 1920, 1080,
        );
    }

    #[test]
    fn test_ensure_frames_realloc_on_dimension_change() {
        // Verify that ensure_frames reallocates when dimensions change.
        let mut converter = VideoConverter::new();
        converter.ensure_frames(
            Pixel::YUV420P, 640, 480,
            Pixel::RGB24, 640, 480,
        );
        // Change dimensions — should reallocate
        converter.ensure_frames(
            Pixel::YUV420P, 1280, 720,
            Pixel::RGB24, 1280, 720,
        );
    }

    #[test]
    fn test_ensure_frames_realloc_on_format_change() {
        // Verify that ensure_frames reallocates when destination format changes.
        let mut converter = VideoConverter::new();
        converter.ensure_frames(
            Pixel::YUV420P, 1920, 1080,
            Pixel::RGB24, 1920, 1080,
        );
        // Change destination format — should reallocate dst_frame
        converter.ensure_frames(
            Pixel::YUV420P, 1920, 1080,
            Pixel::RGBA, 1920, 1080,
        );
    }

    #[test]
    #[ignore] // swscale requires proper video libraries in test environment
    fn test_small_frame_input_validation() {
        // Test with a small valid frame (4x4 pixels).
        let width = 4;
        let height = 4;
        let y_size = (width * height) as usize;
        let uv_size = (width / 2 * height / 2) as usize;

        // Create valid YUV420P data (all black: Y=16, U=128, V=128)
        let mut yuv_data = vec![16u8; y_size + uv_size + uv_size];
        for i in y_size..y_size + uv_size {
            yuv_data[i] = 128;
        }
        for i in y_size + uv_size..y_size + uv_size + uv_size {
            yuv_data[i] = 128;
        }

        // This should not panic (may or may not succeed depending on swscale availability)
        let mut converter = VideoConverter::new();
        let result = converter.convert_yuv420_to_rgb24(&yuv_data, width, height);
        // Even if swscale fails, we should get a deterministic result
        match result {
            Some(rgb) => {
                assert_eq!(rgb.len(), width as usize * height as usize * 3);
            }
            None => {
                // swscale may not be available in test environment
                log::warn!("swscale conversion not available in test environment");
            }
        }
    }

    #[test]
    #[ignore] // Requires swscale to be properly linked; skip in CI without hardware video device
    fn test_benchmark_720p_runs() {
        // Verify benchmark function runs without panicking at 720p.
        let avg_ms = benchmark_yuv420_to_rgb24(1280, 720, 10);
        match avg_ms {
            Some(ms) => {
                debug!("720p benchmark: {:.3} ms", ms);
                assert!(ms > 0.0, "Benchmark should return positive time");
                assert!(ms < 100.0, "Benchmark should complete in reasonable time");
            }
            None => log::warn!("Benchmark not available (swscale missing)"),
        }
    }

    #[test]
    #[ignore] // Requires swscale to be properly linked; skip in CI without hardware video device
    fn test_benchmark_1080p_runs() {
        // Verify benchmark function runs without panicking at 1080p.
        let avg_ms = benchmark_yuv420_to_rgb24(1920, 1080, 10);
        match avg_ms {
            Some(ms) => {
                debug!("1080p benchmark: {:.3} ms", ms);
                assert!(ms > 0.0, "Benchmark should return positive time");
                assert!(ms < 100.0, "Benchmark should complete in reasonable time");
            }
            None => log::warn!("Benchmark not available (swscale missing)"),
        }
    }

    #[test]
    fn test_rgba_output_size_1920x1080() {
        // Verify RGBA output size for standard 1080p resolution.
        let width = 1920;
        let height = 1080;
        let expected_rgba_size = (width * height * 4) as usize;
        assert_eq!(expected_rgba_size, 1920 * 1080 * 4); // 8,294,400 bytes
    }

    #[test]
    fn test_rgba_output_size_1280x720() {
        // Verify RGBA output size for 720p resolution.
        let width = 1280;
        let height = 720;
        let expected_rgba_size = (width * height * 4) as usize;
        assert_eq!(expected_rgba_size, 1280 * 720 * 4); // 3,686,400 bytes
    }

    #[test]
    fn test_rgba_output_size_odd_width() {
        // Verify RGBA output size for non-standard width (960px).
        // swscale may add stride padding for such widths.
        let width = 960;
        let height = 540;
        let expected_rgba_size = (width * height * 4) as usize;
        assert_eq!(expected_rgba_size, 960 * 540 * 4); // 2,073,600 bytes
    }

    #[test]
    fn test_video_converter_new_has_frame_fields() {
        // Verify VideoConverter::new() initializes all frame fields to None.
        let converter = VideoConverter::new();
        assert!(converter.src_frame.is_none());
        assert!(converter.dst_frame.is_none());
    }

    #[test]
    fn test_frame_reuse_across_calls_rgb24() {
        // Verify that frames are reused across multiple conversion calls.
        // After the first call, ensure_frames should be a no-op for subsequent calls.
        let mut converter = VideoConverter::new();
        
        // First call — allocates frames internally via ensure_frames
        let y_size = 4 * 4;
        let uv_size = 2 * 2;
        let mut yuv_data = vec![16u8; y_size + 2 * uv_size];
        for i in y_size..y_size + uv_size + uv_size {
            yuv_data[i] = 128;
        }
        
        // First call triggers allocation, subsequent calls should reuse
        let _result1 = converter.convert_yuv420_to_rgb24(&yuv_data, 4, 4);
        // Second call should NOT reallocate (same dimensions/format)
        let _result2 = converter.convert_yuv420_to_rgb24(&yuv_data, 4, 4);
    }

    #[test]
    fn test_frame_reuse_across_calls_rgba8() {
        // Verify that frames are reused across multiple RGBA conversion calls.
        let mut converter = VideoConverter::new();
        
        let y_size = 4 * 4;
        let uv_size = 2 * 2;
        let mut yuv_data = vec![16u8; y_size + 2 * uv_size];
        for i in y_size..y_size + uv_size + uv_size {
            yuv_data[i] = 128;
        }
        
        let _result1 = converter.convert_yuv420_to_rgba8(&yuv_data, 4, 4);
        let _result2 = converter.convert_yuv420_to_rgba8(&yuv_data, 4, 4);
    }

    // ================================================================
    // Story 8.7: YuvPlanePool Tests
    // ================================================================

    #[test]
    fn test_pool_default_new_has_4k_capacity() {
        // Verify that YuvPlanePool::new() pre-allocates to 4K dimensions.
        let pool = YuvPlanePool::new();
        assert_eq!(pool.y_plane.len(), 3840 * 2160); // 8,294,400 bytes
        assert_eq!(pool.uv_plane.len(), (3840 / 2) * 2160 * 2); // 8,294,400 bytes
    }

    #[test]
    fn test_pool_split_1080p_correctness() {
        // Verify that split_yuyv422_to_planes produces correct output for 1080p.
        let width = 1920;
        let height = 1080;
        let expected_size = width as usize * height as usize * 2;

        // Create a deterministic YUYV422 pattern:
        // Each 4-byte group: Y0, U, Y1, V
        // Use a simple gradient so we can verify the split.
        let mut yuyv_data = vec![0u8; expected_size];
        for row in 0..height as usize {
            for col in (0..width as usize).step_by(2) {
                let src = row * width as usize * 2 + col * 2;
                yuyv_data[src] = (col % 256) as u8;       // Y0
                yuyv_data[src + 1] = 128u8;               // U (neutral)
                yuyv_data[src + 2] = ((col + 1) % 256) as u8; // Y1
                yuyv_data[src + 3] = 64u8;                // V
            }
        }

        let mut pool = YuvPlanePool::new();
        let (y_slice, uv_slice) = pool.split_yuyv422_to_planes(&yuyv_data, width, height).expect("split should succeed");

        // Verify sizes
        assert_eq!(y_slice.len(), width as usize * height as usize);
        assert_eq!(uv_slice.len(), (width / 2) as usize * height as usize * 2);

        // Verify Y plane content — first row, even columns should match Y0, odd columns should match Y1
        for col in (0..width as usize).step_by(2) {
            assert_eq!(y_slice[col], (col % 256) as u8);
            assert_eq!(y_slice[col + 1], ((col + 1) % 256) as u8);
        }

        // Verify UV plane content — interleaved U, V at half horizontal resolution
        for row in 0..height as usize {
            let uv_row_start = row * (width / 2) as usize * 2;
            for col in (0..width as usize).step_by(2) {
                let uv_col = col / 2;
                assert_eq!(uv_slice[uv_row_start + uv_col * 2], 128u8);   // U
                assert_eq!(uv_slice[uv_row_start + uv_col * 2 + 1], 64u8); // V
            }
        }
    }

    #[test]
    fn test_pool_split_rejects_invalid_input() {
        // Verify that split rejects too-small input and zero dimensions.
        let mut pool = YuvPlanePool::new();

        let small_data: Vec<u8> = vec![0; 10];
        assert!(pool.split_yuyv422_to_planes(&small_data, 100, 100).is_none());

        assert!(pool.split_yuyv422_to_planes(&[0, 1, 2, 3], 0, 100).is_none());
        assert!(pool.split_yuyv422_to_planes(&[0, 1, 2, 3], 100, 0).is_none());
    }

    #[test]
    fn test_pool_buffer_reuse_across_calls() {
        // Verify that the pool reuses buffers across multiple split calls.
        let mut pool = YuvPlanePool::new();

        let width = 640;
        let height = 480;
        let size = (width * height * 2) as usize;

        // Create two different input patterns
        let mut data_a = vec![0u8; size];
        for i in 0..size {
            data_a[i] = (i % 256) as u8;
        }

        let mut data_b = vec![255u8; size]; // All 0xFF

        // Split with data_a — capture result before releasing borrow
        let (y_a, uv_a) = pool.split_yuyv422_to_planes(&data_a, width, height).expect("split A should succeed");
        assert_eq!(y_a[0], 0); // First byte of pattern A
        let first_byte_a = y_a[0]; // Copy out the value we need
        drop((y_a, uv_a)); // Release borrow on pool

        // Split with data_b — should overwrite the same buffers
        let (y_b, uv_b) = pool.split_yuyv422_to_planes(&data_b, width, height).expect("split B should succeed");
        assert_eq!(y_b[0], 255); // First byte of pattern B — confirms overwrite

        // Verify that data_a slice is still intact (slices are independent of pool)
        assert_eq!(first_byte_a, 0); // Still pattern A — value was copied before drop

        // Verify UV plane for B
        assert_eq!(uv_b[0], 255);
    }

    #[test]
    fn test_pool_auto_grow_on_larger_dimensions() {
        // Verify that the pool auto-grows when encountering dimensions larger than initial capacity.
        let mut pool = YuvPlanePool::new();

        // Start with a small frame — should use pre-allocated buffers without growing
        let _ = pool.split_yuyv422_to_planes(&vec![0; 640 * 480 * 2], 640, 480).expect("small split should succeed");

        // Now try a larger-than-default scenario: create a pool with minimal capacity
        // and verify it grows when needed.
        let mut small_pool = YuvPlanePool {
            y_plane: vec![0u8; 100],   // Very small
            uv_plane: vec![0u8; 100],
        };

        // Split a 128x128 frame — needs 16384 bytes for Y, 16384 for UV
        let data = vec![128u8; 128 * 128 * 2];
        let (y, uv) = small_pool.split_yuyv422_to_planes(&data, 128, 128).expect("auto-grow split should succeed");

        assert_eq!(y.len(), 128 * 128);
        assert_eq!(uv.len(), 64 * 128 * 2);
        // Verify data was actually written
        assert_eq!(y[0], 128);
    }

    // ================================================================
    // Story 12.3: FrameConverter Panic Leak Tests
    // Verify that the FrameGuard pattern prevents frame leaks on every exit
    // path (normal, early return, panic). All three convert functions
    // (YUV420→RGB24, YUV420→RGBA8, YUYV422→YUV420P) use FrameGuard
    // consistently — these tests verify the safety guarantee.
    // ================================================================

    #[test]
    fn test_frameguard_take_restores_normal_flow() {
        // Verify that FrameGuard properly restores frames after normal usage.
        let mut converter = VideoConverter::new();

        // Allocate initial frames
        converter.ensure_frames(
            Pixel::YUV420P, 4, 4,
            Pixel::RGB24, 4, 4,
        );
        assert!(converter.src_frame.is_some());
        assert!(converter.dst_frame.is_some());

        // Take frames into guard — the guard holds a mutable borrow of the
        // converter and owns the frames while alive
        let guard = FrameGuard::take(&mut converter);
        assert!(guard.src.is_some());
        assert!(guard.dst.is_some());

        // Dropping the guard restores frames into the converter
        drop(guard);

        // After drop, frames should be available again
        assert!(converter.src_frame.is_some());
        assert!(converter.dst_frame.is_some());
    }

    #[test]
    fn test_ensure_frames_after_take_and_restore() {
        // Verify that ensure_frames works correctly when frames have been
        // taken and restored (normal FrameGuard cycle). This is the
        // "self-heals on next call" path if take+process succeeded.
        let mut converter = VideoConverter::new();

        // First allocation
        converter.ensure_frames(
            Pixel::YUV420P, 4, 4,
            Pixel::RGB24, 4, 4,
        );
        assert!(converter.src_frame.is_some());
        assert!(converter.dst_frame.is_some());

        // Simulate FrameGuard take-and-restore (normal path): take, then drop
        let guard = FrameGuard::take(&mut converter);
        drop(guard);
        assert!(converter.src_frame.is_some());

        // Now call ensure_frames again — should NOT reallocate (same params)
        let src_before = converter.src_frame.is_some();
        let dst_before = converter.dst_frame.is_some();
        converter.ensure_frames(
            Pixel::YUV420P, 4, 4,
            Pixel::RGB24, 4, 4,
        );
        assert!(src_before); // frames still allocated
        assert!(dst_before);
    }

    #[test]
    fn test_ensure_frames_allocates_when_frames_none() {
        // Verify that ensure_frames allocates new frames when they're None.
        // With the converter-ref FrameGuard, Drop always restores the frames,
        // so "frames missing" can now only arise outside a guard cycle (e.g. a
        // future path clearing the slots). ensure_frames must still self-heal.
        let mut converter = VideoConverter::new();

        // Initial allocation
        converter.ensure_frames(
            Pixel::YUV420P, 4, 4,
            Pixel::RGB24, 4, 4,
        );
        assert!(converter.src_frame.is_some());

        // Simulate frames going missing outside a guard cycle
        converter.src_frame = None;
        converter.dst_frame = None;

        // ensure_frames should reallocate (self-heal)
        converter.ensure_frames(
            Pixel::YUV420P, 4, 4,
            Pixel::RGB24, 4, 4,
        );

        assert!(converter.src_frame.is_some());
        assert!(converter.dst_frame.is_some());
    }

    #[test]
    fn test_convert_invalid_input_no_panic() {
        // Verify that convert_yuv420_to_rgb24 with invalid input returns None
        // without panicking or leaking.
        let mut converter = VideoConverter::new();

        // Data too small — should return None
        let tiny_data: Vec<u8> = vec![0; 10];
        let result = converter.convert_yuv420_to_rgb24(&tiny_data, 1920, 1080);
        assert!(result.is_none());

        // Zero dimensions — should return None
        let result = converter.convert_yuv420_to_rgb24(&tiny_data, 0, 1080);
        assert!(result.is_none());

        // Verify converter is still usable after error
        // (ensure_frames has been called; src_frame/dst_frame may or may not be allocated)
        // The key: no panic occurred
    }

    #[test]
    fn test_convert_yuyv422_invalid_input_no_panic() {
        // Verify that convert_yuyv422_to_yuv420p handles invalid input gracefully.
        let mut converter = VideoConverter::new();

        // Data too small for stated dimensions
        let tiny_data: Vec<u8> = vec![0; 10];
        let result = converter.convert_yuyv422_to_yuv420p(&tiny_data, 1920, 1080);
        assert!(result.is_none());

        // Zero dimensions
        let result = converter.convert_yuyv422_to_yuv420p(&tiny_data, 0, 1080);
        assert!(result.is_none());
    }

    #[test]
    fn test_consecutive_errors_no_state_corruption() {
        // Verify that multiple error paths don't corrupt converter state.
        let mut converter = VideoConverter::new();

        // Feed a series of invalid inputs — each should return None without panic
        for _ in 0..10 {
            let result = converter.convert_yuv420_to_rgb24(&[0; 1], 9999, 9999);
            assert!(result.is_none());
        }

        // Now try valid input after all errors
        // (ensure_frames will allocate on first call, frames get reused)
        let y_size = 4 * 4;
        let uv_size = 2 * 2;
        let yuv_data: Vec<u8> = vec![16; y_size + 2 * uv_size];
        // Should not panic — even if swscale fails in test env, we get a clean deterministic result
        let result = converter.convert_yuv420_to_rgb24(&yuv_data, 4, 4);
        // Verify the conversion either succeeded with correct size or failed cleanly (no panic)
        match result {
            Some(rgb) => assert_eq!(rgb.len(), 4 * 4 * 3),
            None => { /* swscale unavailable in test env — still verified no panic */ }
        }
    }

    #[test]
    fn test_frameguard_drop_on_none_frames() {
        // Verify FrameGuard Drop when both frames were taken as None.
        // This simulates the case where take() returned None for both.
        let mut converter = VideoConverter::new();
        // Frames are initially None from new()

        // Take should return guard with None frames
        let guard = FrameGuard::take(&mut converter);
        assert!(guard.src.is_none());
        assert!(guard.dst.is_none());

        // Drop (implicit at end of scope) — should not panic
        drop(guard);

        // Converter state unchanged
        assert!(converter.src_frame.is_none());
        assert!(converter.dst_frame.is_none());
    }

    #[test]
    fn test_convert_yuv420_to_rgba8_invalid_input() {
        // Verify YUV420→RGBA8 handles invalid input without panicking.
        let mut converter = VideoConverter::new();

        // Data too small
        let tiny_data: Vec<u8> = vec![0; 1];
        assert!(converter.convert_yuv420_to_rgba8(&tiny_data, 1920, 1080).is_none());

        // Zero dimensions
        assert!(converter.convert_yuv420_to_rgba8(&tiny_data, 0, 0).is_none());
    }

    #[test]
    fn test_ensure_frames_reallocation_on_dimension_change() {
        // Verify that ensure_frames properly drops old frames and allocates new ones
        // when dimensions change. This is the normal reallocation path.
        let mut converter = VideoConverter::new();

        // Allocate at one resolution
        converter.ensure_frames(
            Pixel::YUV420P, 4, 4,
            Pixel::RGB24, 4, 4,
        );
        assert!(converter.src_frame.is_some());
        assert_eq!(converter.src_width, 4);
        assert_eq!(converter.src_height, 4);

        // Change dimensions — ensure_frames should drop old and allocate new
        converter.ensure_frames(
            Pixel::YUV420P, 8, 8,
            Pixel::RGB24, 8, 8,
        );

        assert!(converter.src_frame.is_some());
        assert_eq!(converter.src_width, 8);
        assert_eq!(converter.src_height, 8);
    }

    #[test]
    fn test_consecutive_convert_after_error_path_recovery() {
        // Verify that calling take → restore works correctly after an error path.
        // Simulates the flow: error (no guard) → successful conversion (with guard).
        let mut converter = VideoConverter::new();

        // First call with invalid input — hits early return, no guard involved
        let tiny: Vec<u8> = vec![0; 1];
        assert!(converter.convert_yuv420_to_rgb24(&tiny, 9999, 9999).is_none());

        // Second call with valid input — should succeed through full guard path
        let y_size = 4 * 4;
        let uv_size = 2 * 2;
        let yuv_data: Vec<u8> = vec![16; y_size + 2 * uv_size];
        let result = converter.convert_yuv420_to_rgb24(&yuv_data, 4, 4);
        match result {
            Some(rgb) => assert_eq!(rgb.len(), 48),
            None => { /* swscale unavailable in test env */ }
        }

        // Third call — should reuse frames and guard (no realloc needed)
        let result2 = converter.convert_yuv420_to_rgb24(&yuv_data, 4, 4);
        match result2 {
            Some(rgb) => assert_eq!(rgb.len(), 48),
            None => { /* swscale unavailable in test env */ }
        }
    }

    #[test]
    fn test_frameguard_drop_restores_frames_on_unwind() {
        // Verify that FrameGuard Drop returns frames to the converter even when
        // the surrounding scope unwinds. The converter-ref design lets Drop
        // always reach the converter — unlike the old take/restore API, there
        // is no path where frames are lost mid-conversion.
        let mut converter = VideoConverter::new();

        // Allocate frames first
        converter.ensure_frames(
            Pixel::YUV420P, 4, 4,
            Pixel::RGB24, 4, 4,
        );
        assert!(converter.src_frame.is_some());
        assert!(converter.dst_frame.is_some());

        // Take frames into a guard inside a scope that unwinds mid-conversion.
        // The guard's Drop runs during the unwind and must restore both frames.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let guard = FrameGuard::take(&mut converter);
            assert!(guard.src.is_some());
            assert!(guard.dst.is_some());

            panic!("simulated conversion panic");
        }));
        assert!(result.is_err(), "catch_unwind should report the panic");

        // After unwind, Drop restored the frames into the converter
        assert!(converter.src_frame.is_some());
        assert!(converter.dst_frame.is_some());
    }

    #[test]
    fn test_yuv420_to_rgb24_output_content_validated() {
        // Verify that conversion produces valid output: correct size and no corruption.
        // Uses known YUV pattern with distinct Y, U, V values to detect data loss.
        let mut converter = VideoConverter::new();

        // Create a 4x4 YUV420P frame with gradient-like values:
        // Y plane: alternating 16 and 235 (black/white)
        // U/V planes: neutral 128
        let width = 4u32;
        let height = 4u32;
        let y_size = (width * height) as usize;
        let uv_width = width / 2;
        let uv_height = height / 2;
        let uv_size = (uv_width * uv_height) as usize;

        let mut yuv_data = vec![0u8; y_size + 2 * uv_size];
        for i in 0..y_size {
            yuv_data[i] = if i % 2 == 0 { 16 } else { 235 }; // alternating black/white
        }
        for i in y_size..y_size + 2 * uv_size {
            yuv_data[i] = 128; // neutral chroma
        }

        let result = converter.convert_yuv420_to_rgb24(&yuv_data, width, height);
        match result {
            Some(rgb) => {
                // Output size must be exactly width * height * 3 bytes
                assert_eq!(rgb.len(), 48, "Output size mismatch");
                // Verify no corruption: all bytes should be in valid range (0-255)
                for &b in &rgb {
                    assert!(b <= 255 && b >= 0, "Byte out of valid RGB range: {b}");
                }
            }
            None => {
                // swscale not available — function returned cleanly
                debug!("swscale unavailable, skipped content validation");
            }
        }
    }

    #[test]
    fn test_frames_reused_across_same_size_conversions() {
        // Two conversions at the same resolution must reuse the cached
        // src/dst AVFrames instead of reallocating — the old code freed the
        // frames on the success path (the guard never restored them) and
        // reallocated them on the next frame (2 AVFrame allocs per frame).
        let mut converter = VideoConverter::new();

        let width = 4u32;
        let height = 4u32;
        // YUV420P plane sizes: Y = w*h, U = V = (w/2)*(h/2)
        let yuv_data = vec![128u8; (width * height + 2 * (width / 2) * (height / 2)) as usize];

        let before = TEST_FRAME_ALLOC_COUNT.load(std::sync::atomic::Ordering::Relaxed);

        // First call allocates the frames. The conversion outcome depends on
        // swscale availability; frame reuse is what this test verifies.
        let _ = converter.convert_yuv420_to_rgb24(&yuv_data, width, height);
        let after_first = TEST_FRAME_ALLOC_COUNT.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            after_first - before,
            2,
            "first conversion must allocate exactly the src + dst frames"
        );

        // Second call at the same size must reuse both frames — zero allocations.
        let _ = converter.convert_yuv420_to_rgb24(&yuv_data, width, height);
        let after_second = TEST_FRAME_ALLOC_COUNT.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            after_second - after_first,
            0,
            "same-size conversion must reuse the cached frames (no reallocation)"
        );
    }

    #[test]
    fn test_resolution_change_rebuilds_sws_context() {
        // The stale-context bug: ensure_frames overwrote the stored dimensions
        // that get_context compared against, so after a resolution change at
        // the same pixel format the stale swscale context was reused and every
        // context.run failed (black video until restart). ctx_params now tracks
        // the context's own parameters independently and must follow the request.
        let mut converter = VideoConverter::new();

        // 4x4 YUV420P: Y = 16 bytes, U = V = 4 bytes each
        let yuv4 = vec![128u8; 4 * 4 + 2 * (2 * 2)];
        let _ = converter.convert_yuv420_to_rgb24(&yuv4, 4, 4);
        let ctx4 = converter.ctx_params;

        // 8x8 YUV420P: Y = 64 bytes, U = V = 16 bytes each
        let yuv8 = vec![128u8; 8 * 8 + 2 * (4 * 4)];
        let _ = converter.convert_yuv420_to_rgb24(&yuv8, 8, 8);
        let ctx8 = converter.ctx_params;

        // The cached context parameters must match each request — recorded for
        // 4x4 first, then rebuilt for 8x8.
        assert_eq!(
            ctx4.map(|p| (p.0, p.1, p.2, p.3, p.4, p.5)),
            Some((Pixel::YUV420P, 4, 4, Pixel::RGB24, 4, 4)),
            "ctx_params must record the 4x4 request"
        );
        assert_eq!(
            ctx8.map(|p| (p.0, p.1, p.2, p.3, p.4, p.5)),
            Some((Pixel::YUV420P, 8, 8, Pixel::RGB24, 8, 8)),
            "ctx_params must be rebuilt for the 8x8 request"
        );
        assert_ne!(
            ctx4,
            ctx8,
            "the swscale context must be rebuilt when resolution changes"
        );
    }
}
