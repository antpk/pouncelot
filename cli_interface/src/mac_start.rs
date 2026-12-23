//! Starting as Pouncelot.app on a Mac. An app has no terminal: its log goes to
//! a file, and an error that stops the start is shown in an alert.

use std::fs::{self, File, OpenOptions};
use std::io::IsTerminal;
use std::os::fd::AsRawFd;

use device_manager::app_paths;

/// Whether this program runs from inside an app, not from a terminal.
fn started_as_app() -> bool {
    !std::io::stderr().is_terminal()
        && std::env::current_exe()
            .is_ok_and(|path| path.to_string_lossy().contains(".app/Contents/MacOS/"))
}

fn open_log(second_window: bool) -> std::io::Result<File> {
    let folder = app_paths::default_config_dir();
    fs::create_dir_all(&folder)?;
    let path = folder.join("pouncelot.log");
    if !second_window {
        // A new log for every start; a second window adds to it.
        File::create(&path)?;
    }
    OpenOptions::new().append(true).open(&path)
}

/// Call first, before the logger. Returns true when the log goes to the file.
pub fn prepare(args: &[String]) -> bool {
    if !started_as_app() {
        return false;
    }
    let Ok(log) = open_log(args.iter().any(|arg| arg == "--source")) else {
        return false;
    };
    // SAFETY: both numbers are open files; dup2 makes 2 a copy of the log.
    unsafe { libc::dup2(log.as_raw_fd(), libc::STDERR_FILENO) >= 0 }
}

/// Show an error that stops the start, unless a terminal already shows it.
pub fn show_error(text: &str) {
    if !started_as_app() {
        return;
    }
    // The text is an argument, so nothing in it is run.
    let _ = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", "on run argv", "-e", "display alert \"Pouncelot\" message (item 1 of argv)"])
        .args(["-e", "end run", text])
        .status();
}
