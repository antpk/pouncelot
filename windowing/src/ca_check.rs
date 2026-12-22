//! CA file check for the SPICE editor (story 10, task 3c, row S6): the
//! editor says whether the pointed-at CA file can be used — absolute, a
//! regular file, readable, small enough and holding a PEM certificate —
//! before the driver does the full check when it connects.
//!
//! Model: the save worker in [`crate::password_editor`]. The file itself is
//! checked on a worker thread (INV-1 — no disk I/O on the winit event loop),
//! at most one worker at a time: [`CaChecker::want`] is called every frame
//! with the path the editor shows and starts a worker only when the wanted
//! path changed; [`CaChecker::poll`] drains the one mpsc channel once per
//! frame and drops replies for another source or an older path.
//!
//! This crate gets no openssl dependency: the check only looks for the
//! PEM certificate markers. A relative path is refused here too, mirroring
//! the config rule that `ca_file` must be absolute.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

/// The most the worker reads: a CA bundle is a text file of a few
/// kilobytes; anything bigger is not one we read.
const MAX_CA_BYTES: u64 = 1024 * 1024;

/// How often a file that cannot be used is checked again: the user may put
/// it right without touching the path.
pub const RECHECK_AFTER: Duration = Duration::from_secs(2);

/// What the worker found about the CA file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaCheck {
    /// Nothing is being asked about (no CA file, or the checker was reset).
    Unchecked,
    /// A worker is checking the file.
    Checking,
    /// The file can be read and holds a certificate.
    Ok,
    /// The file cannot be used; the string says why.
    Bad(String),
}

/// Check that `path` can be used as a CA file. Blocking — only ever called
/// on the check worker, never on the event-loop thread. The metadata is
/// consulted first and the file is only opened when it is a regular file,
/// so a FIFO cannot hang the worker.
fn check_file(path: &Path) -> CaCheck {
    if !path.is_absolute() {
        return CaCheck::Bad("the path must be absolute".to_string());
    }
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) => return CaCheck::Bad(format!("the file cannot be read: {e}")),
    };
    if !meta.is_file() {
        return CaCheck::Bad("not a file".to_string());
    }
    // Bundles carry comments in any encoding; only the marker lines matter.
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path)
        .and_then(|file| file.take(MAX_CA_BYTES + 1).read_to_end(&mut bytes));
    if let Err(e) = read {
        return CaCheck::Bad(format!("the file cannot be read: {e}"));
    }
    if bytes.len() as u64 > MAX_CA_BYTES {
        return CaCheck::Bad("the file is too large".to_string());
    }
    let text = String::from_utf8_lossy(&bytes);
    let holds_certificate = text.lines().any(|line| {
        let trimmed = line.trim();
        trimmed == "-----BEGIN CERTIFICATE-----"
            || trimmed == "-----BEGIN TRUSTED CERTIFICATE-----"
    });
    if holds_certificate {
        CaCheck::Ok
    } else {
        CaCheck::Bad("the file holds no certificate".to_string())
    }
}

/// One worker's reply: what it checked and what it found.
#[derive(Debug)]
struct Reply {
    source: usize,
    path: PathBuf,
    result: CaCheck,
}

/// The SPICE editor's CA file checker: the wanted path, the result and one
/// mpsc channel (the model is the save worker in
/// [`crate::password_editor`]). [`CaChecker::want`] is called every frame
/// with the path the editor shows; it starts a worker only when the wanted
/// path changed, so there is never more than one worker and an unchanged
/// frame allocates nothing. [`CaChecker::poll`] applies the worker's reply
/// once per frame.
#[derive(Debug)]
pub struct CaChecker {
    tx: Sender<Reply>,
    rx: Receiver<Reply>,
    /// The path the editor is asking about now, with its source index.
    wanted: Option<(usize, PathBuf)>,
    /// The verdict for the wanted path; [`CaCheck::Checking`] while the
    /// worker runs.
    result: CaCheck,
    /// A worker is running (its reply has not been polled yet).
    busy: bool,
    /// When a [`CaCheck::Bad`] file is checked again.
    recheck_at: Option<Instant>,
}

impl Default for CaChecker {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            tx,
            rx,
            wanted: None,
            result: CaCheck::Unchecked,
            busy: false,
            recheck_at: None,
        }
    }
}

impl CaChecker {
    /// Ask about the CA file of source `source`: called every frame with
    /// the path the editor shows. When source and path are unchanged this
    /// does nothing and allocates nothing; `None` gives [`CaCheck::Unchecked`].
    /// A changed path starts a worker — or, when one is already running for
    /// an older path, waits for its reply (dropped below) and starts the
    /// next check from [`CaChecker::poll`], so there is never more than one
    /// worker.
    pub fn want(&mut self, source: usize, path: Option<&Path>) {
        let unchanged = match (&self.wanted, path) {
            (None, None) => true,
            (Some((wanted_source, wanted_path)), Some(path)) => {
                *wanted_source == source && wanted_path.as_path() == path
            }
            _ => false,
        };
        if unchanged {
            // The old verdict stays on screen while the file is read again.
            if !self.busy && self.recheck_at.is_some_and(|at| Instant::now() >= at) {
                if let Some(path) = path {
                    self.recheck_at = None;
                    self.start_worker(source, path);
                }
            }
            return;
        }
        self.recheck_at = None;
        self.wanted = path.map(|path| (source, path.to_path_buf()));
        match path {
            None => {
                // Nothing to check; a running worker's reply is dropped.
                self.result = CaCheck::Unchecked;
            }
            Some(path) => {
                self.result = CaCheck::Checking;
                if !self.busy {
                    self.start_worker(source, path);
                }
            }
        }
    }

    /// Apply pending worker replies. Non-blocking; call once per frame.
    /// A reply for another source or an older path is dropped; when the
    /// wanted path changed while a worker ran, the next check starts here.
    pub fn poll(&mut self) {
        while let Ok(reply) = self.rx.try_recv() {
            self.busy = false;
            let wanted = match &self.wanted {
                Some((source, path)) => reply.source == *source && reply.path == *path,
                None => false,
            };
            if wanted {
                self.recheck_at = matches!(reply.result, CaCheck::Bad(_))
                    .then(|| Instant::now() + RECHECK_AFTER);
                self.result = reply.result;
            }
        }
        // The wanted path changed while a worker ran: its reply was just
        // dropped, so start the check for the new path — never more than
        // one worker.
        if !self.busy
            && self.wanted.is_some()
            && matches!(self.result, CaCheck::Checking)
        {
            if let Some((source, path)) = self.wanted.clone() {
                self.start_worker(source, &path);
            }
        }
    }

    /// The verdict for the wanted path.
    pub fn state(&self) -> &CaCheck {
        &self.result
    }

    /// True while a worker runs — the editor repaints after 200 ms then.
    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// Forget the wanted path and the result; a running worker's reply is
    /// then dropped (its source and path no longer match anything).
    pub fn reset(&mut self) {
        self.wanted = None;
        self.result = CaCheck::Unchecked;
    }

    /// Start the one worker for `(source, path)`.
    fn start_worker(&mut self, source: usize, path: &Path) {
        let reply_path = path.to_path_buf();
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new()
            .name("ca-check".to_string())
            .spawn(move || {
                let result = check_file(&reply_path);
                let _ = tx.send(Reply {
                    source,
                    path: reply_path.clone(),
                    result,
                });
            });
        match spawned {
            Ok(_) => self.busy = true,
            Err(e) => {
                log::warn!("CA check thread spawn failed: {e}");
                self.result = CaCheck::Bad("the file cannot be checked".to_string());
            }
        }
    }
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory that removes itself; every test's temp files live in it.
    fn temp_dir() -> tempfile::TempDir {
        tempfile::TempDir::new().expect("tempdir")
    }

    fn write_file(path: &Path, contents: &str) {
        std::fs::write(path, contents).expect("write the temp file");
    }

    /// Poll until the state leaves [`CaCheck::Checking`], with a deadline:
    /// the worker is a real thread, so the test waits for it like the
    /// password tests wait for their save workers.
    fn settle(checker: &mut CaChecker) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            checker.poll();
            if !matches!(checker.state(), CaCheck::Checking) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the CA check never finished"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Poll until no worker is running, with a deadline (after a reset the
    /// state is already final, so waiting for the state is not enough).
    fn wait_idle(checker: &mut CaChecker) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while checker.is_busy() {
            checker.poll();
            assert!(
                std::time::Instant::now() < deadline,
                "the CA check worker never finished"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    // --- check_file: the verdicts ---------------------------------------

    #[test]
    fn a_missing_file_cannot_be_read() {
        let dir = temp_dir();
        let missing = dir.path().join("no-such-ca.pem");
        match check_file(&missing) {
            CaCheck::Bad(reason) => {
                assert!(reason.starts_with("the file cannot be read: "), "{reason}");
            }
            other => panic!("a missing file is unreadable, got {other:?}"),
        }
    }

    #[test]
    fn a_folder_is_not_a_file() {
        let dir = temp_dir();
        assert_eq!(check_file(dir.path()), CaCheck::Bad("not a file".to_string()));
    }

    #[test]
    fn a_file_without_a_certificate_is_bad() {
        let dir = temp_dir();
        let path = dir.path().join("notes.txt");
        write_file(&path, "just some text\nno certificate here\n");
        assert_eq!(
            check_file(&path),
            CaCheck::Bad("the file holds no certificate".to_string())
        );
    }

    #[test]
    fn a_file_with_a_begin_line_is_ok() {
        let dir = temp_dir();
        let plain = dir.path().join("ca.pem");
        write_file(&plain, "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n");
        assert_eq!(check_file(&plain), CaCheck::Ok);
        // A comment that is not UTF-8.
        let latin = dir.path().join("latin.pem");
        std::fs::write(&latin, b"# Caf\xe9\n-----BEGIN CERTIFICATE-----\n").expect("write");
        assert_eq!(check_file(&latin), CaCheck::Ok);

        // The trusted-certificate marker counts too, and a marker that is
        // only part of a line does not.
        let trusted = dir.path().join("trusted.pem");
        write_file(&trusted, "-----BEGIN TRUSTED CERTIFICATE-----\nMIIB\n");
        assert_eq!(check_file(&trusted), CaCheck::Ok);
        let near_miss = dir.path().join("near.pem");
        write_file(&near_miss, "-----BEGIN CERTIFICATE-----EXTRA");
        assert_eq!(
            check_file(&near_miss),
            CaCheck::Bad("the file holds no certificate".to_string())
        );
    }

    #[test]
    fn a_relative_path_is_refused() {
        // The path never has to exist: the rule comes first.
        match check_file(Path::new("ca.pem")) {
            CaCheck::Bad(reason) => {
                assert_eq!(reason, "the path must be absolute");
            }
            other => panic!("a relative path is refused, got {other:?}"),
        }
    }

    // --- CaChecker: the worker bookkeeping -------------------------------

    #[test]
    fn want_twice_with_the_same_path_starts_one_worker() {
        let dir = temp_dir();
        let path = dir.path().join("ca.pem");
        write_file(&path, "-----BEGIN CERTIFICATE-----\n");

        let mut checker = CaChecker::default();
        checker.want(0, Some(&path));
        assert!(checker.is_busy(), "the first want starts the worker");
        // The same path again: nothing changes, no second worker, and the
        // state stays Checking until the reply is polled.
        checker.want(0, Some(&path));
        checker.want(0, Some(&path));
        assert!(checker.is_busy());
        assert!(matches!(checker.state(), CaCheck::Checking));

        settle(&mut checker);
        assert_eq!(checker.state(), &CaCheck::Ok);
        assert!(!checker.is_busy());

        // The single worker left exactly one reply: further polls find the
        // channel empty — the state stays and no worker comes back.
        for _ in 0..3 {
            checker.poll();
            assert_eq!(checker.state(), &CaCheck::Ok);
            assert!(!checker.is_busy());
        }
    }

    #[test]
    fn a_file_put_right_in_place_is_noticed() {
        let dir = temp_dir();
        let path = dir.path().join("ca.pem");
        let mut checker = CaChecker::default();
        checker.want(0, Some(&path));
        settle(&mut checker);
        assert!(matches!(checker.state(), CaCheck::Bad(_)));
        write_file(&path, "-----BEGIN CERTIFICATE-----\n");
        checker.want(0, Some(&path));
        assert!(!checker.is_busy(), "not checked again at once");
        checker.recheck_at = Some(Instant::now());
        checker.want(0, Some(&path));
        assert!(matches!(checker.state(), CaCheck::Bad(_)), "the old verdict stays meanwhile");
        wait_idle(&mut checker);
        assert_eq!(checker.state(), &CaCheck::Ok);
    }

    #[test]
    fn a_path_changed_while_the_first_check_runs_ends_with_the_second() {
        let dir = temp_dir();
        let good = dir.path().join("good.pem");
        write_file(&good, "-----BEGIN CERTIFICATE-----\n");
        let bad = dir.path().join("bad.pem");
        write_file(&bad, "no certificate");

        let mut checker = CaChecker::default();
        checker.want(0, Some(&good));
        // Change the path right away: the first worker may still be running
        // (its reply is dropped) or may have finished (its queued reply is
        // dropped) — either way the result must be the second path's.
        checker.want(0, Some(&bad));
        settle(&mut checker);
        assert_eq!(
            checker.state(),
            &CaCheck::Bad("the file holds no certificate".to_string())
        );
        assert!(!checker.is_busy());

        // And the other order: a bad first path, then the good one.
        let mut checker = CaChecker::default();
        checker.want(1, Some(&bad));
        checker.want(1, Some(&good));
        settle(&mut checker);
        assert_eq!(checker.state(), &CaCheck::Ok);
    }

    #[test]
    fn a_reply_for_another_source_or_an_older_path_is_dropped() {
        let dir = temp_dir();
        let good = dir.path().join("good.pem");
        write_file(&good, "-----BEGIN CERTIFICATE-----\n");
        let bad = dir.path().join("bad.pem");
        write_file(&bad, "no certificate");

        // Source 0 asks for the bad file; before its reply lands, source 1
        // asks for the good one. The first worker's reply (source 0) must
        // not decide source 1's state.
        let mut checker = CaChecker::default();
        checker.want(0, Some(&bad));
        checker.want(1, Some(&good));
        settle(&mut checker);
        assert_eq!(checker.state(), &CaCheck::Ok);

        // After a reset, a running worker's reply is dropped: the state
        // stays Unchecked even though the worker reports on the good file.
        let mut checker = CaChecker::default();
        checker.want(0, Some(&good));
        checker.reset();
        wait_idle(&mut checker);
        assert_eq!(checker.state(), &CaCheck::Unchecked);
        // The dropped reply stays dropped: polling changes nothing.
        checker.poll();
        assert_eq!(checker.state(), &CaCheck::Unchecked);
    }

    #[test]
    fn no_ca_file_is_unchecked_and_nobody_is_busy() {
        let mut checker = CaChecker::default();
        checker.want(0, None);
        assert_eq!(checker.state(), &CaCheck::Unchecked);
        assert!(!checker.is_busy());
        checker.poll();
        assert_eq!(checker.state(), &CaCheck::Unchecked);
    }
}