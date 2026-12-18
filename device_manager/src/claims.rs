//! Exclusive device claims (epic 8 ticket 10): a capture card or KVM serial
//! port is used by one Project X copy at a time.
//!
//! A claim is an exclusive, non-blocking `flock` (`LOCK_EX | LOCK_NB`) on a
//! lock file under `$XDG_RUNTIME_DIR/project-x/claims/` (fallback
//! `/tmp/project-x-<uid>/claims/`). The lock belongs to the open file
//! description, so it is released when the [`DeviceClaim`] is dropped and
//! automatically when the holding process dies — no stale locks, no cleanup
//! step. This process's pid is written into the lock file after locking so a
//! [`ClaimError::Busy`] can report the holder.
//!
//! An [`ClaimError::Io`] error (unwritable runtime dir, permissions, ...)
//! never blocks capture or KVM: callers log it and carry on unclaimed.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

use log::{debug, warn};

/// Why a claim could not be taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimError {
    /// Another process holds the claim on this device. `pid` is the holder's
    /// process id when it could be read from the lock file.
    Busy { pid: Option<u32> },
    /// The lock file could not be created or locked for a reason other than
    /// contention (missing or unwritable directory, permissions, ...).
    /// Callers must not treat this as "busy": log and carry on unclaimed.
    Io(String),
}

/// An exclusive claim on a device path (a `/dev/v4l/by-id/...` symlink or a
/// `/dev/serial/by-id/...` port). Dropping the claim releases it; the OS also
/// releases it if the holding process dies. Keep one alive exactly as long as
/// the capture or worker that owns the device.
#[derive(Debug)]
pub struct DeviceClaim {
    file: File,
    path: PathBuf,
}

impl DeviceClaim {
    /// The device path this claim covers.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for DeviceClaim {
    fn drop(&mut self) {
        // The flock is released when the fd closes; the explicit unlock makes
        // the intent obvious and its result cannot matter here.
        unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
        debug!("Released device claim for {}", self.path.display());
    }
}

/// The directory lock files live in: `$XDG_RUNTIME_DIR/project-x/claims`,
/// falling back to `/tmp/project-x-<uid>/claims` when the runtime dir is
/// unset or empty (cron, bare TTYs, ...).
fn claims_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return Path::new(&dir).join("project-x").join("claims");
        }
    }
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/tmp/project-x-{}", uid)).join("claims")
}

/// Lock-file name for a device path: the path with '/' replaced by '_'.
fn lock_name(device_path: &str) -> String {
    format!("{}.lock", device_path.replace('/', "_"))
}

/// Read the holder pid from a lock file, if the file is present and holds a
/// parseable pid.
fn read_holder_pid(lock: &Path) -> Option<u32> {
    let text = fs::read_to_string(lock).ok()?;
    text.trim().parse().ok()
}

/// Core of [`try_claim`], with an explicit lock directory so tests can use a
/// temporary one instead of the process-wide claims dir.
fn try_claim_in(dir: &Path, device_path: &str) -> Result<DeviceClaim, ClaimError> {
    fs::create_dir_all(dir)
        .map_err(|e| ClaimError::Io(format!("create {}: {}", dir.display(), e)))?;
    let lock = dir.join(lock_name(device_path));
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .open(&lock)
        .map_err(|e| ClaimError::Io(format!("open {}: {}", lock.display(), e)))?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let err = io::Error::last_os_error();
        let would_block =
            err.raw_os_error() == Some(libc::EWOULDBLOCK) || err.kind() == io::ErrorKind::WouldBlock;
        if would_block {
            return Err(ClaimError::Busy { pid: read_holder_pid(&lock) });
        }
        return Err(ClaimError::Io(format!("flock {}: {}", lock.display(), err)));
    }
    // Sole holder now: record our pid so a later `Busy` can report it.
    // Best effort — a failure here does not invalidate the held lock.
    if let Err(e) = file.set_len(0).and_then(|_| file.write_all(std::process::id().to_string().as_bytes()))
    {
        warn!("device claim {}: could not record pid: {}", lock.display(), e);
    }
    debug!("Claimed device {} (lock {})", device_path, lock.display());
    Ok(DeviceClaim { file, path: PathBuf::from(device_path) })
}

/// Core of [`claimed_elsewhere`] with an explicit lock directory (tests).
///
/// Review fix: the probe must never write. It used to reuse
/// [`try_claim_in`], which truncated the lock file and wrote the
/// *probing* process's pid into it — clobbering the holder's pid for a
/// held device, and leaving the prober's pid behind for a free one. This
/// probe only opens the lock file (creating it when missing), runs
/// `flock(LOCK_EX | LOCK_NB)` and closes at once; the file content is
/// never touched.
fn claimed_elsewhere_in(dir: &Path, device_path: &str) -> bool {
    if let Err(e) = fs::create_dir_all(dir) {
        debug!(
            "claimed_elsewhere({}): cannot create {}: {} — assuming free",
            device_path,
            dir.display(),
            e
        );
        return false;
    }
    let lock = dir.join(lock_name(device_path));
    // The probe must never write: create the lock file empty when it is
    // missing (std's `create` requires write access, but creating without
    // truncating writes no content), then open it read-only.
    if let Err(e) = OpenOptions::new().create(true).write(true).open(&lock) {
        debug!(
            "claimed_elsewhere({}): cannot create {}: {} — assuming free",
            device_path,
            lock.display(),
            e
        );
        return false;
    }
    let file = match OpenOptions::new().read(true).open(&lock) {
        Ok(file) => file,
        Err(e) => {
            debug!(
                "claimed_elsewhere({}): cannot open {}: {} — assuming free",
                device_path,
                lock.display(),
                e
            );
            return false;
        }
    };
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let err = io::Error::last_os_error();
        let would_block =
            err.raw_os_error() == Some(libc::EWOULDBLOCK) || err.kind() == io::ErrorKind::WouldBlock;
        if would_block {
            // Someone holds the lock — report it, never touch the file.
            return true;
        }
        debug!(
            "claimed_elsewhere({}): flock {}: {} — assuming free",
            device_path,
            lock.display(),
            err
        );
        return false;
    }
    // Flock succeeded and nothing was written: the device was free; closing
    // `file` at the end of this scope releases the probe lock.
    false
}

/// Take an exclusive claim on `device_path`. The returned [`DeviceClaim`]
/// must be kept alive exactly as long as the device is in use; dropping it
/// (or the process dying) releases the claim.
///
/// # Errors
/// - [`ClaimError::Busy`] — another process holds the claim; carries its pid
///   when readable.
/// - [`ClaimError::Io`] — the lock could not be set up at all. Never treat
///   this as busy: log and carry on unclaimed.
pub fn try_claim(device_path: &str) -> Result<DeviceClaim, ClaimError> {
    try_claim_in(&claims_dir(), device_path)
}

/// Whether `device_path` is claimed by another process (or another copy of
/// this one). Probes with `flock(LOCK_EX | LOCK_NB)` and closes at once, so
/// it never holds the device and never writes the lock file (the holder's
/// pid on disk stays readable). Returns `false` on I/O errors — an unusable
/// claims dir must not make every device look busy.
pub fn claimed_elsewhere(device_path: &str) -> bool {
    claimed_elsewhere_in(&claims_dir(), device_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    const CARD: &str = "/dev/v4l/by-id/usb-Elgato_4K_X-test-card";

    /// A second open file description on the same path conflicts even inside
    /// one process — flock is per open file description, not per process.
    #[test]
    fn second_try_claim_on_same_path_is_busy_with_holder_pid() {
        let dir = tmp_dir();
        let held = try_claim_in(dir.path(), CARD).expect("first claim");
        let err = try_claim_in(dir.path(), CARD).expect_err("second claim must be busy");
        match err {
            ClaimError::Busy { pid } => {
                assert_eq!(pid, Some(std::process::id()), "holder pid must be reported");
            }
            other => panic!("expected Busy, got {:?}", other),
        }
        drop(held);
    }

    /// The claim (and with it the flock) is released when the claim drops.
    #[test]
    fn claim_is_released_on_drop() {
        let dir = tmp_dir();
        let held = try_claim_in(dir.path(), CARD).expect("claim");
        assert!(
            matches!(try_claim_in(dir.path(), CARD), Err(ClaimError::Busy { .. })),
            "must be busy while held"
        );
        drop(held);
        assert!(try_claim_in(dir.path(), CARD).is_ok(), "free again after drop");
    }

    /// Different device paths never conflict.
    #[test]
    fn different_paths_do_not_conflict() {
        let dir = tmp_dir();
        let a = try_claim_in(dir.path(), CARD).expect("claim a");
        let b = try_claim_in(dir.path(), "/dev/v4l/by-id/other-card").expect("claim b");
        assert!(try_claim_in(dir.path(), "/dev/v4l/by-id/third").is_ok());
        drop(a);
        drop(b);
    }

    /// `claimed_elsewhere` is true while another fd holds the path and false
    /// after it is released — and it never leaves the device claimed itself.
    #[test]
    fn claimed_elsewhere_tracks_the_holder() {
        let dir = tmp_dir();
        assert!(!claimed_elsewhere_in(dir.path(), CARD), "free path is not claimed");
        let held = try_claim_in(dir.path(), CARD).expect("claim");
        assert!(claimed_elsewhere_in(dir.path(), CARD), "held path is claimed");
        assert!(
            try_claim_in(dir.path(), CARD).is_err(),
            "the check must not have consumed the claim"
        );
        drop(held);
        assert!(!claimed_elsewhere_in(dir.path(), CARD), "released path is free again");
    }

    /// Review fix: probing must never write. The old probe reused
    /// `try_claim_in`, which overwrote the holder's pid with the prober's
    /// pid; the new probe must leave the lock file content untouched — both
    /// for a held device and (apart from creating the missing file) for a
    /// free one.
    #[test]
    fn probe_leaves_the_lock_file_content_untouched() {
        let dir = tmp_dir();
        let held = try_claim_in(dir.path(), CARD).expect("claim");
        let lock = dir.path().join(lock_name(CARD));
        assert_eq!(
            fs::read_to_string(&lock).expect("read lock"),
            std::process::id().to_string(),
            "the holder's pid is on disk"
        );

        // Held: the probe reports busy and must not clobber the holder's pid.
        assert!(claimed_elsewhere_in(dir.path(), CARD), "held path is claimed");
        assert_eq!(
            fs::read_to_string(&lock).expect("read lock"),
            std::process::id().to_string(),
            "the probe must not write the lock file"
        );

        // Free: the probe creates a missing lock file but never writes a pid.
        let free_path = "/dev/v4l/by-id/usb-probe-test-free-card";
        assert!(!claimed_elsewhere_in(dir.path(), free_path), "free path is not claimed");
        assert_eq!(
            fs::read_to_string(dir.path().join(lock_name(free_path))).expect("read free lock"),
            "",
            "a probe of a free device must not leave a pid behind"
        );
        drop(held);
    }

    /// An unusable lock directory is an Io error, never a busy verdict, and
    /// `claimed_elsewhere` assumes free instead of blocking or panicking.
    #[test]
    fn io_error_is_reported_and_never_blocks() {
        let dir = tmp_dir();
        // A regular file where the directory would be: create_dir_all fails.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"x").expect("write blocker");
        match try_claim_in(&blocker, CARD) {
            Err(ClaimError::Io(_)) => {}
            other => panic!("expected Io, got {:?}", other),
        }
        assert!(!claimed_elsewhere_in(&blocker, CARD), "Io must read as free");
    }

    /// The public entry points work against the real claims dir with a path
    /// unique to this test run.
    #[test]
    fn public_try_claim_round_trip() {
        let unique = format!("/dev/v4l/by-id/unit-test-{}-{}", std::process::id(), line!());
        let held = try_claim(&unique).expect("claim in the real claims dir");
        assert!(claimed_elsewhere(&unique), "our own claim shows as claimed elsewhere");
        drop(held);
        assert!(!claimed_elsewhere(&unique), "free after drop");
    }

    #[test]
    fn claims_dir_ends_in_claims() {
        let dir = claims_dir();
        assert!(dir.ends_with("claims"), "{}", dir.display());
    }

    #[test]
    fn lock_name_replaces_slashes() {
        assert_eq!(lock_name("/dev/v4l/by-id/x"), "_dev_v4l_by-id_x.lock");
    }
}