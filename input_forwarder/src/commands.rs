//! Command types and crossbeam message definitions for worker-thread communication.

use std::fmt;

use serde::{Deserialize, Serialize};

// Operational command IDs (not CH9329 wire protocol bytes).
const CMD_CONNECT: u8 = 0xA1;
const CMD_DISCONNECT: u8 = 0xA2;

// === Command Enum ===

/// High-level input commands that the control plane sends to the worker thread.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
    /// Establish a connection to the CH9329 device at the given serial path.
    Connect(String),
    /// Close the connection to the CH9329 device.
    Disconnect,
    /// Send a keyboard key press event with an optional modifier byte.
    SendKeys { key_code: u8, modifier: u8 },
    /// Release all currently pressed keys.
    ReleaseKeys,
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Command::Connect(path) => write!(f, "Connect({})", path),
            Command::Disconnect => write!(f, "Disconnect"),
            Command::SendKeys { key_code, modifier } => {
                write!(f, "SendKeys(key=0x{:02X}, mod=0x{:02X})", key_code, modifier)
            }
            Command::ReleaseKeys => write!(f, "ReleaseKeys"),
        }
    }
}

// === CH9329 Message Wrapper ===

/// A message sent over crossbeam-channel to the worker thread.
///
/// Wraps a `Command` with optional request-response correlation via an ID.
#[derive(Debug, Clone)]
pub struct CH9329Message {
    /// Opaque request identifier for correlating responses.
    pub id: u64,
    /// The command to execute.
    pub command: Command,
}

impl CH9329Message {
    /// Create a new message from a command with an auto-assigned ID.
    pub fn new(cmd: Command) -> Self {
        Self { id: 0, command: cmd }
    }

    /// Create a new message with an explicit request ID.
    pub fn with_id(id: u64, cmd: Command) -> Self {
        Self { id, command: cmd }
    }
}

/// A response from the worker thread back to the control plane.
#[derive(Debug)]
pub struct CH9329Response {
    /// The request ID this response corresponds to.
    pub id: u64,
    /// Result of the command execution.
    pub result: CommandResult,
}

/// Outcome of a `CH9329Message` command execution.
#[derive(Debug)]
pub enum CommandResult {
    /// The command executed successfully.
    Ok,
    /// The serial port is not connected.
    NotConnected,
    /// The write to the serial port failed.
    WriteError(String),
    /// An unrecognized or invalid command was received.
    InvalidCommand,
}

impl fmt::Display for CommandResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CommandResult::Ok => write!(f, "OK"),
            CommandResult::NotConnected => write!(f, "Not connected"),
            CommandResult::WriteError(msg) => write!(f, "Write error: {}", msg),
            CommandResult::InvalidCommand => write!(f, "Invalid command"),
        }
    }
}
