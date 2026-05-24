# Story 12.0: Eliminate Double-Locking in BufferPool

## Story
**ID:** 12.0
**Key:** 12-0-eliminate-double-locking-in-bufferpool
**Title:** Eliminate double-locking in BufferPool — hot path latency spike threat to sub-15ms claim
**Status:** ready-for-dev
**Priority:** P1 — Threatens the sub-15ms latency claim
**Estimated Effort:** Low (2–4h)
**Dependencies:** 11.6 (Benchmark infrastructure should prove contention exists before we optimize blindly)

## Acceptance Criteria
- [ ] `try_acquire()` acquires the lock exactly once per call
- [ ] `acquire()` acquires the lock exactly once per call
- [ ] `release_inner()` combines operations into minimal lock scopes (≤2 locks total, not 3+)
- [ ] No observable latency regression on existing capture paths
- [ ] Under 60fps multi-device load, BufferPool acquisition overhead is <2 µs (measured via Story 11.6 benchmark infrastructure)
- [ ] All existing tests pass

## Description
`BufferPool::try_acquire()` and `BufferPool::acquire()` in `project-x-types/src/frame.rs` take the mutex lock twice per acquisition:

```rust
pub fn try_acquire(&self) -> Option<PoolBuffer> {
    let id = self.inner.lock().unwrap().available.pop()?;  // LOCK #1 — released here
    let buffer = self.inner.lock().unwrap().buffers[id as usize].take()...; // LOCK #2
}
```

The `id` is popped under one lock acquisition and the buffer is accessed under a **second** lock acquisition. Between these two locks, another thread can acquire/release the same slot, potentially corrupting pool state or causing stale ID references. In practice, since only one thread should be acquiring, this is primarily a latency concern: each double-lock adds ~5-10 µs of contention on a high-throughput system running 60fps multi-device capture.

### Implementation Guidance
Combine both operations into a single lock scope:

```rust
pub fn try_acquire(&self) -> Option<PoolBuffer> {
    let mut inner = self.inner.lock().unwrap();
    let id = inner.available.pop()?;
    let buffer = inner.buffers[id as usize].take()...;
    Some(PoolBuffer::new(id, buffer))
}
```

Same pattern fix needed in `acquire()` and `release_inner()` (which has 3 sequential lock acquisitions). For `release_inner()`, combine all operations into a single lock scope where possible.

### Files to Touch
- `project-x-types/src/frame.rs` — `try_acquire()`, `acquire()`, `release_inner()` implementations

### Known Context
- Only one thread should be acquiring from the pool in practice (the capture thread)
- Thread safety is still maintained — we're just reducing lock scope, not removing synchronization
- The fix is purely performance-correctness: eliminates a window where another thread could corrupt pool state
