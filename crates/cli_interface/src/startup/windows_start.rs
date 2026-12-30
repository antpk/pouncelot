//! Starting without a text window on Windows. The release program has no
//! console: started from Explorer its log goes to a file, and an error that
//! stops the start is shown in a message box.

use std::fs::{self, File, OpenOptions};
use std::io::IsTerminal;
use std::os::windows::io::IntoRawHandle;

use device_manager::app_paths;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_UNKNOWN};
use windows_sys::Win32::System::Console::{
    AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
    STD_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

/// The arguments that answer in the terminal instead of opening a window.
const TERMINAL_ARGS: [&str; 7] = [
    "--help",
    "-h",
    "--version",
    "-V",
    "--list-devices",
    "--benchmark",
    "--generate-config",
];

fn answers_in_terminal(args: &[String]) -> bool {
    args.get(1).is_some_and(|arg| arg == "pair")
        || args.iter().skip(1).any(|arg| TERMINAL_ARGS.contains(&arg.as_str()))
}

/// Whether output to `which` arrives anywhere: a console, a file or a pipe.
fn is_open(which: STD_HANDLE) -> bool {
    // SAFETY: no pointers; GetFileType answers UNKNOWN for a bad handle.
    unsafe { GetFileType(GetStdHandle(which)) != FILE_TYPE_UNKNOWN }
}

/// Send output to `file`. The handle stays open until the program ends.
fn redirect(which: STD_HANDLE, file: File) {
    // SAFETY: the handle is valid and owned by nobody else from here on.
    unsafe { SetStdHandle(which, file.into_raw_handle() as HANDLE) };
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
    if answers_in_terminal(args) {
        // SAFETY: no pointers; fails harmlessly without a parent console.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
        for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            if !is_open(which) {
                if let Ok(console) = OpenOptions::new().read(true).write(true).open("CONOUT$") {
                    redirect(which, console);
                }
            }
        }
        return false;
    }
    if is_open(STD_ERROR_HANDLE) {
        return false;
    }
    match open_log(args.iter().any(|arg| arg == "--source")) {
        Ok(file) => {
            redirect(STD_ERROR_HANDLE, file);
            true
        }
        Err(_) => false,
    }
}

/// Show an error that stops the start, unless a terminal already shows it.
pub fn show_error(text: &str) {
    if std::io::stderr().is_terminal() {
        return;
    }
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, title) = (wide(text), wide("Pouncelot"));
    // SAFETY: both texts end with a zero and live until the box is closed.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_command_line_uses_answer_in_the_terminal() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert!(answers_in_terminal(&args(&["pouncelot", "pair", "host"])));
        assert!(answers_in_terminal(&args(&["pouncelot", "--help"])));
        assert!(answers_in_terminal(&args(&["pouncelot", "--version"])));
        assert!(answers_in_terminal(&args(&["pouncelot", "-V"])));
        assert!(!answers_in_terminal(&args(&["pouncelot"])));
        assert!(!answers_in_terminal(&args(&["pouncelot", "--source", "pair"])));
    }
}
