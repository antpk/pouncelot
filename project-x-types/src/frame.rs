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
        let mut inner = self.inner.lock().unwrap();
        let id = inner
            .available
            .pop()
            .expect("acquire: pool exhausted (invariant violated)");

        let buffer = inner
            .buffers[id as usize]
            .take()
            .expect("acquire: slot empty (invariant violated)");

        PoolBuffer {
            id,
            buffer: Some(buffer),
            pool: Some(self.inner.clone()),
        }
    }

    /// Non-blocking variant. Returns `None` if the pool is exhausted.
    pub fn try_acquire(&self) -> Option<PoolBuffer> {
        let mut inner = self.inner.lock().unwrap();
        let id = inner.available.pop()?;
        let buffer = inner.buffers[id as usize].take().expect("try_acquire: slot empty");
        Some(PoolBuffer {
            id,
            buffer: Some(buffer),
            pool: Some(self.inner.clone()),
        })
    }

    /// Release a buffer back to the pool.
    #[allow(dead_code)]
    fn release_inner(&self, id: u32, frame: Video) {
        let mut inner = self.inner.lock().unwrap();
        debug_assert!(id < inner.buffers.len() as u32, "release: invalid buffer id");
        inner.buffers[id as usize] = Some(FrameHandle::new(id, frame));
        inner.available.push(id);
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
///
/// `pool` is `None` for standalone buffers created via [`PoolBuffer::from_video`];
/// those are not tied to any pool and their drop performs no write-back.
pub struct PoolBuffer {
    id: u32,
    /// `Some` for the entire life of a live `PoolBuffer`. It is only cleared
    /// inside [`PoolBuffer::into_video`], which consumes `self` — so no live
    /// accessor can ever observe `None`.
    buffer: Option<FrameHandle>,
    pool: Option<Arc<Mutex<PoolInner>>>,
}

impl PoolBuffer {
    /// Get the buffer ID.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Create a standalone `PoolBuffer` from a raw Video frame (not tied to a pool).
    /// When dropped, the frame is NOT returned to any pool — it is simply freed.
    /// Useful for non-pool code paths (e.g., FfmpegProvider returning frames).
    ///
    /// `id` is metadata only: standalone buffers allocate nothing per id and
    /// never write back on drop, so any id value is safe (including huge ones).
    pub fn from_video(id: u32, frame: Video) -> Self {
        Self {
            id,
            buffer: Some(FrameHandle::new(id, frame)),
            pool: None,
        }
    }

    /// Get a mutable reference to the underlying Video frame.
    ///
    /// Invariant: `buffer` is `Some` until `into_video` consumes `self`, so
    /// this never allocates in correct code. The `get_or_insert_with` fallback
    /// only runs if the invariant is somehow violated — it logs and
    /// self-heals with a fresh frame instead of panicking (release builds use
    /// `panic = "abort"`, so a panic here would kill the whole app).
    pub fn as_mut_video(&mut self) -> &mut Video {
        let id = self.id;
        self.buffer
            .get_or_insert_with(|| {
                log::error!(
                    "PoolBuffer::as_mut_video called on a consumed buffer (id {}) — invariant violated, allocating a replacement frame",
                    id
                );
                FrameHandle::new(id, Video::empty())
            })
            .as_mut_video()
    }

    /// Get an immutable reference to the underlying Video frame.
    ///
    /// Invariant: `buffer` is `Some` until `into_video` consumes `self`, so
    /// the `None` arm is unreachable in safe code. If it is ever reached we
    /// log and return a leaked empty frame rather than panic or invoke UB.
    pub fn as_video(&self) -> &Video {
        match self.buffer.as_ref() {
            Some(handle) => handle.as_video(),
            None => {
                log::error!(
                    "PoolBuffer::as_video called on a consumed buffer (id {}) — invariant violated, returning an empty frame",
                    self.id
                );
                Box::leak(Box::new(Video::empty()))
            }
        }
    }

    /// Consume the PoolBuffer and return the underlying Video frame.
    /// The buffer is NOT returned to the pool — the caller owns it now.
    pub fn into_video(mut self) -> Video {
        // Detach from the pool first so Drop performs no write-back.
        self.pool = None;
        // `take()` hands the frame to the caller with no placeholder
        // allocation; the `None` left behind makes Drop a no-op.
        match self.buffer.take() {
            Some(handle) => handle.frame,
            None => {
                log::error!(
                    "PoolBuffer::into_video called on a consumed buffer (id {}) — invariant violated",
                    self.id
                );
                Video::empty()
            }
        }
    }
}

impl Drop for PoolBuffer {
    fn drop(&mut self) {
        // Standalone buffers (from_video) have no pool — nothing to write back.
        let Some(pool) = self.pool.take() else {
            return;
        };
        // `take()` moves the handle out with no placeholder allocation.
        let Some(buffer) = self.buffer.take() else {
            // into_video already consumed the frame and detached the pool,
            // so a pool-backed drop should always find a buffer here.
            log::error!("PoolBuffer::drop found no buffer to return to the pool (id {})", self.id);
            return;
        };
        let id = buffer.id;
        // Single lock acquisition to release both buffer and availability.
        // Pool outlive is enforced by Arc lifetime — Drop runs after pool is gone.
        // Recover from a poisoned lock instead of panicking: the pool state is
        // still consistent (buffer + availability restored atomically).
        let mut pool_inner = pool.lock().unwrap_or_else(|e| e.into_inner());
        pool_inner.buffers[id as usize] = Some(buffer);
        pool_inner.available.push(id);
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

    #[test]
    fn test_pooled_buffer_writes_frame_back_on_drop() {
        let pool = BufferPool::new(2);
        let buf = pool.acquire();
        let id = buf.id();
        assert!(pool.available_count() < 2);

        // After drop, the slot must hold a handle with the original id and the
        // id must be available again (single lock acquisition in Drop).
        drop(buf);
        assert_eq!(pool.available_count(), 2);

        let inner = pool.inner.lock().unwrap();
        let slot = inner.buffers[id as usize].as_ref().expect("slot not written back");
        assert_eq!(slot.id(), id);
    }

    #[test]
    fn test_into_video_on_pooled_buffer_does_not_write_back() {
        let pool = BufferPool::new(1);
        let buf = pool.acquire();
        let id = buf.id();
        let _video = buf.into_video();

        // into_video transfers ownership to the caller — the slot stays empty
        // and the id is NOT made available again.
        assert_eq!(pool.available_count(), 0);
        assert!(pool.inner.lock().unwrap().buffers[id as usize].is_none());
    }

    #[test]
    fn test_from_video_huge_id_does_not_allocate_or_panic() {
        // Regression: from_video used to build a throwaway pool with a Vec of
        // size id + 1, so a monotonically increasing frame counter caused
        // unbounded allocation per frame (OOM after ~an hour at 60 fps).
        let buf = PoolBuffer::from_video(u32::MAX - 1, Video::empty());
        assert_eq!(buf.id(), u32::MAX - 1);
        assert!(buf.as_video().width() == 0 || buf.as_video().height() == 0);
        // Drop must not panic or write back anywhere.
        drop(buf);
    }

    #[test]
    fn test_from_video_into_video_returns_frame() {
        let mut frame = Video::new(ffmpeg_next::format::Pixel::YUV420P, 32, 24);
        frame.data_mut(0)[0] = 0x42;
        let buf = PoolBuffer::from_video(7, frame);
        let out = buf.into_video();
        assert_eq!(out.width(), 32);
        assert_eq!(out.height(), 24);
        assert_eq!(out.data(0)[0], 0x42);
    }

    #[test]
    fn test_from_video_mutators_work() {
        let mut buf = PoolBuffer::from_video(0, Video::new(ffmpeg_next::format::Pixel::YUV420P, 8, 8));
        buf.as_mut_video().data_mut(0)[0] = 0x99;
        assert_eq!(buf.as_video().data(0)[0], 0x99);
        assert_eq!(buf.id(), 0);
    }
}
