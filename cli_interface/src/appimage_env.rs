//! Inside the AppImage, the SPICE library's GLib and GStreamer must not load
//! plugins of the host system: they would come from a different glibc and
//! crash the library. The variables below point them at an empty folder
//! instead, and keep the GStreamer registry inside the app's own cache.

use std::path::{Path, PathBuf};

/// One environment change [`apply`] makes at startup.
#[derive(Debug, PartialEq)]
pub enum EnvChange {
    Set(&'static str, PathBuf),
    Remove(&'static str),
}

/// The changes that keep the SPICE library's GLib and GStreamer off host
/// plugins, or none when the program does not run from its own AppImage.
///
/// Pure: no environment is read or changed here. Empty unless `exe` lies
/// inside `appdir` (an absolute path other than `/`), because `APPDIR` can be
/// inherited from another AppImage. Otherwise the three plugin folders point
/// at `none = appdir/usr/lib/pouncelot-no-plugins`, `GIO_EXTRA_MODULES` goes
/// away, and the GStreamer registry moves into the app's cache folder. The
/// changes are always made, even when a variable is already set: a window
/// started from this process inherits its environment.
pub fn plugin_env(exe: &Path, appdir: Option<&Path>, cache: &Path) -> Vec<EnvChange> {
    let Some(dir) = appdir.filter(|dir| dir.is_absolute() && *dir != Path::new("/")) else {
        return Vec::new();
    };
    if !exe.starts_with(dir) {
        return Vec::new();
    }
    let none = dir.join("usr/lib/pouncelot-no-plugins");
    vec![
        EnvChange::Set("GIO_MODULE_DIR", none.clone()),
        EnvChange::Set("GST_PLUGIN_SYSTEM_PATH_1_0", none.clone()),
        EnvChange::Set("GST_PLUGIN_PATH_1_0", none),
        EnvChange::Remove("GIO_EXTRA_MODULES"),
        EnvChange::Set("GST_REGISTRY_1_0", cache.join("gstreamer-registry.bin")),
    ]
}

/// Call first in main, before the logger and before any thread: changing the
/// environment is only safe while there is one thread.
///
/// Does nothing when the program does not run from its own AppImage, when the
/// executable or `APPDIR` cannot be resolved, or on other systems. Never
/// logs: the logger does not run yet.
#[cfg(unix)]
pub fn apply() {
    let Ok(exe) = std::env::current_exe().and_then(|path| path.canonicalize()) else {
        return;
    };
    let appdir = std::env::var_os("APPDIR")
        .map(PathBuf::from)
        .and_then(|dir| dir.canonicalize().ok());
    // Outside the AppImage nothing changes, and no folder is made either.
    if plugin_env(&exe, appdir.as_deref(), Path::new(".")).is_empty() {
        return;
    }
    let cache = cache_folder();
    let cache_ref = cache.as_deref().unwrap_or(Path::new("."));
    let mut changes = plugin_env(&exe, appdir.as_deref(), cache_ref);
    if cache.is_none() {
        // No private folder for the registry: leave the user's alone.
        changes.retain(|change| !matches!(change, EnvChange::Set("GST_REGISTRY_1_0", _)));
    }
    for change in &changes {
        match change {
            EnvChange::Set(name, value) => std::env::set_var(name, value),
            EnvChange::Remove(name) => std::env::remove_var(name),
        }
    }
}

/// On other systems there is no AppImage to protect against.
#[cfg(not(unix))]
pub fn apply() {}

/// Where the GStreamer registry goes: the app's cache folder, or a private
/// folder in the temp dir when there is none. `None` when even that cannot be
/// made, in which case the registry change is left out.
#[cfg(unix)]
fn cache_folder() -> Option<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;

    if let Some(cache) = device_manager::app_paths::cache_dir() {
        return Some(cache);
    }
    let dir = std::env::temp_dir().join(format!("pouncelot-{}", std::process::id()));
    // Fails when the folder is already there: in a shared temp dir another
    // user may have put it, with a registry of their own plugins inside.
    std::fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
    Some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "/tmp/.mount_pouncelot/usr/bin/pouncelot";
    const APPDIR: &str = "/tmp/.mount_pouncelot";
    const CACHE: &str = "/home/user/.cache/pouncelot";
    const NONE: &str = "/tmp/.mount_pouncelot/usr/lib/pouncelot-no-plugins";

    #[test]
    fn no_appdir_changes_nothing() {
        assert_eq!(plugin_env(Path::new(EXE), None, Path::new(CACHE)), Vec::new());
    }

    #[test]
    fn appdir_of_another_appimage_changes_nothing() {
        let exe = Path::new(EXE);
        let other = Path::new("/tmp/.mount_other-1234");
        assert_eq!(plugin_env(exe, Some(other), Path::new(CACHE)), Vec::new());
    }

    #[test]
    fn appdir_root_changes_nothing() {
        let exe = Path::new("/usr/bin/pouncelot");
        assert_eq!(plugin_env(exe, Some(Path::new("/")), Path::new(CACHE)), Vec::new());
    }

    #[test]
    fn relative_appdir_changes_nothing() {
        let appdir = Path::new("relative/appdir");
        assert_eq!(plugin_env(Path::new(EXE), Some(appdir), Path::new(CACHE)), Vec::new());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_right_appdir_sets_all_five_changes() {
        let expected = vec![
            EnvChange::Set("GIO_MODULE_DIR", PathBuf::from(NONE)),
            EnvChange::Set("GST_PLUGIN_SYSTEM_PATH_1_0", PathBuf::from(NONE)),
            EnvChange::Set("GST_PLUGIN_PATH_1_0", PathBuf::from(NONE)),
            EnvChange::Remove("GIO_EXTRA_MODULES"),
            EnvChange::Set("GST_REGISTRY_1_0", PathBuf::from(CACHE).join("gstreamer-registry.bin")),
        ];
        assert_eq!(plugin_env(Path::new(EXE), Some(Path::new(APPDIR)), Path::new(CACHE)), expected);
    }
}