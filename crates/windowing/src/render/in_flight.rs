//! In-flight picture counter.
//!
//! Counts pictures submitted to the GPU queue but not yet finished. When
//! the screen does not pace drawing (a disconnected Windows session) and
//! drawing is slow, submissions would otherwise pile up without limit —
//! each unfinished picture holds memory and event handles (T12e).
//!
//! The limit is 2: one being drawn and one queued, matching
//! `desired_maximum_frame_latency: 1`. A renderer that keeps up never
//! reaches it, so no delay is added.
//!
//! `submit()` hands back a `Send + 'static` closure to call (via
//! `wgpu::Queue::on_submitted_work_done`) when the picture has finished.
//! The closure owns its own `Arc` of the counter, so it may run on another
//! thread and after the `InFlight` value itself has been dropped.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Maximum number of submitted-but-unfinished pictures.
pub const MAX_IN_FLIGHT: usize = 2;

/// Counts submitted-but-unfinished pictures against [`MAX_IN_FLIGHT`].
#[derive(Default)]
pub struct InFlight {
    count: Arc<AtomicUsize>,
}

impl InFlight {
    /// A fresh counter: nothing submitted, everything allowed.
    pub fn new() -> Self {
        Self { count: Arc::new(AtomicUsize::new(0)) }
    }

    /// May another picture be drawn? False when the limit is reached.
    pub fn may_submit(&self) -> bool {
        self.count.load(Ordering::Relaxed) < MAX_IN_FLIGHT
    }

    /// Number of submitted-but-unfinished pictures right now.
    pub fn unfinished(&self) -> usize {
        self.count.load(Ordering::Relaxed)
    }

    /// Note one picture submitted. Hands back a closure to call when it
    /// has finished; the closure stays valid after this counter is dropped.
    pub fn submit(&mut self) -> impl FnOnce() + Send + 'static {
        self.count.fetch_add(1, Ordering::Relaxed);
        let count = Arc::clone(&self.count);
        move || {
            count.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn below_the_limit_allows() {
        let mut f = InFlight::new();
        assert!(f.may_submit());
        let _done1 = f.submit();
        assert!(f.may_submit());
        assert_eq!(f.unfinished(), 1);
    }

    #[test]
    fn at_the_limit_refuses() {
        let mut f = InFlight::new();
        let _done1 = f.submit();
        let _done2 = f.submit();
        assert!(!f.may_submit());
        assert_eq!(f.unfinished(), MAX_IN_FLIGHT);
    }

    #[test]
    fn finishing_one_allows_again() {
        let mut f = InFlight::new();
        let _done1 = f.submit();
        let done2 = f.submit();
        assert!(!f.may_submit());
        done2();
        assert!(f.may_submit());
        assert_eq!(f.unfinished(), 1);
    }

    #[test]
    fn finish_closure_runs_on_another_thread_after_drop() {
        let mut f = InFlight::new();
        let done = f.submit();
        // Observe the counter through its own Arc, independently of `f`.
        let count = Arc::clone(&f.count);
        drop(f);
        std::thread::spawn(move || done()).join().expect("finish thread panicked");
        assert_eq!(count.load(Ordering::Relaxed), 0);
    }
}
