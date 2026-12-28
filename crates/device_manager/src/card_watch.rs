//! # Card Watch: one watched capture-card path
//!
//! The monitor thread checks this on every pass. When the watched path gains
//! a device node that is not the one seen before, a "returned" flag is set
//! once; the capture thread picks it up with [`CardWatch::take_returned`].
//! Nothing is logged or emitted here.

use std::sync::{Arc, Mutex};

/// Identity of a device node: the `(dev, ino)` pair of what a path points at.
/// On unix from `stat` (devtmpfs does not reuse inode numbers); off unix
/// always `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeId {
    dev: u64,
    ino: u64,
}

#[cfg(unix)]
impl NodeId {
    /// The node behind `path`, following symlinks; `None` when missing.
    pub fn of(path: &str) -> Option<NodeId> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).ok()?;
        Some(NodeId { dev: meta.dev(), ino: meta.ino() })
    }
}

#[cfg(not(unix))]
impl NodeId {
    /// Always `None` off unix.
    pub fn of(_path: &str) -> Option<NodeId> {
        None
    }
}

/// The single watched path and what the last pass saw at it.
struct Watched {
    path: String,
    seen: Option<NodeId>,
    returned: bool,
}

/// One watched capture-card path, shared between the capture thread and the
/// monitor thread behind one mutex. Cloning is cheap: an `Arc`.
#[derive(Clone, Default)]
pub struct CardWatch {
    inner: Arc<Mutex<Option<Watched>>>,
}

impl CardWatch {
    /// Watch `path`, remembering the node `seen` (the one the card was
    /// opened on, or `None`). Replaces any previous watched path.
    pub fn watch(&self, path: &str, seen: Option<NodeId>) {
        *self.lock() = Some(Watched { path: path.to_string(), seen, returned: false });
    }

    /// Watch nothing any more.
    pub fn clear(&self) {
        *self.lock() = None;
    }

    /// One monitor pass. Nothing watched, nothing happens. A missing node
    /// is remembered as `None`; a node that is there and differs from `seen`
    /// sets "returned" once and is remembered as `seen`.
    pub fn check(&self) {
        let mut guard = self.lock();
        let Some(watched) = guard.as_mut() else {
            return;
        };
        match NodeId::of(&watched.path) {
            None => watched.seen = None,
            Some(node) => {
                if watched.seen != Some(node) {
                    watched.returned = true;
                    watched.seen = Some(node);
                }
            }
        }
    }

    /// `true` once after a return, then `false` again.
    pub fn take_returned(&self) -> bool {
        match self.lock().as_mut() {
            Some(watched) => std::mem::take(&mut watched.returned),
            None => false,
        }
    }

    /// Whether a path is watched right now.
    pub fn is_watching(&self) -> bool {
        self.lock().is_some()
    }

    /// The shared state, taking a poisoned lock over.
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Watched>> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_path_has_no_node() {
        assert!(NodeId::of("/nonexistent/path/that/cannot/exist").is_none());
    }

    #[test]
    fn default_watch_is_idle() {
        let watch = CardWatch::default();
        assert!(!watch.is_watching());
        watch.check();
        assert!(!watch.take_returned());
    }

    #[cfg(unix)]
    mod file_tests {
        use super::*;
        use crate::monitor::{DeviceMonitor, MonitorConfig};
        use crate::registry::DeviceRegistry;
        use std::time::{Duration, Instant};
        use std::path::Path;
        use tempfile::TempDir;

        fn as_str(path: &Path) -> String {
            path.to_string_lossy().into_owned()
        }

        /// A file that exists, its watched path, and its node.
        fn node_file(dir: &TempDir, name: &str) -> (String, NodeId) {
            let path = dir.path().join(name);
            std::fs::write(&path, b"").unwrap();
            let id = NodeId::of(&as_str(&path)).expect("node exists");
            (as_str(&path), id)
        }

        /// A missing path, then created: returned exactly once.
        #[test]
        fn missing_then_created_returns_once() {
            let dir = TempDir::new().unwrap();
            let path = as_str(&dir.path().join("card"));
            let watch = CardWatch::default();

            watch.watch(&path, None);
            watch.check();
            assert!(!watch.take_returned(), "a missing path is no return");

            std::fs::write(&path, b"").unwrap();
            watch.check();
            assert!(watch.take_returned(), "the created node is a return");
            watch.check();
            assert!(!watch.take_returned(), "a return is reported once");
        }

        /// The same node stays: never returned.
        #[test]
        fn same_node_stays_never_returns() {
            let dir = TempDir::new().unwrap();
            let (path, seen) = node_file(&dir, "card");
            let watch = CardWatch::default();
            watch.watch(&path, Some(seen));
            for _ in 0..3 {
                watch.check();
                assert!(!watch.take_returned());
            }
            assert!(watch.is_watching());
        }

        /// The node is replaced while the path was never seen missing: the
        /// old file is renamed away (its inode stays alive, so the new file
        /// cannot reuse it) and a new file takes its place.
        #[test]
        fn replaced_node_returns_without_seen_missing() {
            let dir = TempDir::new().unwrap();
            let (path, seen) = node_file(&dir, "card");
            let watch = CardWatch::default();
            watch.watch(&path, Some(seen));

            std::fs::rename(&path, dir.path().join("card.old")).unwrap();
            std::fs::write(&path, b"new").unwrap();

            watch.check();
            assert!(watch.take_returned(), "a new node at the path is a return");
            assert!(!watch.take_returned());
        }

        /// The by-id path is a symlink: pointing it at another node is a
        /// return.
        #[test]
        fn retargeted_symlink_returns() {
            let dir = TempDir::new().unwrap();
            let (first, _) = node_file(&dir, "video0");
            let (second, _) = node_file(&dir, "video1");
            let link = dir.path().join("by-id");
            std::os::unix::fs::symlink(&first, &link).unwrap();
            let link_str = as_str(&link);
            let watch = CardWatch::default();
            watch.watch(&link_str, NodeId::of(&link_str));
            watch.check();
            assert!(!watch.take_returned());

            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(&second, &link).unwrap();
            watch.check();
            assert!(watch.take_returned(), "the link points at another node");
        }

        /// Gone, then back: returned.
        #[test]
        fn gone_then_back_returns() {
            let dir = TempDir::new().unwrap();
            let (path, seen) = node_file(&dir, "card");
            let watch = CardWatch::default();
            watch.watch(&path, Some(seen));

            std::fs::remove_file(&path).unwrap();
            watch.check();
            assert!(!watch.take_returned(), "a missing node is no return");

            std::fs::write(&path, b"").unwrap();
            watch.check();
            assert!(watch.take_returned(), "the node coming back is a return");
        }

        /// `clear` stops the watch: a node appearing is no return.
        #[test]
        fn clear_stops_returning() {
            let dir = TempDir::new().unwrap();
            let path = as_str(&dir.path().join("card"));
            let watch = CardWatch::default();
            watch.watch(&path, None);
            watch.clear();
            assert!(!watch.is_watching());

            std::fs::write(&path, b"").unwrap();
            watch.check();
            assert!(!watch.take_returned(), "a cleared watch returns nothing");
        }

        /// A second `watch` replaces the first.
        #[test]
        fn second_watch_replaces_the_first() {
            let dir = TempDir::new().unwrap();
            let first = as_str(&dir.path().join("first"));
            let second = as_str(&dir.path().join("second"));
            let watch = CardWatch::default();
            watch.watch(&first, None);
            watch.watch(&second, None);

            std::fs::write(&first, b"").unwrap();
            watch.check();
            assert!(!watch.take_returned(), "the replaced path must not return");

            std::fs::write(&second, b"").unwrap();
            watch.check();
            assert!(watch.take_returned(), "the watched path returns");
        }

        /// A monitor started with a short poll interval calls `check` on
        /// every pass: polled with a deadline, no fixed sleep as the assertion.
        #[test]
        fn monitor_loop_checks_the_watch() {
            let dir = TempDir::new().unwrap();
            let path = as_str(&dir.path().join("card"));
            let monitor = DeviceMonitor::new(
                DeviceRegistry::new(),
                MonitorConfig {
                    poll_interval: Duration::from_millis(10),
                    ..MonitorConfig::default()
                },
            );
            let watch = monitor.card_watch();
            watch.watch(&path, None);

            let handle = monitor.start();
            std::fs::write(&path, b"").unwrap();

            let deadline = Instant::now() + Duration::from_secs(5);
            let mut returned = false;
            while Instant::now() < deadline {
                if watch.take_returned() {
                    returned = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            handle.stop_and_join().unwrap();
            assert!(returned, "the monitor loop never called check()");
        }
    }
}
