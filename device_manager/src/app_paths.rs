//! The app's name on disk: every folder, file and environment variable that
//! carries it, and the one-time copy of settings from the old name.
//!
//! Pouncelot was called Project X until December 2026. The old name survives
//! only here, in three places:
//! - [`carry_over_settings`] copies the settings of an old install;
//! - [`EnvVar`] still accepts the `PROJECT_X_*` variables;
//! - [`claims_dir`] keeps its old path, so old and new copies that run side by
//!   side still see each other's device locks.
//!
//! The two base folders do not agree, and did not before the rename either:
//! `config.yaml` and `state.yaml` are always under `$HOME/.config`, while the
//! GameStream identity and the telemetry log follow `$XDG_CONFIG_HOME`.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Once;

use log::{debug, info, warn};

/// Name of the app's folder inside a base config folder.
pub const APP_DIR: &str = "pouncelot";

/// The window's app ID: the Wayland `app_id` and the X11 `WM_CLASS` of the
/// main window. It must equal the name of the app's `.desktop` file (without
/// the `.desktop` suffix), so desktops can match the window to its icon.
pub const APP_ID: &str = "pouncelot";

/// The app's name as people read it. The window title when none is configured.
pub const APP_NAME: &str = "Pouncelot";

/// The folder name used while the app was called Project X.
const OLD_APP_DIR: &str = "project-x";

/// The default path for the device configuration file.
pub const DEFAULT_CONFIG_PATH: &str = "~/.config/pouncelot/config.yaml";

/// Default path for the state file.
pub const DEFAULT_STATE_PATH: &str = "~/.config/pouncelot/state.yaml";

const CONFIG_FILE: &str = "config.yaml";
const STATE_FILE: &str = "state.yaml";
const GAMESTREAM_DIR: &str = "gamestream";
const TELEMETRY_FILE: &str = "telemetry.jsonl";
const SECRETS_FILE: &str = "secrets.yaml";

/// What [`carry_over_settings`] copies. The telemetry log stays behind.
const CARRIED_OVER: [&str; 3] = [CONFIG_FILE, STATE_FILE, GAMESTREAM_DIR];

// ============================================================
// Folders and files
// ============================================================

/// Base folder of `config.yaml` and `state.yaml`. Ignores `$XDG_CONFIG_HOME`.
fn settings_base() -> PathBuf {
    match dirs::home_dir() {
        Some(home) => home.join(".config"),
        None => PathBuf::from("/etc"),
    }
}

/// Get the default config directory path.
pub fn default_config_dir() -> PathBuf {
    settings_base().join(APP_DIR)
}

/// Get the default config file path.
pub fn default_config_path() -> PathBuf {
    default_config_dir().join(CONFIG_FILE)
}

/// Get the default state file path.
pub fn default_state_path() -> PathBuf {
    default_config_dir().join(STATE_FILE)
}

/// Folder of the GameStream client identity and the pinned host certificates.
/// Follows `$XDG_CONFIG_HOME`; `None` when there is no config folder at all.
pub fn gamestream_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|base| base.join(APP_DIR).join(GAMESTREAM_DIR))
}

/// The telemetry log. Follows `$XDG_CONFIG_HOME`.
pub fn telemetry_path() -> Option<PathBuf> {
    dirs::config_dir().map(|base| base.join(APP_DIR).join(TELEMETRY_FILE))
}

/// The app's cache folder. Follows `$XDG_CACHE_HOME`; `None` when there is
/// no cache folder at all.
pub fn cache_dir() -> Option<PathBuf> {
    dirs::cache_dir().map(|base| base.join(APP_DIR))
}

/// The private password file of the file secret store (story 9.4). Follows
/// `$XDG_CONFIG_HOME`; `None` when there is no config folder at all. It is
/// deliberately not in [`CARRIED_OVER`]: passwords are per-install and the
/// user chooses the store.
pub fn secrets_path() -> Option<PathBuf> {
    dirs::config_dir().map(|base| base.join(APP_DIR).join(SECRETS_FILE))
}

/// The directory device lock files live in: `$XDG_RUNTIME_DIR/project-x/claims`,
/// falling back to `/tmp/project-x-<uid>/claims` when the runtime dir is
/// unset or empty (cron, bare TTYs, ...).
///
/// This deliberately keeps the old name. The locks only work while every
/// running copy looks in the same folder, so moving it would let an old
/// Project X AppImage and Pouncelot open the same capture card or CH9329
/// port. Move it once no old AppImage is in use.
pub(crate) fn claims_dir() -> PathBuf {
    let uid = unsafe { libc::getuid() };
    claims_dir_for(std::env::var("XDG_RUNTIME_DIR").ok().as_deref(), uid)
}

fn claims_dir_for(runtime_dir: Option<&str>, uid: u32) -> PathBuf {
    match runtime_dir {
        Some(dir) if !dir.is_empty() => Path::new(dir).join(OLD_APP_DIR).join("claims"),
        _ => PathBuf::from(format!("/tmp/{OLD_APP_DIR}-{uid}")).join("claims"),
    }
}

// ============================================================
// Environment variables
// ============================================================

/// An environment variable with its name from before the rename. The new name
/// wins; the old one still works and logs a warning once.
pub struct EnvVar {
    name: &'static str,
    old_name: &'static str,
    warned: Once,
}

/// Config file path.
pub static ENV_CONFIG: EnvVar = EnvVar::new("POUNCELOT_CONFIG", "PROJECT_X_CONFIG");
/// Use a mock capture source instead of real devices (any value).
pub static ENV_MOCK: EnvVar = EnvVar::new("POUNCELOT_MOCK", "PROJECT_X_MOCK");
/// Disables live source changes when set to exactly "0".
pub static ENV_LIVE_SOURCES: EnvVar =
    EnvVar::new("POUNCELOT_LIVE_SOURCES", "PROJECT_X_LIVE_SOURCES");
/// Runs the conversion benchmarks at startup when set to exactly "1".
pub static ENV_STARTUP_BENCHMARK: EnvVar =
    EnvVar::new("POUNCELOT_STARTUP_BENCHMARK", "PROJECT_X_STARTUP_BENCHMARK");

impl EnvVar {
    const fn new(name: &'static str, old_name: &'static str) -> Self {
        Self { name, old_name, warned: Once::new() }
    }

    /// The variable's value, or `None` when neither name is set (or the value
    /// is not valid UTF-8). Set but empty counts as set.
    pub fn get(&self) -> Option<String> {
        if let Some(value) = std::env::var_os(self.name) {
            return value.into_string().ok();
        }
        let value = std::env::var(self.old_name).ok()?;
        self.warned.call_once(|| {
            warn!("{} is the old name of {}; please use the new one", self.old_name, self.name);
        });
        Some(value)
    }
}

// ============================================================
// Carrying settings over from Project X
// ============================================================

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

    #[test]
    fn default_paths_match_the_folder_name() {
        let home = dirs::home_dir().unwrap();
        for (text, path) in [
            (DEFAULT_CONFIG_PATH, default_config_path()),
            (DEFAULT_STATE_PATH, default_state_path()),
        ] {
            assert_eq!(home.join(text.strip_prefix("~/").unwrap()), path);
        }
    }

    /// Copies built before the rename look in exactly these folders.
    #[test]
    fn lock_folder_keeps_the_path_old_copies_use() {
        assert_eq!(
            claims_dir_for(Some("/run/user/1000"), 1000),
            Path::new("/run/user/1000/project-x/claims")
        );
        assert_eq!(claims_dir_for(None, 1000), Path::new("/tmp/project-x-1000/claims"));
        assert_eq!(claims_dir_for(Some(""), 1000), Path::new("/tmp/project-x-1000/claims"));
    }

    /// Only that the folder ends with the app name when there is one.
    #[test]
    fn cache_dir_ends_with_the_app_folder() {
        if let Some(cache) = cache_dir() {
            assert_eq!(cache.file_name().and_then(|name| name.to_str()), Some(APP_DIR));
        }
    }

    #[test]
    fn new_environment_names_win_and_old_ones_still_work() {
        for (var, new, old) in [
            (&ENV_CONFIG, "POUNCELOT_CONFIG", "PROJECT_X_CONFIG"),
            (&ENV_MOCK, "POUNCELOT_MOCK", "PROJECT_X_MOCK"),
            (&ENV_LIVE_SOURCES, "POUNCELOT_LIVE_SOURCES", "PROJECT_X_LIVE_SOURCES"),
            (&ENV_STARTUP_BENCHMARK, "POUNCELOT_STARTUP_BENCHMARK", "PROJECT_X_STARTUP_BENCHMARK"),
        ] {
            std::env::remove_var(new);
            std::env::remove_var(old);
            assert_eq!(var.get(), None);
            std::env::set_var(old, "old");
            assert_eq!(var.get().as_deref(), Some("old"));
            std::env::set_var(new, "new");
            assert_eq!(var.get().as_deref(), Some("new"));
            std::env::remove_var(old);
            assert_eq!(var.get().as_deref(), Some("new"));
            std::env::remove_var(new);
        }
    }
}
