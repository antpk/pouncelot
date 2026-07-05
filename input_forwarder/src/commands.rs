//! Command types and crossbeam message definitions for worker-thread communication.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Maximum number of simultaneous key codes in a multi-key report.
pub const MAX_KEYS_PER_REPORT: usize = 6;

// Operational command IDs (not CH9329 wire protocol bytes).
#[allow(dead_code)]
const CMD_CONNECT: u8 = 0xA1;
#[allow(dead_code)]
const CMD_DISCONNECT: u8 = 0xA2;

// === Command Enum ===

/// High-level input commands that the control plane sends to the worker thread.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
    /// Establish a connection to the CH9329 device at the given serial path.
    Connect(String),
    /// Close the connection to the CH9329 device.
    Disconnect,
    /// Send a single keyboard key press event with a modifier byte.
    ///
    /// Translated to one CH9329 `SEND_KB_GENERAL_DATA` packet (modifier + key_code).
    SendKeys { key_code: u8, modifier: u8 },
    /// Send multiple simultaneous keyboard keys with a combined modifier byte.
    ///
    /// Up to 6 keys (USB HID Boot Keyboard capacity). Each key is sent as
    /// an individual CH9329 `SEND_KB_GENERAL_DATA` packet, all sharing the
    /// same modifier byte. Keys are clamped to the first 6 in the slice.
    SendKeysMulti { modifier: u8, keys: [u8; MAX_KEYS_PER_REPORT] },
    /// Release all currently pressed keys (modifiers preserved, keys zeroed).
    ///
    /// Sends a report with the same modifier byte but zeroed key codes,
    /// allowing the target system to release individual key presses while
    /// preserving active modifier state for pending actions.
    ReleaseKeys,
    /// Release all currently pressed keys and modifiers.
    ///
    /// Sends a report with zeroed modifier and all key bytes — fully resets
    /// the keyboard state on the target system.
    ReleaseAll,
    /// Send a mouse relative movement event.
    ///
    /// - `buttons`: Button state bitmask (bit 0=left, bit 1=right, bit 2=middle)
    /// - `dx`: Horizontal movement delta (-128..+127)
    /// - `dy`: Vertical movement delta (-128..+127)
    /// - `wheel`: Scroll wheel delta (signed byte)
    SendMouse { buttons: u8, dx: i8, dy: i8, wheel: i8 },
    /// Toggle input forwarding on or off.
    ///
    /// When enabled, the CH9329 passes through HID reports to the target system.
    /// When disabled, the CH9329 stops relaying input.
    ToggleForward(bool),
    /// Get device configuration (CMD_GET_PARA_CFG).
    /// Returns the 50-byte config on success.
    GetConfig,
    /// Set device configuration (CMD_SET_PARA_CFG).
    /// Takes a 50-byte configuration payload.
    SetConfig(Vec<u8>),
    /// Restore factory default configuration (CMD_SET_DEFAULT_CFG).
    SetDefaultConfig,
    /// Software reset the CH9329 chip (CMD_RESET).
    Reset,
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
            Command::ReleaseAll => write!(f, "ReleaseAll"),
            Command::SendKeysMulti { modifier, keys } => {
                let key_hex: Vec<String> = keys
                    .iter()
                    .filter(|&&k| k != 0x00)
                    .map(|&k| format!("0x{:02X}", k))
                    .collect();
                write!(
                    f,
                    "SendKeysMulti(mod=0x{:02X}, keys=[{}])",
                    modifier,
                    key_hex.join(", ")
                )
            }
            Command::SendMouse { buttons, dx, dy, wheel } => {
                write!(
                    f,
                    "SendMouse(btns=0x{:02X}, dx={}, dy={}, wheel={})",
                    buttons, dx, dy, wheel
                )
            }
            Command::ToggleForward(enabled) => {
                write!(f, "ToggleForward({})", enabled)
            }
            Command::GetConfig => write!(f, "GetConfig"),
            Command::SetConfig(payload) => {
                write!(f, "SetConfig({} bytes)", payload.len())
            }
            Command::SetDefaultConfig => write!(f, "SetDefaultConfig"),
            Command::Reset => write!(f, "Reset"),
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
