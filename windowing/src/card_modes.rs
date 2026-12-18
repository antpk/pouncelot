//! Off-thread capture-card mode queries for the source editor.
//!
//! `/dev` reads must never run on the winit render thread (AGENTS.md
//! hot-path rule), so [`ModeCache`] spawns one worker thread per query
//! (named "card-modes") and [`ModeCache::poll`] applies replies
//! non-blocking once per frame. The query itself is injectable
//! ([`ModeQuery`]) so tests never touch hardware.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;

/// Injectable mode query: by-id path -> the card's modes, or an error.
pub type ModeQuery =
    Arc<dyn Fn(&str) -> Result<Vec<device_manager::CardMode>, String> + Send + Sync>;

/// What the editor knows about one card's modes.
#[derive(Debug, Clone, PartialEq)]
pub enum ModeState {
    /// A worker thread is running the query.
    Loading,
    /// The query succeeded with these modes.
    Ready(Vec<device_manager::CardMode>),
    /// The query failed; the editor falls back to standard presets.
    Failed(String),
    /// The card is streaming in this app: never query it.
    InUse,
}

/// Cached mode queries, one in flight at a time, applied via [`Self::poll`].
pub struct ModeCache {
    query: Option<ModeQuery>,
    /// Keyed by by-id path.
    states: HashMap<String, ModeState>,
    rx: Option<Receiver<(String, Result<Vec<device_manager::CardMode>, String>)>>,
}

impl Default for ModeCache {
    fn default() -> Self {
        Self {
            query: None,
            states: HashMap::new(),
            rx: None,
        }
    }
}

// Manual Debug: the injected `Fn` behind `ModeQuery` is not Debug.
impl std::fmt::Debug for ModeCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModeCache")
            .field("query", &self.query.as_ref().map(|_| "<ModeQuery>"))
            .field("states", &self.states)
            .field("in_flight", &self.rx.is_some())
            .finish()
    }
}

impl ModeCache {
    /// Install (or clear, with `None`) the query used for new lookups.
    pub fn set_query(&mut self, q: Option<ModeQuery>) {
        self.query = q;
    }

    /// Look up the modes for `by_id`. `in_use` means the card is currently
    /// streaming in this app: it is never queried and reports [`ModeState::InUse`].
    ///
    /// Without a query set this returns `None`. The first lookup of a card
    /// inserts [`ModeState::Loading`] and spawns ONE worker thread ("card-modes")
    /// running the query; later lookups return the cached state without
    /// spawning. Empty `by_id` returns `None`.
    pub fn get(&mut self, by_id: &str, in_use: bool) -> Option<&ModeState> {
        if by_id.is_empty() {
            return None;
        }
        if in_use {
            self.states.insert(by_id.to_string(), ModeState::InUse);
            return self.states.get(by_id);
        }
        // A stale InUse marker must not survive the card leaving the stream.
        if self.states.get(by_id) == Some(&ModeState::InUse) {
            self.states.remove(by_id);
        }
        let Some(query) = self.query.clone() else {
            return None;
        };
        if self.states.contains_key(by_id) {
            return self.states.get(by_id);
        }
        if self.rx.is_some() {
            // A query for another card is already in flight; ask again later.
            return None;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let id = by_id.to_string();
        match std::thread::Builder::new()
            .name("card-modes".to_string())
            .spawn(move || {
                let result = query(&id);
                let _ = tx.send((id, result));
            }) {
            Ok(_) => {
                self.rx = Some(rx);
                self.states.insert(by_id.to_string(), ModeState::Loading);
            }
            Err(err) => {
                log::warn!("card-modes thread spawn failed: {}", err);
                self.states
                    .insert(by_id.to_string(), ModeState::Failed(err.to_string()));
            }
        }
        self.states.get(by_id)
    }

    /// Apply finished queries (drain the channel). Returns true if a state
    /// changed.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = self.rx.as_ref() else {
            return false;
        };
        let mut changed = false;
        match rx.try_recv() {
            Ok((id, result)) => {
                let state = match result {
                    Ok(modes) => ModeState::Ready(modes),
                    Err(err) => ModeState::Failed(err),
                };
                self.states.insert(id, state);
                self.rx = None;
                changed = true;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                // The worker died without replying; drop the in-flight slot
                // and its Loading marker so a later lookup can retry.
                self.rx = None;
                self.states.retain(|_, state| *state != ModeState::Loading);
                changed = true;
            }
        }
        changed
    }

    /// Forget all cached results (panel re-opened, card hot-plugged).
    pub fn clear(&mut self) {
        self.states.clear();
        self.rx = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn modes() -> Vec<device_manager::CardMode> {
        vec![device_manager::CardMode {
            format: "NV12".to_string(),
            width: 1920,
            height: 1080,
            fps: vec![60, 30],
        }]
    }

    fn counting_query(count: Arc<AtomicUsize>) -> ModeQuery {
        Arc::new(move |_by_id: &str| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(modes())
        })
    }

    /// Poll until `cond(cache)` holds or the bounded budget runs out.
    fn poll_until(cache: &mut ModeCache, cond: impl Fn(&ModeCache) -> bool) -> bool {
        for _ in 0..200 {
            cache.poll();
            if cond(cache) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        cond(cache)
    }

    #[test]
    fn loading_then_ready_after_poll() {
        let count = Arc::new(AtomicUsize::new(0));
        let mut cache = ModeCache::default();
        cache.set_query(Some(counting_query(count.clone())));
        assert_eq!(cache.get("/dev/v4l/by-id/x", false), Some(&ModeState::Loading));
        assert!(poll_until(&mut cache, |c| c
            .states
            .get("/dev/v4l/by-id/x")
            .is_some_and(|s| matches!(s, ModeState::Ready(_)))));
        assert_eq!(
            cache.get("/dev/v4l/by-id/x", false),
            Some(&ModeState::Ready(modes()))
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn query_called_once_per_by_id() {
        let count = Arc::new(AtomicUsize::new(0));
        let mut cache = ModeCache::default();
        cache.set_query(Some(counting_query(count.clone())));
        for _ in 0..5 {
            assert_eq!(
                cache.get("/dev/v4l/by-id/x", false),
                Some(&ModeState::Loading)
            );
        }
        assert!(poll_until(&mut cache, |c| c
            .states
            .get("/dev/v4l/by-id/x")
            .is_some_and(|s| matches!(s, ModeState::Ready(_)))));
        for _ in 0..5 {
            assert_eq!(
                cache.get("/dev/v4l/by-id/x", false),
                Some(&ModeState::Ready(modes()))
            );
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn in_use_never_calls_query() {
        let count = Arc::new(AtomicUsize::new(0));
        let mut cache = ModeCache::default();
        cache.set_query(Some(counting_query(count.clone())));
        for _ in 0..5 {
            assert_eq!(
                cache.get("/dev/v4l/by-id/x", true),
                Some(&ModeState::InUse)
            );
        }
        // Give any (wrongly) spawned worker time to reply, then check none ran.
        for _ in 0..50 {
            cache.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert_eq!(
            cache.get("/dev/v4l/by-id/x", true),
            Some(&ModeState::InUse)
        );
    }

    #[test]
    fn failed_on_err() {
        let count = Arc::new(AtomicUsize::new(0));
        let counter = count.clone();
        let mut cache = ModeCache::default();
        cache.set_query(Some(Arc::new(move |_by_id: &str| {
            counter.fetch_add(1, Ordering::SeqCst);
            Err("v4l2: no modes".to_string())
        })));
        assert_eq!(cache.get("/dev/v4l/by-id/x", false), Some(&ModeState::Loading));
        assert!(poll_until(&mut cache, |c| c
            .states
            .get("/dev/v4l/by-id/x")
            .is_some_and(|s| matches!(s, ModeState::Failed(_)))));
        assert_eq!(
            cache.get("/dev/v4l/by-id/x", false),
            Some(&ModeState::Failed("v4l2: no modes".to_string()))
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn worker_dying_without_reply_allows_a_retry() {
        let count = Arc::new(AtomicUsize::new(0));
        let counter = count.clone();
        let mut cache = ModeCache::default();
        cache.set_query(Some(Arc::new(move |_by_id: &str| {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("query worker died");
            }
            Ok(Vec::new())
        })));
        assert_eq!(cache.get("/dev/v4l/by-id/x", false), Some(&ModeState::Loading));
        assert!(poll_until(&mut cache, |c| c.rx.is_none()));
        assert!(!cache.states.contains_key("/dev/v4l/by-id/x"), "no stale Loading");
        assert_eq!(cache.get("/dev/v4l/by-id/x", false), Some(&ModeState::Loading));
        assert!(poll_until(&mut cache, |c| c.rx.is_none()));
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn clear_re_queries() {
        let count = Arc::new(AtomicUsize::new(0));
        let mut cache = ModeCache::default();
        cache.set_query(Some(counting_query(count.clone())));
        assert_eq!(cache.get("/dev/v4l/by-id/x", false), Some(&ModeState::Loading));
        assert!(poll_until(&mut cache, |c| c
            .states
            .get("/dev/v4l/by-id/x")
            .is_some_and(|s| matches!(s, ModeState::Ready(_)))));
        cache.clear();
        assert!(cache.states.is_empty());
        assert_eq!(cache.get("/dev/v4l/by-id/x", false), Some(&ModeState::Loading));
        assert!(poll_until(&mut cache, |c| c
            .states
            .get("/dev/v4l/by-id/x")
            .is_some_and(|s| matches!(s, ModeState::Ready(_)))));
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn no_query_returns_none() {
        let mut cache = ModeCache::default();
        assert_eq!(cache.get("/dev/v4l/by-id/x", false), None);
        assert!(!cache.poll());
    }

    #[test]
    fn empty_by_id_returns_none() {
        let count = Arc::new(AtomicUsize::new(0));
        let mut cache = ModeCache::default();
        cache.set_query(Some(counting_query(count.clone())));
        assert_eq!(cache.get("", false), None);
        assert_eq!(cache.get("", true), None);
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn poll_without_in_flight_is_false() {
        let mut cache = ModeCache::default();
        assert!(!cache.poll());
    }
}