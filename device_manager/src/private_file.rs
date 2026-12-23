//! Files only the user may read.
//!
//! The password file and the GameStream client key are written here, in
//! one place, so their Unix file-mode behaviour cannot drift apart. On
//! Unix privacy is a file mode: [`Access::Private`] is 0600,
//! [`Access::Public`] 0644.
//!
//! Other systems are not supported yet, and refusing is deliberate: a
//! readable password file is worse than none. Off Unix, writing or checking
//! a private file fails with [`io::ErrorKind::Unsupported`]. Only
//! [`create_private_dir`] works there, without making the folder private.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use log::debug;
use rand::RngCore;

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

/// Who may read a file written with [`write_whole`].
///
/// On Unix this is the file mode: [`Access::Private`] is 0600 (owner
/// read/write only), [`Access::Public`] 0644. Off Unix only
/// [`Access::Public`] works, and without any mode handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Owner read/write only (Unix 0600). Refused off Unix.
    Private,
    /// World-readable (Unix 0644).
    Public,
}

/// The error every private-file operation returns off Unix: the system
/// cannot keep the file private yet, so nothing is written.
#[cfg(not(unix))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "private files do not work on this system yet",
    )
}

/// The Unix mode of an [`Access`].
#[cfg(unix)]
fn mode_of(access: Access) -> u32 {
    match access {
        Access::Private => 0o600,
        Access::Public => 0o644,
    }
}

/// Write `contents` to `path` through a sibling temp file and rename it
/// over `path`, so readers see the old file or the new one and never a
/// torn write. The temp file is named `<path>.<16 hex digits>.tmp`,
/// created with `create_new` and the target mode at open; the mode is set
/// again after the write because `open()` is masked by the umask. On any
/// failure the temp file is removed and the io::Error returned.
///
/// Off Unix, [`Access::Private`] is refused before touching the disk;
/// [`Access::Public`] does the same steps without any mode handling.
pub fn write_whole(path: &Path, contents: &[u8], access: Access) -> io::Result<()> {
    #[cfg(not(unix))]
    if matches!(access, Access::Private) {
        return Err(unsupported());
    }

    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(format!(".{:016x}.tmp", rand::rng().next_u64()));
    let tmp = PathBuf::from(tmp_name);

    let result = (|| {
        // std's OpenOptions builder takes &mut self, so the value is bound
        // first and the mode (Unix only) set on it before opening.
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(mode_of(access));
        let mut file = opts.open(&tmp)?;
        file.write_all(contents)?;
        // The mode given to open() is masked by the umask.
        #[cfg(unix)]
        file.set_permissions(fs::Permissions::from_mode(mode_of(access)))?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();

    result.map_err(|source| {
        if let Err(e) = fs::remove_file(&tmp) {
            debug!("could not remove {}: {e}", tmp.display());
        }
        source
    })
}

/// Create `path` and any missing parents. On Unix the folder ends up
/// owner-only (mode 0700), whatever the umask; elsewhere it is created
/// with the system's default permissions and no mode is set.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// The mode bits (`& 0o7777`) group or others can use `path` with, or
/// `None` when nobody but the owner can. A missing file is
/// [`io::ErrorKind::NotFound`].
///
/// Off Unix: the metadata check runs first so a missing file is still
/// NotFound; an existing file is then refused with the unsupported error.
pub fn mode_others_can_use(path: &Path) -> io::Result<Option<u32>> {
    #[cfg(unix)]
    {
        let mode = fs::metadata(path)?.permissions().mode() & 0o7777;
        // "Wider than owner-only" means group or other permission bits; a
        // narrower owner-only mode (e.g. 0400) is not wider.
        Ok(if mode & 0o077 != 0 { Some(mode) } else { None })
    }
    #[cfg(not(unix))]
    {
        fs::metadata(path)?;
        Err(unsupported())
    }
}

/// Whether `path` is owner read/write only (Unix mode 0600 exactly).
///
/// Off Unix: the metadata check runs first so a missing file is still
/// NotFound; an existing file is then refused with the unsupported error.
pub fn is_owner_only(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        let mode = fs::metadata(path)?.permissions().mode() & 0o7777;
        Ok(mode == 0o600)
    }
    #[cfg(not(unix))]
    {
        fs::metadata(path)?;
        Err(unsupported())
    }
}

/// Make `path` owner read/write only (Unix chmod 0600). Off Unix this is
/// always the unsupported error.
pub fn set_owner_only(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err(unsupported())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;
    use tempfile::TempDir;

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    /// The file lands with 0600 whatever the umask is, and a second write
    /// replaces the whole file without leaving a temp file behind.
    #[cfg(unix)]
    #[test]
    fn write_whole_private_has_0600_and_leaves_no_temp() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("secret");

        write_whole(&path, b"first", Access::Private).expect("first write");
        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(fs::read(&path).unwrap(), b"first");

        write_whole(&path, b"second", Access::Private).expect("second write");
        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(fs::read(&path).unwrap(), b"second");

        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["secret".to_string()], "no temp leftovers");
    }

    /// The public file lands with 0644 whatever the umask is.
    #[cfg(unix)]
    #[test]
    fn write_whole_public_has_0644() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("public");
        write_whole(&path, b"data", Access::Public).expect("write");
        assert_eq!(mode_of(&path), 0o644);
    }

    /// A failed write (the parent is missing) leaves nothing behind and
    /// reports NotFound. Off Unix a private write is refused before
    /// touching the disk, so this is a Unix test.
    #[cfg(unix)]
    #[test]
    fn write_whole_missing_parent_is_not_found_and_leaves_nothing() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("no-such-dir").join("file");
        let err = write_whole(&path, b"data", Access::Private).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::NotFound, "got {err:?}");
        assert!(!dir.path().join("no-such-dir").exists());
        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.is_empty(), "nothing left behind: {names:?}");
    }

    /// mode_others_can_use: 0600 and 0400 are owner-only (None); 0640 is
    /// not (Some(0o640)).
    #[cfg(unix)]
    #[test]
    fn mode_others_can_use_sees_group_and_other_bits() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("f");

        fs::write(&path, b"x").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(mode_others_can_use(&path).unwrap(), None);

        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        assert_eq!(mode_others_can_use(&path).unwrap(), None);

        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(mode_others_can_use(&path).unwrap(), Some(0o640));
    }

    /// create_private_dir gives the folder 0700 whatever the umask is.
    #[cfg(unix)]
    #[test]
    fn create_private_dir_is_0700() {
        let dir = TempDir::new().unwrap();
        let nested = dir.path().join("a").join("b");
        create_private_dir(&nested).expect("create");
        assert_eq!(mode_of(&nested), 0o700);
    }

    /// A missing file is NotFound for the two checks.
    #[test]
    fn missing_file_is_not_found_for_the_checks() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("missing");
        assert_eq!(
            mode_others_can_use(&path).unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert_eq!(
            is_owner_only(&path).unwrap_err().kind(),
            ErrorKind::NotFound
        );
    }
}