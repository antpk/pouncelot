use ffmpeg_next as ffmpeg;
use crate::{CaptureError, VideoCaptureProvider, buffer_pool::FramePool};
use pouncelot_types::PoolBuffer;

/// Synthetic YUV420P frame source for benchmarking without hardware.
///
/// Generates deterministic gray-gradient frames with controllable timing,
/// suitable for end-to-end pipeline latency measurement via `POUNCELOT_MOCK=1`.
pub struct MockCaptureSource {
    fps: u32,
    frame_count: u64,
    width: u32,
    height: u32,
}

/// Error type for mock capture operations.
#[derive(Debug)]
pub enum MockCaptureError {
    /// Frame generation failed due to invalid dimensions.
    InvalidDimensions(String),
}

impl std::fmt::Display for MockCaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MockCaptureError::InvalidDimensions(msg) => write!(f, "Invalid dimensions: {msg}"),
        }
    }
}

impl std::error::Error for MockCaptureError {}

impl MockCaptureSource {
    /// Create a new mock capture source with the given FPS and resolution.
    pub fn new(fps: u32, width: u32, height: u32) -> Self {
        Self { fps, frame_count: 0, width, height }
    }

    /// Generate a single synthetic YUV420P frame with deterministic content.
    ///
    /// The Y plane contains a horizontal gradient that shifts each frame,
    /// and both chroma (U/V) planes are neutral gray (128).
    pub fn next_frame(&mut self) -> Result<Vec<u8>, MockCaptureError> {
        if self.width == 0 || self.height == 0 {
            return Err(MockCaptureError::InvalidDimensions(
                format!("width={} height={}", self.width, self.height),
            ));
        }

        let y_size = (self.width * self.height) as usize;
        let uv_width = self.width / 2;
        let uv_height = self.height / 2;
        let uv_size = (uv_width * uv_height) as usize;
        let mut data = vec![0u8; y_size + 2 * uv_size];

        // Y plane: gray gradient that shifts each frame for visual differentiation
        let shift = (self.frame_count % 256) as u8;
        for y in 0..self.height {
            for x in 0..self.width {
                data[(y * self.width + x) as usize] = ((x as u32 + shift as u32) % 256) as u8;
            }
        }

        // Chroma planes: constant neutral gray (128)
        let chroma_start = y_size;
        for i in chroma_start..chroma_start + uv_size {
            data[i] = 128;
        }
        for i in chroma_start + uv_size..chroma_start + 2 * uv_size {
            data[i] = 128;
        }

        self.frame_count += 1;
        Ok(data)
    }

    /// Return the current frame count (useful for frame-ID alignment).
    pub fn frame_count(&self) -> u64 {
        self.frame_count
    }

    /// Return configured FPS.
    pub fn fps(&self) -> u32 {
        self.fps
    }

    /// Return configured width.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Return configured height.
    pub fn height(&self) -> u32 {
        self.height
    }
}

/// Mock capture provider that uses the buffer pool for zero-copy behavior.
pub struct MockVideoCapture {
    frame_count: usize,
    max_frames: usize,
    /// Pool used to acquire mock frames (ensures pool-backed flow).
    pool: FramePool,
}

impl MockVideoCapture {
    pub fn new(max_frames: usize) -> Self {
        Self {
            frame_count: 0,
            max_frames,
            pool: FramePool::new(16),
        }
    }

    /// Get the pool reference.
    pub fn pool(&self) -> &FramePool {
        &self.pool
    }
}

/// Mock frame resolution: small enough to fill quickly, large enough to
/// exercise the plane-split path end to end.
const MOCK_FRAME_WIDTH: u32 = 320;
const MOCK_FRAME_HEIGHT: u32 = 240;

/// Allocate (if the pool slot is still empty) and fill a pool buffer's frame
/// with deterministic YUV420P content: a horizontal Y gradient that shifts
/// each frame, neutral chroma — the same visual convention as
/// [`MockCaptureSource`]. The capture path treats 0×0 frames as "no signal",
/// so a mock that handed out empty pool slots would never deliver a frame.
fn fill_mock_frame(video: &mut ffmpeg::frame::Video, frame_id: u64) {
    if video.width() == 0 || video.height() == 0 {
        // SAFETY: a fresh pool slot owns an av_frame_alloc'd frame with no
        // buffer attached (width/height are 0). `Video::alloc` — the same
        // call `Video::new` makes — sets the format and allocates the buffer
        // via av_frame_get_buffer.
        unsafe {
            video.alloc(ffmpeg::format::Pixel::YUV420P, MOCK_FRAME_WIDTH, MOCK_FRAME_HEIGHT);
        }
    }

    let width = video.width() as usize;
    let height = video.height() as usize;
    let y_stride = video.stride(0) as usize;
    let shift = (frame_id % 256) as u8;

    // Y plane: horizontal gradient that shifts each frame.
    let y_plane = video.data_mut(0);
    for row in 0..height {
        let row_start = row * y_stride;
        let row_end = (row_start + width).min(y_plane.len());
        for x in row_start..row_end {
            y_plane[x] = ((x - row_start) as u8).wrapping_add(shift);
        }
    }

    // Chroma planes: neutral gray.
    for idx in 1..=2 {
        let plane = video.data_mut(idx);
        for byte in plane.iter_mut() {
            *byte = 128;
        }
    }
}

impl VideoCaptureProvider for MockVideoCapture {
    fn next_frame(&mut self) -> Result<Option<PoolBuffer>, CaptureError> {
        if self.frame_count < self.max_frames {
            self.frame_count += 1;
            // Acquire from the pool — this is the zero-copy path:
            // no allocation happens during frame acquisition.
            let mut buf = self.pool.acquire();
            // Fill the slot with valid YUV420P content. The first acquire of
            // a slot allocates its buffer; later reuses skip that allocation
            // and only refresh the pixel data.
            fill_mock_frame(buf.as_mut_video(), self.frame_count as u64);
            Ok(Some(buf))
        } else {
            Ok(None)
        }
    }

    fn is_end_of_stream(&self) -> bool {
        // A mock with a finite frame budget is permanently exhausted once
        // it has handed out every frame — no more frames will ever come.
        self.frame_count >= self.max_frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mock_capture_flow() {
        let mut mock = MockVideoCapture::new(5);
        assert!(!mock.is_end_of_stream());
        for _ in 0..5 {
            assert!(mock.next_frame().unwrap().is_some());
        }
        assert!(mock.next_frame().unwrap().is_none());
        // Once the frame budget is spent the mock is permanently done —
        // the capture loop must exit instead of retrying.
        assert!(mock.is_end_of_stream());
    }

    #[test]
    fn test_mock_capture_source_frame() {
        let mut source = MockCaptureSource::new(30, 192, 108);
        let frame = source.next_frame().unwrap();

        // Y plane should be width * height
        let y_size = (192 * 108) as usize;
        assert_eq!(frame.len(), y_size + 2 * ((96 * 54) as usize));

        // Verify frame_count increments
        assert_eq!(source.frame_count(), 1);
    }

    #[test]
    fn test_mock_capture_source_different_frames() {
        let mut source = MockCaptureSource::new(30, 64, 32);
        let frame0 = source.next_frame().unwrap();
        let frame1 = source.next_frame().unwrap();

        // Frames should differ (shift changes content)
        assert_ne!(frame0, frame1);
    }

    #[test]
    fn test_mock_capture_source_invalid_dimensions() {
        let mut source = MockCaptureSource::new(30, 0, 1080);
        let result = source.next_frame();
        assert!(result.is_err());
    }
}
