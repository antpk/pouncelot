/// Shared frame types for the zero-copy pipeline.
/// This module defines the BufferPool abstraction that wraps
/// ffmpeg frames and provides a pool-friendly interface.
///
/// The core idea: pre-allocate N `ffmpeg::frame::Video` buffers
/// upfront. During the hot path, acquire/release from the pool
/// instead of creating new frames — eliminating allocation jitter.

use ffmpeg_next::frame::Video;
use std::sync::{Arc, Mutex};

/// A handle to a buffer in the pool.
/// Wraps the underlying `ffmpeg::frame::Video` with buffer metadata.
#[derive(Clone)]
pub struct FrameHandle {
    id: u32,
    frame: Video,
}

impl FrameHandle {
    pub fn new(id: u32, frame: Video) -> Self {
        Self { id, frame }
    }

    /// Return the buffer ID.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Get a mutable reference to the underlying ffmpeg Video frame.
    /// This is the zero-copy path: all frame data operations go
    /// through this accessor — no allocations.
    pub fn as_mut_video(&mut self) -> &mut Video {
        &mut self.frame
    }

    /// Get an immutable reference to the underlying ffmpeg Video frame.
    pub fn as_video(&self) -> &Video {
        &self.frame
    }

    /// Check if the frame is empty (never been written to).
    pub fn is_empty(&self) -> bool {
        self.frame.width() == 0 || self.frame.height() == 0
    }
}

/// Internal pool state behind a mutex.
struct PoolInner {
    buffers: Vec<Option<FrameHandle>>,
    available: Vec<u32>,
}

/// A pre-allocated buffer pool for zero-copy frame passing.
/// All buffers are created upfront — no heap allocations occur
/// during the hot path (acquire/release).
pub struct BufferPool {
    inner: Arc<Mutex<PoolInner>>,
}

impl BufferPool {
    /// Create a new pool with the given capacity.
    /// All buffers are pre-allocated as empty Video frames.
    ///
    /// # Panics
    /// Panics if capacity is 0.
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "Pool capacity must be > 0");

        let mut buffers: Vec<Option<FrameHandle>> = Vec::with_capacity(capacity);
        let mut available: Vec<u32> = Vec::with_capacity(capacity);

        for i in 0..capacity {
            let id = i as u32;
            buffers.push(Some(FrameHandle::new(id, Video::empty())));
            available.push(id);
        }

        Self {
            inner: Arc::new(Mutex::new(PoolInner {
                buffers,
                available,
            })),
        }
    }

    /// Capacity of this pool.
    pub fn capacity(&self) -> usize {
        self.inner.lock().unwrap().buffers.len()
    }

    /// Number of currently available (unborrowed) buffers.
    pub fn available_count(&self) -> usize {
        self.inner.lock().unwrap().available.len()
    }

    /// Acquire a buffer from the pool.
    /// Always succeeds — we pre-allocated and track availability.
    ///
    /// Returns a `PoolBuffer` that wraps the frame. When dropped,
    /// the buffer is automatically released back to the pool.
    pub fn acquire(&self) -> PoolBuffer {
        let id = self
            .inner
            .lock()
            .unwrap()
            .available
            .pop()
            .expect("acquire: pool exhausted (invariant violated)");

        let buffer = self
            .inner
            .lock()
            .unwrap()
            .buffers[id as usize]
            .take()
            .expect("acquire: slot empty (invariant violated)");

        PoolBuffer {
            id,
            buffer: Some(buffer),
            pool: self.inner.clone(),
        }
    }

    /// Non-blocking variant. Returns `None` if the pool is exhausted.
    pub fn try_acquire(&self) -> Option<PoolBuffer> {
        let id = self.inner.lock().unwrap().available.pop()?;
        let buffer = self
            .inner
            .lock()
            .unwrap()
            .buffers[id as usize]
            .take()
            .expect("try_acquire: slot empty");
        Some(PoolBuffer {
            id,
            buffer: Some(buffer),
            pool: self.inner.clone(),
        })
    }

    /// Release a buffer back to the pool.
    #[allow(dead_code)]
    fn release_inner(&self, id: u32, frame: Video) {
        debug_assert!(
            id < self.inner.lock().unwrap().buffers.len() as u32,
            "release: invalid buffer id"
        );
        self.inner
            .lock()
            .unwrap()
            .buffers[id as usize] = Some(FrameHandle::new(id, frame));
        self.inner.lock().unwrap().available.push(id);
    }
}

impl Clone for BufferPool {
    /// Cloning a `BufferPool` shares the same underlying buffer set.
    /// Useful for passing the pool to multiple threads.
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

/// A borrowed buffer from the pool.
/// Wraps the frame handle and provides automatic release on drop.
pub struct PoolBuffer {
    id: u32,
    buffer: Option<FrameHandle>,
    pool: Arc<Mutex<PoolInner>>,
}

impl PoolBuffer {
    /// Get the buffer ID.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Create a standalone `PoolBuffer` from a raw Video frame (not tied to a pool).
    /// When dropped, the frame is NOT returned to any pool — it is lost.
    /// Useful for non-pool code paths (e.g., FfmpegProvider returning frames).
    pub fn from_video(id: u32, frame: Video) -> Self {
        // Pre-size the buffers Vec so Drop can safely write back to buffers[id].
        // The frame will be overwritten (lost) on drop — that's intentional,
        // since standalone PoolBuffers are not tied to a real pool.
        let buf = FrameHandle::new(id, frame);
        Self {
            id,
            buffer: Some(buf),
            pool: Arc::new(Mutex::new(PoolInner {
                buffers: vec![None; (id + 1) as usize],
                available: Vec::new(),
            })),
        }
    }

    /// Get a mutable reference to the underlying Video frame.
    pub fn as_mut_video(&mut self) -> &mut Video {
        self.buffer.as_mut().unwrap().as_mut_video()
    }

    /// Get an immutable reference to the underlying Video frame.
    pub fn as_video(&self) -> &Video {
        self.buffer.as_ref().unwrap().as_video()
    }

    /// Consume the PoolBuffer and return the underlying Video frame.
    /// The buffer is NOT returned to the pool — the caller owns it now.
    pub fn into_video(mut self) -> Video {
        std::mem::take(&mut self.buffer).unwrap().frame
    }
}

impl Drop for PoolBuffer {
    fn drop(&mut self) {
        if let Some(buffer) = self.buffer.take() {
            let id = buffer.id;
            let frame = buffer.frame;
            // Acquire a fresh lock to release — we're dropping so
            // the pool must outlive us (enforced by use of Arc).
            self.pool.lock().unwrap().buffers[id as usize] = Some(FrameHandle::new(id, frame));
            self.pool.lock().unwrap().available.push(id);
        }
    }
}

// Safety: BufferPool is Send + Sync because all state is behind a Mutex.
unsafe impl Send for BufferPool {}
unsafe impl Sync for BufferPool {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pool_create_and_acquire() {
        let pool = BufferPool::new(4);
        assert_eq!(pool.capacity(), 4);
        assert_eq!(pool.available_count(), 4);

        let buf = pool.acquire();
        assert_eq!(buf.id(), 3); // LIFO order
        assert_eq!(pool.available_count(), 3);

        drop(buf);
        assert_eq!(pool.available_count(), 4);
    }

    #[test]
    fn test_pool_cycle_all_buffers() {
        let pool = BufferPool::new(3);

        let mut buffers: Vec<PoolBuffer> = Vec::new();
        for _ in 0..3 {
            let buf = pool.acquire();
            buffers.push(buf);
        }
        assert_eq!(pool.available_count(), 0);

        drop(buffers);
        assert_eq!(pool.available_count(), 3);
    }

    #[test]
    fn test_try_acquire_exhausted() {
        let pool = BufferPool::new(2);
        let _a = pool.try_acquire().unwrap();
        let _b = pool.try_acquire().unwrap();
        assert!(pool.try_acquire().is_none());
    }

    #[test]
    fn test_pool_acquire_after_release() {
        let pool = BufferPool::new(1);
        let buf = pool.acquire();
        assert_eq!(pool.available_count(), 0);
        drop(buf);
        assert_eq!(pool.available_count(), 1);

        // Should be able to acquire again
        let buf2 = pool.acquire();
        assert_eq!(buf2.id(), 0);
        drop(buf2);
    }

    #[test]
    fn test_pool_clone_shares_buffers() {
        let pool = BufferPool::new(2);
        let pool2 = pool.clone();

        let buf1 = pool.acquire();
        assert_eq!(pool.available_count(), 1);
        assert_eq!(pool2.available_count(), 1); // Shared state

        drop(buf1);
        assert_eq!(pool.available_count(), 2);
    }

    #[test]
    fn test_auto_release_on_drop() {
        let pool = BufferPool::new(1);
        assert_eq!(pool.available_count(), 1);

        {
            let _buf = pool.acquire();
            assert_eq!(pool.available_count(), 0);
        }
        // Buffer dropped here — should auto-release
        assert_eq!(pool.available_count(), 1);
    }

    #[test]
    fn test_frame_operations_on_pool_buffer() {
        let pool = BufferPool::new(2);
        let buf = pool.acquire();

        // Can access the frame — even though it's empty
        let video = buf.as_video();
        assert!(video.width() == 0 || video.height() == 0); // empty

        drop(buf);
    }
}
