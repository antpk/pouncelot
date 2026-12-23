//! Structured error types for the CH9329 input forwarder.
//!
//! This module defines `KvmError` — a comprehensive error enum covering all
//! failure modes in serial communication with the CH9329 device.

use std::fmt;

/// Errors that can occur during CH9329 communication.
#[derive(Debug)]
pub enum KvmError {
    /// Serial port open failed (device not found, permission denied, etc.).
    SerialPortOpen(String),
    /// Serial port write/read failed.
    SerialPortWrite(String),
    /// ACK response from CH9329 was not received within the timeout window.
    AckTimeout,
    /// CH9329 returned an error code for a command.
    AckError {
        /// The command byte that triggered the error response.
        cmd: u8,
    },
    /// Protocol state was invalid (unexpected data, malformed frame, etc.).
    ProtocolInvalid(String),
    /// Payload is longer than the maximum a CH9329 frame can carry.
    /// The frame would have to be sent truncated, which corrupts the command.
    PayloadTooLong {
        /// Actual payload length in bytes.
        len: usize,
        /// Maximum payload length a frame can carry (`protocol::MAX_DATA_LEN`).
        max: usize,
    },
}

impl std::error::Error for KvmError {}

impl fmt::Display for KvmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KvmError::SerialPortOpen(path) => {
                let suggestion = probe_distro_group();
                write!(
                    f,
                    "Failed to open serial port {} — {}",
                    path, suggestion
                )
            }
            KvmError::SerialPortWrite(msg) => {
                write!(f, "Serial port write failed: {}", msg)
            }
            KvmError::AckTimeout => {
                write!(f, "CH9329 ACK response timeout (50ms exceeded)")
            }
            KvmError::AckError { cmd } => {
                write!(
                    f,
                    "CH9329 returned error for command 0x{:02X}",
                    cmd
                )
            }
            KvmError::ProtocolInvalid(msg) => {
                write!(f, "Invalid protocol state: {}", msg)
            }
            KvmError::PayloadTooLong { len, max } => {
                write!(
                    f,
                    "Payload too long: {} bytes exceeds frame data limit of {} bytes",
                    len, max
                )
            }
        }
    }
}

/// Probe the system to determine the correct serial port group and user membership.
/// Returns a human-readable suggestion string for permission errors.
pub fn probe_distro_group() -> String {
    let in_the_way = "verify CH9329 is connected and not in use by another process";
    // Only Linux gives serial ports to a group.
    if !cfg!(target_os = "linux") {
        return in_the_way.to_string();
    }

    let distro_group = detect_distro_group();
    let user_groups = get_user_groups();

    if user_groups.contains(&distro_group) {
        // User is in the right group — device might be busy or unplugged.
        return in_the_way.to_string();
    }

    format!(
        "Permission denied. Add your user to the '{}' group and re-login, or run: sudo usermod -aG {} $USER",
        distro_group, distro_group
    )
}

/// Detect which group name is used for serial port access on this distro.
/// Debian/Ubuntu use 'dialout', Arch uses 'uucp', others fall back to 'dialout'.
fn detect_distro_group() -> String {
    // Check /etc/os-release first
    if let Ok(os_release) = std::fs::read_to_string("/etc/os-release") {
        if os_release.contains("Arch") || os_release.contains("Manjaro") {
            return "uucp".to_string();
        }
    }

    // Fall back to checking /etc/group for common serial port groups
    if let Ok(group_file) = std::fs::read_to_string("/etc/group") {
        // Check in order of preference: dialout (Debian), uucp (Arch)
        for line in group_file.lines() {
            if let Some(name) = line.split(':').next() {
                if name == "uucp" {
                    return "uucp".to_string();
                }
            }
        }
    }

    // Default fallback
    "dialout".to_string()
}

/// Get the list of groups the current user belongs to.
fn get_user_groups() -> Vec<String> {
    let mut groups = Vec::new();
    if let Ok(output) = std::process::Command::new("groups").output() {
        if output.status.success() {
            if let Ok(stdout) = String::from_utf8(output.stdout) {
                for word in stdout.split_whitespace() {
                    groups.push(word.to_string());
                }
            }
        }
    }
    groups
}
