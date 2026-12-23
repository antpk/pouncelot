//! Files only the user may read.
//!
//! The password file and the GameStream client key are written here, in
//! one place, so their behaviour cannot drift apart. On Unix privacy is a
//! file mode: [`Access::Private`] is 0600, [`Access::Public`] 0644. On
//! Windows it is an access list, see `windows_acl.rs`; a drive without
//! access lists is refused, because a readable password file is worse than
//! none.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use log::debug;
use rand::RngCore;

#[cfg(windows)]
use crate::windows_acl;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

/// Who may read a file written with [`write_whole`].
///
/// On Unix this is the file mode. On Windows [`Access::Private`] sets an
/// access list and [`Access::Public`] leaves the folder's in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Owner read/write only (Unix 0600).
    Private,
    /// World-readable (Unix 0644).
    Public,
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
/// On Windows a private temp file is created with its access list, which is
/// read back before anything is written and moves along with the rename.
pub fn write_whole(path: &Path, contents: &[u8], access: Access) -> io::Result<()> {
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(format!(".{:016x}.tmp", rand::rng().next_u64()));
    let tmp = PathBuf::from(tmp_name);

    let result = (|| {
        #[cfg(unix)]
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode_of(access))
            .open(&tmp)?;
        #[cfg(windows)]
        let mut file = match access {
            Access::Private => windows_acl::create_new_private(&tmp)?,
            Access::Public => fs::File::create_new(&tmp)?,
        };
        file.write_all(contents)?;
        // The mode given to open() is masked by the umask.
        #[cfg(unix)]
        file.set_permissions(fs::Permissions::from_mode(mode_of(access)))?;
        file.sync_all()?;
        // Windows does not rename a file that is open to this program alone.
        drop(file);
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
/// owner-only (mode 0700), whatever the umask; on Windows it gets the
/// private access list, which the files in it take over, also those already
/// there: meant for a folder that does not exist yet.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    #[cfg(windows)]
    windows_acl::make_private(path)?;
    Ok(())
}

/// The mode bits (`& 0o7777`) group or others can use `path` with, or
/// `None` when nobody but the owner can. A missing file is
/// [`io::ErrorKind::NotFound`].
///
/// Windows has no mode: 0 stands for "others can".
pub fn mode_others_can_use(path: &Path) -> io::Result<Option<u32>> {
    #[cfg(unix)]
    {
        let mode = fs::metadata(path)?.permissions().mode() & 0o7777;
        // "Wider than owner-only" means group or other permission bits; a
        // narrower owner-only mode (e.g. 0400) is not wider.
        Ok(if mode & 0o077 != 0 { Some(mode) } else { None })
    }
    #[cfg(windows)]
    {
        Ok(windows_acl::others_can_use(path)?.then_some(0))
    }
}

/// Whether `path` is owner read/write only (Unix mode 0600 exactly;
/// on Windows nobody but the user, SYSTEM and administrators).
pub fn is_owner_only(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        let mode = fs::metadata(path)?.permissions().mode() & 0o7777;
        Ok(mode == 0o600)
    }
    #[cfg(windows)]
    {
        Ok(!windows_acl::others_can_use(path)?)
    }
}

/// Make `path` owner read/write only (Unix chmod 0600, on
/// Windows the private access list).
pub fn set_owner_only(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
    }
    #[cfg(windows)]
    {
        windows_acl::make_private(path)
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

    /// `icacls` is Windows' own tool, so this does not check the access list
    /// with the code that wrote it.
    #[cfg(windows)]
    fn icacls(path: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("icacls").arg(path).args(args).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// In a folder everyone can use, a private file has exactly three
    /// entries, none inherited, and a second write replaces the whole file.
    #[cfg(windows)]
    #[test]
    fn write_whole_private_is_closed_to_others() {
        let dir = TempDir::new().unwrap();
        icacls(dir.path(), &["/grant", "*S-1-1-0:(OI)(CI)F"]);
        let path = dir.path().join("secret");
        for contents in [b"first".as_slice(), b"second"] {
            write_whole(&path, contents, Access::Private).expect("write");
            assert_eq!(fs::read(&path).unwrap(), contents);
            assert_eq!(mode_others_can_use(&path).unwrap(), None);
            let list = icacls(&path, &[]);
            assert_eq!(list.matches(":(F)").count(), 3, "{list}");
            assert!(!list.contains("(I)"), "nothing inherited: {list}");
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no temp leftovers");

        let public = dir.path().join("public");
        write_whole(&public, b"data", Access::Public).expect("write");
        assert_eq!(mode_others_can_use(&public).unwrap(), Some(0));
        set_owner_only(&public).expect("tighten");
        assert!(is_owner_only(&public).unwrap());
    }

    /// One more reader is noticed; an entry that only denies is not one.
    #[cfg(windows)]
    #[test]
    fn a_reader_added_later_is_seen() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("secret");
        write_whole(&path, b"data", Access::Private).expect("write");
        icacls(&path, &["/deny", "*S-1-5-32-546:R"]); // Guests
        assert!(is_owner_only(&path).unwrap());
        icacls(&path, &["/grant", "*S-1-5-32-545:R"]); // Users
        assert!(!is_owner_only(&path).unwrap());
        assert_eq!(mode_others_can_use(&path).unwrap(), Some(0));
    }

    /// A file created in a private folder is private without further steps.
    #[cfg(windows)]
    #[test]
    fn create_private_dir_covers_the_files_in_it() {
        let dir = TempDir::new().unwrap();
        icacls(dir.path(), &["/grant", "*S-1-1-0:(OI)(CI)F"]);
        let nested = dir.path().join("a").join("b");
        create_private_dir(&nested).expect("create");
        assert!(is_owner_only(&nested).unwrap());
        fs::write(nested.join("plain"), b"x").unwrap();
        assert!(is_owner_only(&nested.join("plain")).unwrap());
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
    /// reports NotFound.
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