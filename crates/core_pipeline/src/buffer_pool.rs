/// Pre-allocated buffer pool for zero-copy frame passing in the video pipeline.
///
/// The core idea: pre-allocate N `ffmpeg::frame::Video` buffers upfront.
/// During the hot path, acquire/release from the pool instead of creating
/// new frames — eliminating allocation jitter.
///
/// ## Design Decisions
///
/// - **Pool capacity**: Default 16 buffers (sufficient for 30fps pipeline with 2x safety margin)
/// - **Exhaustion policy**: Return the latest frame (overwriting oldest unconsumed) — lowest latency for live preview
/// - **Frame format**: Wrap `ffmpeg::frame::Video` directly; FFmpeg handles internal buffer reuse
/// - **Thread safety**: Pool is `Send + Sync` for producer-consumer pattern

use pouncelot_types::{BufferPool, PoolBuffer};
pub struct FramePool {
    inner: BufferPool,
    /// Frame format hint (width/height/pixel format) — used for logging/monitoring.
    format_hint: Option<(u32, u32, String)>,
}

impl FramePool {
    /// Create a new frame pool with the given capacity.
    ///
    /// # Arguments
    /// * `capacity` — Number of pre-allocated buffers.
    ///   For a 30fps pipeline with 2 stages, 16 buffers is recommended.
    ///
    /// # Panics
    /// Panics if capacity is 0.
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: BufferPool::new(capacity),
            format_hint: None,
        }
    }

    /// Create a new frame pool with a format hint.
    pub fn with_capacity_and_format(capacity: usize, width: u32, height: u32, pixel_format: &str) -> Self {
        Self {
            inner: BufferPool::new(capacity),
            format_hint: Some((width, height, pixel_format.to_string())),
        }
    }

    /// Acquire a buffer from the pool.
    /// Always succeeds — all buffers are pre-allocated.
    pub fn acquire(&self) -> PoolBuffer {
        self.inner.acquire()
    }

    /// Non-blocking acquire. Returns `None` if pool is exhausted.
    pub fn try_acquire(&self) -> Option<PoolBuffer> {
        self.inner.try_acquire()
    }

    /// Capacity of this pool.
    pub fn capacity(&self) -> usize {
        self.inner.capacity()
    }

    /// Number of currently available buffers.
    pub fn available_count(&self) -> usize {
        self.inner.available_count()
    }

    /// Get the format hint, if set.
    pub fn format_hint(&self) -> Option<(u32, u32, &str)> {
        self.format_hint.as_ref().map(|(w, h, pf)| (*w, *h, pf.as_str()))
    }
}

impl Clone for FramePool {
    /// Cloning a `FramePool` shares the same underlying buffer set.
    /// Useful for passing to multiple threads.
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            format_hint: self.format_hint.clone(),
        }
    }
}

/// Default pool capacity for standard pipeline depth.
pub const DEFAULT_POOL_CAPACITY: usize = 16;

#[cfg(test)]
mod tests {
    use super::*;

    /// Acquire hands out the pre-allocated buffers and dropping a
    /// PoolBuffer auto-releases it — this pins the one-line delegations
    /// to `pouncelot_types::BufferPool`, which the pouncelot-types tests
    /// cannot.
    #[test]
    fn test_frame_pool_acquire_and_release() {
        // Each case: (name, capacity, how many buffers are held before the drop).
        let cases: Vec<(&str, usize, usize)> = vec![
            ("create and acquire", 4, 1),
            ("cycle all buffers", 3, 3),
            ("auto release on drop", 1, 1),
        ];

        for (name, capacity, held) in cases {
            let pool = FramePool::new(capacity);
            assert_eq!(pool.capacity(), capacity, "{name}: capacity is passed through");
            assert_eq!(pool.available_count(), capacity, "{name}: a fresh pool is full");

            let mut buffers: Vec<PoolBuffer> = Vec::new();
            for i in 0..held {
                buffers.push(pool.acquire());
                assert_eq!(
                    pool.available_count(),
                    capacity - i - 1,
                    "{name}: available_count after acquire {i}"
                );
            }
            assert_eq!(
                pool.available_count(),
                capacity - held,
                "{name}: available_count while {held} buffer(s) held"
            );

            // Buffer dropped here — should auto-release
            drop(buffers);
            assert_eq!(pool.available_count(), capacity, "{name}: drop auto-releases");
        }
    }

    #[test]
    fn test_frame_pool_try_acquire_exhausted() {
        let pool = FramePool::new(2);
        let _a = pool.try_acquire().unwrap();
        let _b = pool.try_acquire().unwrap();
        assert!(pool.try_acquire().is_none());
    }

    #[test]
    fn test_frame_pool_clone_shares_buffers() {
        let pool = FramePool::new(2);
        let pool2 = pool.clone();

        let buf1 = pool.acquire();
        assert_eq!(pool.available_count(), 1);
        assert_eq!(pool2.available_count(), 1); // Shared state

        drop(buf1);
        assert_eq!(pool.available_count(), 2);
    }

}
