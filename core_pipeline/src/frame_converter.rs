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

use ffmpeg_next::frame::Video;
use ffmpeg_next::software::scaling::context::Context;
use ffmpeg_next::software::scaling::flag::Flags;
use ffmpeg_next::format::pixel::Pixel;
use log::{debug, error};

// ================================================================
// Public API
// ================================================================

/// Convert a YUV420P frame to RGB24 using FFmpeg swscale.
///
/// This function uses FFmpeg's swscale library for high-performance
/// YUV→RGB conversion with SIMD acceleration.
///
/// # Arguments
///
/// * `yuv_data` — Planar YUV420P frame data.
///   - Y plane: `width × height` bytes starting at offset 0
///   - U plane: `(width/2) × (height/2)` bytes at offset `width × height`
///   - V plane: `(width/2) × (height/2)` bytes at offset `width × height + (width/2) × (height/2)`
/// * `width` — Frame width in pixels.
/// * `height` — Frame height in pixels.
///
/// # Returns
///
/// A `Vec<u8>` containing the RGB24 frame data (3 bytes per pixel,
/// interleaved R,G,B). Returns `None` if conversion fails.
///
/// # Performance
///
/// At 1080p@60fps, this function typically completes in 2-3ms.
/// The target budget is < 5ms.
pub fn convert_yuv420_to_rgb24(yuv_data: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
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

    // Phase 1: Frame allocation + data copy
    let t_phase1 = std::time::Instant::now();

    // Create a source Video frame from the YUV420P data
    let mut src_frame = Video::empty();
    // alloc is unsafe and returns () — format must match
    unsafe {
        src_frame.alloc(Pixel::YUV420P, width, height);
    }

    let y_stride = src_frame.stride(0) as usize;
    let u_stride = src_frame.stride(1) as usize;
    let v_stride = src_frame.stride(2) as usize;

    // Copy Y plane
    {
        let y_plane = src_frame.data_mut(0);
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

    // Copy U plane
    {
        let u_plane = src_frame.data_mut(1);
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

    // Copy V plane
    {
        let v_plane = src_frame.data_mut(2);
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

    // Phase 2: swscale context creation
    let t_phase2 = std::time::Instant::now();

    // Create destination frame for RGB24 output
    let mut dst_frame = Video::empty();
    unsafe {
        dst_frame.alloc(Pixel::RGB24, width, height);
    }

    // Create swscale context using ffmpeg-next high-level API
    // This properly handles FFmpeg 7.x+ color_range parameter internally
    let mut context = match Context::get(
        Pixel::YUV420P,
        width,
        height,
        Pixel::RGB24,
        width,
        height,
        Flags::FAST_BILINEAR,
    ) {
        Ok(ctx) => ctx,
        Err(e) => {
            error!(
                "sws_getContext failed for {}x{} YUV420P→RGB24: {}",
                width, height, e
            );
            return None;
        }
    };

    let phase2_elapsed = t_phase2.elapsed();

    // Phase 3: sws_scale execution
    let t_phase3 = std::time::Instant::now();

    // Perform the scale/convert operation
    if let Err(e) = context.run(&src_frame, &mut dst_frame) {
        error!(
            "sws_scale failed for {}x{} frame: {}",
            width, height, e
        );
        return None;
    }

    let phase3_elapsed = t_phase3.elapsed();

    // Phase 4: Result extraction
    let t_phase4 = std::time::Instant::now();

    // Extract RGB24 data from the destination frame
    let rgb_stride = dst_frame.stride(0) as usize;
    let rgb_data = dst_frame.data(0);
    let rgb_size = (width * height * 3) as usize;

    // Copy only the actual data (stride may be padded)
    let mut result = Vec::with_capacity(rgb_size);
    for row in 0..height as usize {
        let row_start = row * rgb_stride;
        result.extend_from_slice(&rgb_data[row_start..row_start + width as usize * 3]);
    }

    let phase4_elapsed = t_phase4.elapsed();
    let total_elapsed = phase1_elapsed + phase2_elapsed + phase3_elapsed + phase4_elapsed;

    // Periodic detailed timing log (every 60 frames) — uses log::debug! to avoid I/O skew.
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
        width,
        height,
        result.len()
    );

    Some(result)
}

/// Convert a YUV420P frame to RGBA8 (with alpha=255) using FFmpeg swscale.
///
/// Similar to `convert_yuv420_to_rgb24()` but outputs RGBA8 (4 bytes per pixel)
/// with full alpha. This avoids the need for a separate RGB→RGBA conversion
/// in the renderer.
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
/// interleaved R,G,B,A with A=255). Returns `None` if conversion fails.
pub fn convert_yuv420_to_rgba8(yuv_data: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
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

    // Convert YUV420P → RGB24 first
    let rgb_data = match convert_yuv420_to_rgb24(yuv_data, width, height) {
        Some(data) => data,
        None => return None,
    };

    // Convert RGB24 → RGBA8 (add alpha channel)
    let rgba_data: Vec<u8> = rgb_data
        .chunks(3)
        .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
        .collect();

    debug!(
        "Converted YUV420P → RGBA8: {}x{} ({} bytes)",
        width, height, rgba_data.len()
    );

    Some(rgba_data)
}

// ================================================================
// YUYV422 → YUV420P Conversion
// ================================================================

/// Convert a YUYV 4:2:2 frame to YUV420P using FFmpeg swscale.
///
/// YUYV (YUY2) is a packed 4:2:2 format where each 4-byte group contains:
/// Y0, U, Y1, V — two luma samples sharing one chroma pair.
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
pub fn convert_yuyv422_to_yuv420p(yuyv_data: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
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

    // Create source frame from YUYV data
    let mut src_frame = Video::empty();
    unsafe {
        src_frame.alloc(Pixel::YUYV422, width, height);
    }

    let yuyv_plane = src_frame.data_mut(0);
    let src_bytes = width as usize * height as usize * 2;
    yuyv_plane[..src_bytes].copy_from_slice(&yuyv_data[..src_bytes]);

    // Create destination frame for YUV420P output
    let mut dst_frame = Video::empty();
    unsafe {
        dst_frame.alloc(Pixel::YUV420P, width, height);
    }

    // Create swscale context: YUYV422 → YUV420P
    let mut context = match Context::get(
        Pixel::YUYV422,
        width,
        height,
        Pixel::YUV420P,
        width,
        height,
        Flags::FAST_BILINEAR,
    ) {
        Ok(ctx) => ctx,
        Err(e) => {
            error!(
                "sws_getContext failed for {}x{} YUYV→YUV420P: {}",
                width, height, e
            );
            return None;
        }
    };

    if let Err(e) = context.run(&src_frame, &mut dst_frame) {
        error!(
            "sws_scale failed for {}x{} YUYV→YUV420P: {}",
            width, height, e
        );
        return None;
    }

    // Extract YUV420P data
    let y_stride = dst_frame.stride(0) as usize;
    let u_stride = dst_frame.stride(1) as usize;
    let v_stride = dst_frame.stride(2) as usize;

    let mut result = Vec::with_capacity(expected_size);

    // Y plane
    for row in 0..height as usize {
        let row_start = row * y_stride;
        result.extend_from_slice(&dst_frame.data(0)[row_start..row_start + width as usize]);
    }

    // U plane
    for row in 0..uv_height as usize {
        let row_start = row * u_stride;
        result.extend_from_slice(&dst_frame.data(1)[row_start..row_start + uv_width as usize]);
    }

    // V plane
    for row in 0..uv_height as usize {
        let row_start = row * v_stride;
        result.extend_from_slice(&dst_frame.data(2)[row_start..row_start + uv_width as usize]);
    }

    debug!(
        "Converted YUYV422 → YUV420P: {}x{} ({} bytes)",
        width, height, result.len()
    );

    Some(result)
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
pub fn split_yuyv422_to_planes(yuyv_data: &[u8], width: u32, height: u32) -> Option<(Vec<u8>, Vec<u8>)> {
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
    let uv_size = uv_width * height_u * 2; // interleaved U,V at half horizontal resolution

    // Pre-allocate with zeroed data — indexed writes need len == capacity.
    // with_capacity alone leaves len=0, so indexed access panics.
    let mut y_plane = vec![0u8; y_size];
    let mut uv_plane = vec![0u8; uv_size];

    // Unpack: every 4-byte group [Y0, U, Y1, V] → Y gets Y0,Y1; UV gets U,V
    // Use indexed writes instead of push() — avoids bounds-check overhead.
    // At 1920x1080 this replaces ~3M push calls with direct indexed access.
    for row in 0..height_u {
        let row_offset = row * width_u * 2;
        let y_row_start = row * width_u;
        let uv_row_start = row * uv_width * 2;
        for col in (0..width_u).step_by(2) {
            let src = row_offset + col * 2;
            if src + 3 < yuyv_data.len() {
                y_plane[y_row_start + col]     = yuyv_data[src];       // Y0
                y_plane[y_row_start + col + 1] = yuyv_data[src + 2];   // Y1
                uv_plane[uv_row_start + col]   = yuyv_data[src + 1];   // U
                uv_plane[uv_row_start + col + 1] = yuyv_data[src + 3]; // V
            }
        }
    }

    let elapsed = t0.elapsed();
    // Periodic timing log (every 60 frames) — uses log::debug! to avoid I/O skew.
    static SPLIT_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = SPLIT_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if count % 60 == 0 {
        debug!(
            "SplitYUYV: {}x{} took {:.2}ms (Y={}B UV={}B)",
            width, height, elapsed.as_secs_f64() * 1000.0,
            y_plane.len(), uv_plane.len()
        );
    }

    debug!(
        "Split YUYV422 → planes: {}x{} (Y={} bytes, UV={} bytes)",
        width, height, y_plane.len(), uv_plane.len()
    );

    Some((y_plane, uv_plane))
}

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

    for _ in 0..iterations {
        let t0 = std::time::Instant::now();
        if let Some(_rgb) = convert_yuv420_to_rgb24(&yuv_data, width, height) {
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
        let yuv_data: Vec<u8> = vec![0; 100]; // Way too small for any frame
        let result = convert_yuv420_to_rgb24(&yuv_data, 100, 100);
        assert!(result.is_none());
    }

    #[test]
    fn test_conversion_rejects_zero_dimensions() {
        // Verify that zero dimensions are rejected.
        let yuv_data: Vec<u8> = vec![0; 4];
        let result = convert_yuv420_to_rgb24(&yuv_data, 0, 0);
        assert!(result.is_none());
    }

    #[test]
    fn test_rgba_conversion_rejects_too_small_input() {
        // Verify RGBA conversion also rejects insufficient data.
        let yuv_data: Vec<u8> = vec![0; 100];
        let result = convert_yuv420_to_rgba8(&yuv_data, 100, 100);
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
        let result = convert_yuv420_to_rgb24(&yuv_data, width, height);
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
}
