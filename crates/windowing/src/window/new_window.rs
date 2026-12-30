//! Opening a source in a new window (ticket 11).
//!
//! A second Pouncelot copy is started by re-running the current program
//! (the AppImage when one is running, else the executable itself) with
//! `--source <name> --picked`. The new copy opens on that source and does
//! not write `state.yaml`, so the original window keeps the remembered
//! feed. `--picked` marks the start-up as a pick (task G): the new copy
//! arms the auto-control wish for the source once its picture is there.
//!
//! The child is spawned and reaped on a short-lived named thread: the
//! winit event-loop callback must never block, and `child.wait()` on the
//! main thread would do the same.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use log::{error, info};

/// Build the command that opens `source` in a new Pouncelot window.
///
/// The program is `$APPIMAGE` when it is set and non-empty (running as an
/// AppImage — relaunching the AppImage keeps the mount and the runtime
/// consistent), otherwise `current_exe`. The child gets `--source <source>`
/// and `--picked` (task G: this start-up is a pick, so the child arms the
/// auto-control wish for that source), inherits the environment, and has
/// its stdin/stdout nulled and stderr inherited so anything it prints still
/// reaches the user's terminal.
pub fn new_window_command(appimage: Option<OsString>, current_exe: PathBuf, source: &str) -> Command {
    let program = match appimage {
        Some(path) if !path.is_empty() => path,
        _ => OsString::from(current_exe),
    };
    let mut cmd = Command::new(program);
    cmd.arg("--source").arg(source);
    cmd.arg("--picked");
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::inherit());
    cmd
}

/// Spawn a new Pouncelot window opening `source`, and wait for it on a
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

    // resolve_source(names, source): exact name first, then case-insensitive
    // name, then a 1-based number; anything else is unknown.
    #[test]
    fn resolve_source_table() {
        // (name, device names, source, expected index)
        let rows: &[(&str, &[&str], &str, Option<usize>)] = &[
            // Exact match wins even when another name would match case-insensitively.
            ("exact name", &["Cam Link", "elgato", "Capture 3"], "elgato", Some(1)),
            ("exact name, second entry", &["Cam Link", "elgato", "Capture 3"], "Capture 3", Some(2)),
            ("case-insensitive name", &["Cam Link", "Elgato 4K"], "cam link", Some(0)),
            ("case-insensitive name, upper", &["Cam Link", "Elgato 4K"], "ELGATO 4K", Some(1)),
            ("case-insensitive name, mixed", &["Cam Link", "Elgato 4K"], "eLgAtO 4k", Some(1)),
            ("one-based number", &["a", "b", "c"], "1", Some(0)),
            ("one-based number, last", &["a", "b", "c"], "3", Some(2)),
            // Out of range and zero are unknown.
            ("zero is unknown", &["a", "b", "c"], "0", None),
            ("number past the end is unknown", &["a", "b", "c"], "4", None),
            ("unknown name", &["a", "b"], "nope", None),
            ("empty source", &["a", "b"], "", None),
            ("empty list", &[], "1", None),
            // A number-named device still resolves by name first.
            ("number-named device", &["1", "2"], "1", Some(0)),
        ];
        for (name, devices, source, expected) in rows {
            let names = name_list(devices);
            assert_eq!(resolve_source(&names, source), *expected, "{name}");
        }
    }

    // new_window_command(appimage, current_exe, source): the AppImage runs
    // when set, else the current exe; the source is always one argument, and
    // the child is always marked as a pick (task G).
    #[test]
    fn new_window_command_table() {
        // (name, appimage, current_exe, source, expected program, expected args)
        let rows: &[(&str, Option<&str>, &str, &str, &str, &[&str])] = &[
            ("AppImage set", Some("/opt/pouncelot.AppImage"), "/usr/bin/pouncelot", "Cam Link", "/opt/pouncelot.AppImage", &["--source", "Cam Link", "--picked"]),
            // Not set.
            ("falls back to current exe", None, "/usr/bin/pouncelot", "cam", "/usr/bin/pouncelot", &["--source", "cam", "--picked"]),
            // Set but empty: still the current exe.
            ("empty AppImage falls back", Some(""), "/usr/bin/pouncelot", "cam", "/usr/bin/pouncelot", &["--source", "cam", "--picked"]),
            // A source with spaces and a flag-looking word stays one argument.
            ("source with spaces is one argument", None, "/x", "My --source Card", "/x", &["--source", "My --source Card", "--picked"]),
        ];
        for (name, appimage, exe, source, program, args) in rows {
            let cmd = new_window_command(
                appimage.map(OsString::from),
                PathBuf::from(exe),
                source,
            );
            assert_eq!(cmd.get_program(), std::ffi::OsStr::new(program), "{name}: program");
            assert_eq!(
                cmd.get_args().collect::<Vec<_>>(),
                args.iter().map(OsStr::new).collect::<Vec<_>>(),
                "{name}: args"
            );
        }
    }
}