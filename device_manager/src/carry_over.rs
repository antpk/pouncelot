//! The one-time copy of the settings of an old Project X install. Project X
//! only ran on Linux, so this module is compiled on Linux only.
//!
//! The old folder is only ever read. The copy goes into a temporary folder
//! beside the new one and is renamed into place, so the new folder is either
//! missing or complete.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use log::{debug, info, warn};

use crate::app_paths::{
    settings_base, APP_DIR, CONFIG_FILE, GAMESTREAM_DIR, OLD_APP_DIR, STATE_FILE,
};

/// What [`carry_over_settings`] copies. The telemetry log stays behind.
const CARRIED_OVER: [&str; 3] = [CONFIG_FILE, STATE_FILE, GAMESTREAM_DIR];

/// Settings from before the rename exist but could not be copied. The app must
/// stop on this: carrying on would create a new client identity, and the
/// user's pairings would look lost.
#[derive(Debug)]
pub struct CarryOverError {
    from: PathBuf,
    to: PathBuf,
    source: io::Error,
}

impl std::fmt::Display for CarryOverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "could not copy your Project X settings from {} to {}: {}. \
             The old folder was not changed. Fix the problem and start Pouncelot again.",
            self.from.display(),
            self.to.display(),
            self.source
        )
    }
}

impl std::error::Error for CarryOverError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// What [`carry_over_in`] did for one base folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CarryOver {
    Copied,
    /// The new folder is already there, possibly made by another copy of the
    /// app a moment ago.
    AlreadyThere,
    NothingToCopy,
}

/// Copy the settings of a Project X install to the Pouncelot folders, in each
/// base folder that has the old folder but not the new one. The old folder is
/// only ever read.
///
/// Call this before anything creates a Pouncelot folder or loads the client
/// identity: once the new folder exists, nothing is copied.
pub fn carry_over_settings() -> Result<(), CarryOverError> {
    let mut bases = vec![settings_base()];
    if let Some(base) = dirs::config_dir() {
        if !bases.contains(&base) {
            bases.push(base);
        }
    }
    for base in &bases {
        carry_over_in(base)?;
    }
    Ok(())
}

fn carry_over_in(base: &Path) -> Result<CarryOver, CarryOverError> {
    let old = base.join(OLD_APP_DIR);
    let new = base.join(APP_DIR);
    let outcome = match copy_settings(base, &old, &new) {
        Ok(outcome) => outcome,
        // Another copy of the app finished first; its folder is complete.
        Err(_) if new.is_dir() => CarryOver::AlreadyThere,
        Err(source) => return Err(CarryOverError { from: old, to: new, source }),
    };
    if outcome == CarryOver::Copied {
        info!(
            "Copied your Project X settings from {} to {}. The two folders are now independent: \
             later changes in one do not reach the other.",
            old.display(),
            new.display()
        );
    }
    Ok(outcome)
}

/// Copies into a temporary folder beside `new` and renames it into place, so
/// `new` is either missing or complete.
fn copy_settings(base: &Path, old: &Path, new: &Path) -> io::Result<CarryOver> {
    if present(new)? {
        return Ok(CarryOver::AlreadyThere);
    }
    let mut names = Vec::new();
    for name in CARRIED_OVER {
        if present(&old.join(name))? {
            names.push(name);
        }
    }
    if names.is_empty() {
        return Ok(CarryOver::NothingToCopy);
    }

    remove_abandoned_copies(base);
    let temp = TempCopy::create(base)?;
    for name in names {
        copy_tree(&old.join(name), &temp.path.join(name))?;
    }
    fs::set_permissions(&temp.path, fs::metadata(old)?.permissions())?;
    sync(&temp.path)?;
    fs::rename(&temp.path, new).map_err(|e| at(new, e))?;
    // The copy is in place; a failed sync only weakens power-loss safety.
    if let Err(e) = sync(base) {
        debug!("could not sync {}: {e}", base.display());
    }
    Ok(CarryOver::Copied)
}

/// Whether something is at `path`. A symlink counts even when its target is
/// missing, so settings on an unmounted disk are an error later on rather than
/// silently skipped.
fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            Ok(false)
        }
        Err(e) => Err(at(path, e)),
    }
}

/// Copy a file or folder with its permissions. Symlinks are followed, so the
/// copy never shares a file with the original.
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::metadata(from).map_err(|e| at(from, e))?;
    if meta.is_dir() {
        fs::DirBuilder::new().mode(0o700).create(to).map_err(|e| at(to, e))?;
        for entry in fs::read_dir(from).map_err(|e| at(from, e))? {
            let entry = entry.map_err(|e| at(from, e))?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        fs::set_permissions(to, meta.permissions()).map_err(|e| at(to, e))?;
    } else if meta.is_file() {
        // fs::copy also copies the permission bits (client.key is 0600).
        fs::copy(from, to).map_err(|e| at(from, e))?;
    } else {
        let e = io::Error::new(io::ErrorKind::InvalidInput, "not a file or folder");
        return Err(at(from, e));
    }
    sync(to)
}

fn sync(path: &Path) -> io::Result<()> {
    File::open(path).and_then(|f| f.sync_all()).map_err(|e| at(path, e))
}

/// `e` with the path it happened at.
fn at(path: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

const TEMP_PREFIX: &str = ".pouncelot-copy-";

/// The temporary folder of a copy in progress, named `.pouncelot-copy-<pid>-<n>`.
/// Dropping it removes whatever is still at that path, so a failed copy leaves
/// nothing behind.
struct TempCopy {
    path: PathBuf,
}

impl TempCopy {
    fn create(base: &Path) -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("{TEMP_PREFIX}{}-{n}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(at(&path, e)),
            }
        }
    }
}

impl Drop for TempCopy {
    fn drop(&mut self) {
        match fs::remove_dir_all(&self.path) {
            // NotFound: the copy succeeded and was renamed into place.
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                warn!("could not remove {}: {e}", self.path.display());
            }
            _ => {}
        }
    }
}

/// Remove temporary folders whose process is gone (killed mid-copy). They can
/// hold a copy of the client's private key.
fn remove_abandoned_copies(base: &Path) {
    let Ok(entries) = fs::read_dir(base) else { return };
    for entry in entries.flatten() {
        if copy_owner(&entry.file_name()).is_some_and(process_is_gone) {
            if let Err(e) = fs::remove_dir_all(entry.path()) {
                warn!("could not remove {}: {e}", entry.path().display());
            }
        }
    }
}

/// The pid in a [`TempCopy`] folder name.
fn copy_owner(name: &OsStr) -> Option<libc::pid_t> {
    let (pid, _) = name.to_str()?.strip_prefix(TEMP_PREFIX)?.split_once('-')?;
    pid.parse().ok().filter(|pid| *pid > 0)
}

fn process_is_gone(pid: libc::pid_t) -> bool {
    // Signal 0 only checks that the process exists; nothing is sent.
    let rc = unsafe { libc::kill(pid, 0) };
    rc != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use tempfile::TempDir;

    fn write(path: &Path, text: &str, mode: u32) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn write_gamestream(old: &Path) {
        write(&old.join("gamestream/client.key"), "KEY", 0o600);
        write(&old.join("gamestream/client.crt"), "CERT", 0o644);
        write(&old.join("gamestream/uniqueid"), "ID", 0o644);
        write(&old.join("gamestream/hosts/10.0.0.9.crt"), "HOST", 0o644);
    }

    /// A base folder holding a full Project X install.
    fn old_install() -> TempDir {
        let base = TempDir::new().unwrap();
        let old = base.path().join("project-x");
        write(&old.join("config.yaml"), "devices: []\n", 0o640);
        write(&old.join("state.yaml"), "active_feed: 2\n", 0o644);
        write(&old.join("telemetry.jsonl"), "{}\n", 0o644);
        write_gamestream(&old);
        base
    }

    /// Every path below `dir` with its mode, modification time and content.
    fn snapshot(dir: &Path) -> Vec<(PathBuf, u32, std::time::SystemTime, Vec<u8>)> {
        let mut out = Vec::new();
        let mut todo = vec![dir.to_path_buf()];
        while let Some(path) = todo.pop() {
            let meta = fs::metadata(&path).unwrap();
            let content = if meta.is_dir() {
                todo.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
                Vec::new()
            } else {
                fs::read(&path).unwrap()
            };
            out.push((path, meta.permissions().mode(), meta.modified().unwrap(), content));
        }
        out.sort();
        out
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn old_folder_only_is_copied_and_left_unchanged() {
        let base = old_install();
        let old = base.path().join("project-x");
        let new = base.path().join("pouncelot");
        let before = snapshot(&old);

        assert_eq!(carry_over_in(base.path()).unwrap(), CarryOver::Copied);

        assert_eq!(snapshot(&old), before);
        assert_eq!(names_in(base.path()), ["pouncelot", "project-x"]);
        // Everything but the telemetry log.
        assert_eq!(names_in(&new), ["config.yaml", "gamestream", "state.yaml"]);
        assert_eq!(fs::read_to_string(new.join("config.yaml")).unwrap(), "devices: []\n");
        assert_eq!(fs::read_to_string(new.join("state.yaml")).unwrap(), "active_feed: 2\n");
        let key = new.join("gamestream/client.key");
        assert_eq!(fs::read_to_string(&key).unwrap(), "KEY");
        assert_eq!(mode(&key), 0o600);
        assert_eq!(mode(&new.join("config.yaml")), 0o640);
        assert_eq!(fs::read_to_string(new.join("gamestream/hosts/10.0.0.9.crt")).unwrap(), "HOST");

        // Independent afterwards, and never copied a second time.
        fs::write(new.join("config.yaml"), "changed").unwrap();
        assert_eq!(snapshot(&old), before);
        assert_eq!(carry_over_in(base.path()).unwrap(), CarryOver::AlreadyThere);
        assert_eq!(fs::read_to_string(new.join("config.yaml")).unwrap(), "changed");
    }

    #[test]
    fn nothing_is_copied_when_both_folders_exist() {
        let base = old_install();
        write(&base.path().join("pouncelot/config.yaml"), "mine", 0o644);
        let before = snapshot(base.path());
        assert_eq!(carry_over_in(base.path()).unwrap(), CarryOver::AlreadyThere);
        assert_eq!(snapshot(base.path()), before);
    }

    #[test]
    fn first_run_without_either_folder_creates_nothing() {
        let base = TempDir::new().unwrap();
        assert_eq!(carry_over_in(base.path()).unwrap(), CarryOver::NothingToCopy);
        assert!(names_in(base.path()).is_empty());
        // Not even the base folder exists yet.
        let missing = base.path().join(".config");
        assert_eq!(carry_over_in(&missing).unwrap(), CarryOver::NothingToCopy);
        assert!(!missing.exists());
    }

    #[test]
    fn only_telemetry_in_the_old_folder_is_nothing_to_copy() {
        let base = TempDir::new().unwrap();
        write(&base.path().join("project-x/telemetry.jsonl"), "{}", 0o644);
        assert_eq!(carry_over_in(base.path()).unwrap(), CarryOver::NothingToCopy);
        assert_eq!(names_in(base.path()), ["project-x"]);
    }

    #[test]
    fn pairings_without_a_config_are_copied() {
        let base = TempDir::new().unwrap();
        write_gamestream(&base.path().join("project-x"));
        assert_eq!(carry_over_in(base.path()).unwrap(), CarryOver::Copied);
        let new = base.path().join("pouncelot");
        assert_eq!(names_in(&new), ["gamestream"]);
        assert_eq!(mode(&new.join("gamestream/client.key")), 0o600);
    }

    #[test]
    fn symlinked_config_becomes_an_independent_file() {
        let base = TempDir::new().unwrap();
        let dotfiles = TempDir::new().unwrap();
        write(&dotfiles.path().join("cfg.yaml"), "linked", 0o644);
        fs::create_dir(base.path().join("project-x")).unwrap();
        symlink(dotfiles.path().join("cfg.yaml"), base.path().join("project-x/config.yaml")).unwrap();

        assert_eq!(carry_over_in(base.path()).unwrap(), CarryOver::Copied);

        let new = base.path().join("pouncelot/config.yaml");
        assert!(fs::symlink_metadata(&new).unwrap().is_file());
        assert_eq!(fs::read_to_string(new).unwrap(), "linked");
    }

    /// A dangling symlink makes the copy fail part-way, for root too.
    #[test]
    fn failed_copy_is_an_error_and_leaves_no_folder() {
        let base = old_install();
        let broken = base.path().join("project-x/gamestream/hosts/gone.crt");
        symlink("/nonexistent/pouncelot-test", &broken).unwrap();

        let err = carry_over_in(base.path()).unwrap_err().to_string();

        assert!(err.contains("gone.crt"), "{err}");
        assert!(err.contains("The old folder was not changed"), "{err}");
        assert_eq!(names_in(base.path()), ["project-x"]);

        // Fixing the problem is enough: the next start copies everything.
        fs::remove_file(broken).unwrap();
        assert_eq!(carry_over_in(base.path()).unwrap(), CarryOver::Copied);
    }

    #[test]
    fn copy_killed_half_way_is_cleaned_up_and_redone() {
        let base = old_install();
        // A process that has already exited, so its pid is free.
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let dead = child.id();
        child.wait().unwrap();
        write(&base.path().join(format!(".pouncelot-copy-{dead}-0/gamestream/client.key")), "K", 0o600);
        // A folder of a process that still runs (init) must be left alone.
        let running = base.path().join(".pouncelot-copy-1-0");
        fs::create_dir(&running).unwrap();

        assert_eq!(carry_over_in(base.path()).unwrap(), CarryOver::Copied);

        assert_eq!(names_in(base.path()), [".pouncelot-copy-1-0", "pouncelot", "project-x"]);
        assert_eq!(
            fs::read_to_string(base.path().join("pouncelot/gamestream/client.key")).unwrap(),
            "KEY"
        );
    }

    /// The folder holds a copy of client.key while the copy is being made.
    #[test]
    fn temporary_folder_is_private_and_removed_on_drop() {
        let base = TempDir::new().unwrap();
        let temp = TempCopy::create(base.path()).unwrap();
        assert_eq!(mode(&temp.path), 0o700);
        drop(temp);
        assert!(names_in(base.path()).is_empty());
    }

    #[test]
    fn copies_started_together_agree() {
        for _ in 0..20 {
            let base = old_install();
            let barrier = std::sync::Barrier::new(4);
            let outcomes: Vec<CarryOver> = std::thread::scope(|s| {
                let threads: Vec<_> = (0..4)
                    .map(|_| {
                        s.spawn(|| {
                            barrier.wait();
                            carry_over_in(base.path()).unwrap()
                        })
                    })
                    .collect();
                threads.into_iter().map(|t| t.join().unwrap()).collect()
            });
            assert_eq!(outcomes.iter().filter(|o| **o == CarryOver::Copied).count(), 1);
            assert_eq!(names_in(base.path()), ["pouncelot", "project-x"]);
            assert_eq!(
                names_in(&base.path().join("pouncelot")),
                ["config.yaml", "gamestream", "state.yaml"]
            );
        }
    }
}