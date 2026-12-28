//! Exclusive device claims (epic 8 ticket 10): a capture card or KVM serial
//! port is used by one Pouncelot copy at a time.
//!
//! A claim is an exclusive, non-blocking file lock — std's
//! [`File::try_lock`](std::fs::File::try_lock) — on a lock file under
//! `$XDG_RUNTIME_DIR/project-x/claims/` (fallback
//! `/tmp/project-x-<uid>/claims/`). On Linux std's file lock is
//! `flock(LOCK_EX | LOCK_NB)`, the same lock this module used before, so
//! copies of the app from before this change still see each other's claims.
//! The lock belongs to the open file description, so it is released when the
//! [`DeviceClaim`] is dropped and automatically when the holding process dies
//! — no stale locks, no cleanup step. This process's pid is written into the
//! lock file after locking so a [`ClaimError::Busy`] can report the holder;
//! on Windows the locked file cannot be read by other processes, so the
//! holder's pid may come back `None` there.
//!
//! An [`ClaimError::Io`] error (unwritable runtime dir, permissions, ...)
//! never blocks capture or KVM: callers log it and carry on unclaimed.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};

use log::{debug, warn};

use crate::app_paths::claims_dir;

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
        // The lock is released when the file closes; the explicit unlock
        // makes the intent obvious and its result cannot matter here.
        let _ = self.file.unlock();
        debug!("Released device claim for {}", self.path.display());
    }
}

/// Lock-file name for a device path. On Linux this stays byte for byte the
/// historical name — the path with '/' replaced by '_' — so lock files
/// written by copies of the app from before the file-lock change are still
/// found. Elsewhere the name must be safe on every Windows filesystem, so
/// it percent-encodes everything outside `A-Z a-z 0-9 - . _`.
fn lock_name(device_path: &str) -> String {
    if cfg!(target_os = "linux") {
        unix_lock_name(device_path)
    } else {
        portable_lock_name(device_path)
    }
}

/// The historical Linux lock-file name: the path with '/' replaced by '_'.
fn unix_lock_name(device_path: &str) -> String {
    format!("{}.lock", device_path.replace('/', "_"))
}

/// A lock-file name that is safe on every platform: "dev-" plus the path
/// with each byte outside `A-Z a-z 0-9 - . _` written as `%` and two
/// uppercase hex digits, then ".lock". Distinct paths never collide, and
/// no character that Windows forbids in file names survives.
fn portable_lock_name(device_path: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut name = String::with_capacity(device_path.len() + 8);
    name.push_str("dev-");
    for &b in device_path.as_bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_' {
            name.push(b as char);
        } else {
            name.push('%');
            name.push(HEX[(b >> 4) as usize] as char);
            name.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    name.push_str(".lock");
    name
}

/// Read the holder pid from a lock file, if the file is present and holds a
/// parseable pid. Always `None` for a held lock on Windows, where a locked
/// file cannot be read.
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
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(ClaimError::Busy { pid: read_holder_pid(&lock) });
        }
        Err(TryLockError::Error(e)) => {
            return Err(ClaimError::Io(format!("flock {}: {}", lock.display(), e)));
        }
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
/// probe only opens the lock file (creating it when missing), takes the
/// non-blocking lock and closes at once; the file content is never touched.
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
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            // Someone holds the lock — report it, never touch the file.
            return true;
        }
        Err(TryLockError::Error(e)) => {
            debug!(
                "claimed_elsewhere({}): flock {}: {} — assuming free",
                device_path,
                lock.display(),
                e
            );
            return false;
        }
    }
    // The lock succeeded and nothing was written: the device was free;
    // closing `file` at the end of this scope releases the probe lock.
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
/// this one). Probes with a non-blocking file lock and closes at once, so
/// it never holds the device and never writes the lock file (the holder's
/// pid on disk stays readable). Returns `false` on I/O errors — an unusable
/// claims dir must not make every device look busy.
pub fn claimed_elsewhere(device_path: &str) -> bool {
    claimed_elsewhere_in(&claims_dir(), device_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    #[cfg(unix)]
    use std::os::unix::io::AsRawFd;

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
                let expected = (!cfg!(windows)).then(std::process::id);
                assert_eq!(pid, expected, "holder pid must be reported");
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
    // Windows does not let anyone read a locked file.
    #[cfg(not(windows))]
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
    // Linux only: elsewhere the lock would land in the real settings folder.
    #[cfg(target_os = "linux")]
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
        assert_eq!(unix_lock_name("/dev/v4l/by-id/x"), "_dev_v4l_by-id_x.lock");
    }

    /// On Linux `lock_name` must stay the historical name byte for byte, so
    /// lock files written by older copies of the app are still found.
    #[cfg(target_os = "linux")]
    #[test]
    fn lock_name_on_linux_is_the_legacy_name() {
        assert_eq!(lock_name("/dev/v4l/by-id/usb-x"), "_dev_v4l_by-id_usb-x.lock");
    }

    #[test]
    fn portable_lock_name_is_safe_and_distinct() {
        assert_eq!(portable_lock_name("COM3"), "dev-COM3.lock");
        let encoded = portable_lock_name(r"\\?\usb#vid_1234&pid_5678#{guid}");
        for bad in ['\\', '/', ':', '*', '?', '"', '<', '>', '|'] {
            assert!(!encoded.contains(bad), "{bad:?} must not appear in {encoded}");
        }
        // Two paths that differ only in a character the encoding replaces
        // must not collide.
        assert_ne!(portable_lock_name("COM3"), portable_lock_name("COM:3"));
    }

    /// A raw `flock(LOCK_EX | LOCK_NB)` held by another file description is
    /// exactly what std's `try_lock` contends with on Linux: both are
    /// flock on the same inode.
    #[cfg(unix)]
    #[test]
    fn raw_flock_makes_the_device_busy() {
        let dir = tmp_dir();
        let lock = dir.path().join(lock_name(CARD));
        File::create(&lock).expect("create lock file");
        let holder = OpenOptions::new().read(true).open(&lock).expect("open lock file");
        let rc = unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_eq!(rc, 0, "raw flock must succeed on a free lock");
        assert!(
            matches!(try_claim_in(dir.path(), CARD), Err(ClaimError::Busy { .. })),
            "std lock must contend with the raw flock"
        );
        assert!(claimed_elsewhere_in(dir.path(), CARD), "probe must see the raw flock");
    }

    /// std's lock on a claim is a real flock on Linux: a raw
    /// `flock(LOCK_EX | LOCK_NB)` on a separately opened fd fails while the
    /// claim is held and succeeds once it is dropped.
    #[cfg(unix)]
    #[test]
    fn std_lock_is_a_real_flock() {
        let dir = tmp_dir();
        let held = try_claim_in(dir.path(), CARD).expect("claim");
        let lock = dir.path().join(lock_name(CARD));
        let other = OpenOptions::new().read(true).open(&lock).expect("open lock file");
        let rc = unsafe { libc::flock(other.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_ne!(rc, 0, "raw flock must fail while the claim is held");
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::EWOULDBLOCK),
            "contention must report EWOULDBLOCK"
        );
        drop(held);
        let rc = unsafe { libc::flock(other.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_eq!(rc, 0, "raw flock must succeed after the claim is dropped");
    }
}