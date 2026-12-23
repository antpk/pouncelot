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

use std::path::{Path, PathBuf};
use std::sync::Once;

use log::warn;

/// Name of the app's folder inside a base config folder.
pub const APP_DIR: &str = "pouncelot";

/// The window's app ID: the Wayland `app_id` and the X11 `WM_CLASS` of the
/// main window. It must equal the name of the app's `.desktop` file (without
/// the `.desktop` suffix), so desktops can match the window to its icon.
pub const APP_ID: &str = "pouncelot";

/// The app's name as people read it. The window title when none is configured.
pub const APP_NAME: &str = "Pouncelot";

/// The folder name used while the app was called Project X.
pub(crate) const OLD_APP_DIR: &str = "project-x";

/// The default path for the device configuration file.
pub const DEFAULT_CONFIG_PATH: &str = "~/.config/pouncelot/config.yaml";

/// Default path for the state file.
pub const DEFAULT_STATE_PATH: &str = "~/.config/pouncelot/state.yaml";

pub(crate) const CONFIG_FILE: &str = "config.yaml";
pub(crate) const STATE_FILE: &str = "state.yaml";
pub(crate) const GAMESTREAM_DIR: &str = "gamestream";
const TELEMETRY_FILE: &str = "telemetry.jsonl";
const SECRETS_FILE: &str = "secrets.yaml";

// ============================================================
// Folders and files
// ============================================================

/// Base folder of `config.yaml` and `state.yaml`. Ignores `$XDG_CONFIG_HOME`.
pub(crate) fn settings_base() -> PathBuf {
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
/// deliberately not carried over: passwords are per-install and the user
/// chooses the store.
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

#[cfg(target_os = "linux")]
pub use crate::carry_over::{carry_over_settings, CarryOverError};

/// Project X only ran on Linux, so there is nothing to copy.
#[cfg(not(target_os = "linux"))]
pub fn carry_over_settings() -> Result<(), std::convert::Infallible> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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