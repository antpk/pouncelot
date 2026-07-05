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
}

impl std::error::Error for KvmError {}

impl fmt::Display for KvmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KvmError::SerialPortOpen(path) => {
                write!(
                    f,
                    "Failed to open serial port {} — verify CH9329 is connected",
                    path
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
        }
    }
}
