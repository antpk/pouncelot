use ffmpeg_next as ffmpeg;
use crate::{VideoCaptureProvider, buffer_pool::FramePool};
use project_x_types::PoolBuffer;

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

impl VideoCaptureProvider for MockVideoCapture {
    fn next_frame(&mut self) -> Result<Option<PoolBuffer>, ffmpeg::Error> {
        if self.frame_count < self.max_frames {
            self.frame_count += 1;
            // Acquire from the pool — this is the zero-copy path:
            // no allocation happens during frame acquisition.
            let buf = self.pool.acquire();
            Ok(Some(buf))
        } else {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mock_capture_flow() {
        let mut mock = MockVideoCapture::new(5);
        for _ in 0..5 {
            assert!(mock.next_frame().unwrap().is_some());
        }
        assert!(mock.next_frame().unwrap().is_none());
    }
}
