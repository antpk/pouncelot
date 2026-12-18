//! Opening a source in a new window (ticket 11).
//!
//! A second Project X copy is started by re-running the current program
//! (the AppImage when one is running, else the executable itself) with
//! `--source <name>`. The new copy opens on that source and does not
//! write `state.yaml`, so the original window keeps the remembered feed.
//!
//! The child is spawned and reaped on a short-lived named thread: the
//! winit event-loop callback must never block, and `child.wait()` on the
//! main thread would do the same.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use log::{error, info};

/// Build the command that opens `source` in a new Project X window.
///
/// The program is `$APPIMAGE` when it is set and non-empty (running as an
/// AppImage — relaunching the AppImage keeps the mount and the runtime
/// consistent), otherwise `current_exe`. The child gets `--source <source>`,
/// inherits the environment, and has its stdin/stdout nulled and stderr
/// inherited so anything it prints still reaches the user's terminal.
pub fn new_window_command(appimage: Option<OsString>, current_exe: PathBuf, source: &str) -> Command {
    let program = match appimage {
        Some(path) if !path.is_empty() => path,
        _ => OsString::from(current_exe),
    };
    let mut cmd = Command::new(program);
    cmd.arg("--source").arg(source);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::inherit());
    cmd
}

/// Spawn a new Project X window opening `source`, and wait for it on a
/// short-lived named thread so the process is reaped without blocking the
/// caller (the winit event loop). Errors are logged, never propagated: a
/// failed second window must not disturb this one.
pub fn spawn_new_window(source: &str) {
    let current_exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(e) => {
            error!("Cannot determine the executable path for a new window: {e}");
            return;
        }
    };
    let appimage = std::env::var_os("APPIMAGE");
    let mut cmd = new_window_command(appimage, current_exe, source);
    // The thread outlives this call: own the name it logs.
    let source = source.to_string();
    std::thread::Builder::new()
        .name("new-window".to_string())
        .spawn(move || match cmd.status() {
            Ok(status) => info!("New window for source {source:?} exited: {status}"),
            Err(e) => error!("Failed to start a new window for source {source:?}: {e}"),
        })
        .map(|_| ())
        .unwrap_or_else(|e| error!("Failed to spawn the new-window thread: {e}"));
}

/// Resolve a `--source` argument to an index into the runtime device list
/// (the enabled devices the window uses, in config order).
///
/// Matching order: exact name, then case-insensitive name, then a 1-based
/// device number. Returns `None` when nothing matches — the caller then
/// warns and falls back to the remembered feed from `state.yaml`.
pub fn resolve_source(names: &[String], source: &str) -> Option<usize> {
    if let Some(index) = names.iter().position(|n| n == source) {
        return Some(index);
    }
    if let Some(index) = names.iter().position(|n| n.eq_ignore_ascii_case(source)) {
        return Some(index);
    }
    let number: usize = source.trim().parse().ok()?;
    if number >= 1 && number <= names.len() {
        Some(number - 1)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn name_list(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn resolve_source_matches_exact_name_first() {
        let names = name_list(&["Cam Link", "elgato", "Capture 3"]);
        // Exact match wins even when another name would match case-insensitively.
        assert_eq!(resolve_source(&names, "elgato"), Some(1));
        assert_eq!(resolve_source(&names, "Capture 3"), Some(2));
    }

    #[test]
    fn resolve_source_falls_back_to_case_insensitive_name() {
        let names = name_list(&["Cam Link", "Elgato 4K"]);
        assert_eq!(resolve_source(&names, "cam link"), Some(0));
        assert_eq!(resolve_source(&names, "ELGATO 4K"), Some(1));
        assert_eq!(resolve_source(&names, "eLgAtO 4k"), Some(1));
    }

    #[test]
    fn resolve_source_accepts_one_based_numbers() {
        let names = name_list(&["a", "b", "c"]);
        assert_eq!(resolve_source(&names, "1"), Some(0));
        assert_eq!(resolve_source(&names, "3"), Some(2));
        // Out of range and zero are unknown.
        assert_eq!(resolve_source(&names, "0"), None);
        assert_eq!(resolve_source(&names, "4"), None);
    }

    #[test]
    fn resolve_source_rejects_unknown_values() {
        let names = name_list(&["a", "b"]);
        assert_eq!(resolve_source(&names, "nope"), None);
        assert_eq!(resolve_source(&names, ""), None);
        assert_eq!(resolve_source(&[], "1"), None);
        // A number-named device still resolves by name first.
        let named = name_list(&["1", "2"]);
        assert_eq!(resolve_source(&named, "1"), Some(0));
    }

    #[test]
    fn command_uses_the_appimage_when_set() {
        let cmd = new_window_command(
            Some(OsString::from("/opt/project-x.AppImage")),
            PathBuf::from("/usr/bin/project-x"),
            "Cam Link",
        );
        assert_eq!(cmd.get_program(), std::ffi::OsStr::new("/opt/project-x.AppImage"));
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [OsStr::new("--source"), OsStr::new("Cam Link")]
        );
    }

    #[test]
    fn command_falls_back_to_current_exe() {
        // Not set.
        let cmd = new_window_command(None, PathBuf::from("/usr/bin/project-x"), "cam");
        assert_eq!(cmd.get_program(), std::ffi::OsStr::new("/usr/bin/project-x"));
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [OsStr::new("--source"), OsStr::new("cam")]
        );
        // Set but empty: still the current exe.
        let cmd = new_window_command(Some(OsString::new()), PathBuf::from("/usr/bin/project-x"), "cam");
        assert_eq!(cmd.get_program(), std::ffi::OsStr::new("/usr/bin/project-x"));
    }

    #[test]
    fn command_passes_the_source_as_one_argument() {
        let cmd = new_window_command(None, PathBuf::from("/x"), "My --source Card");
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args, [OsStr::new("--source"), OsStr::new("My --source Card")]);
    }
}