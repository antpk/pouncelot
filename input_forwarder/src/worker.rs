//! Worker thread that handles serial communication with the CH9329 device.
//!
//! The worker receives commands via a crossbeam-channel `Receiver` and
//! translates them into CH9329 protocol frames sent over UART.

use std::fmt;

use crossbeam_channel::{Receiver, Sender};
use log::{debug, error, info, warn};
use serialport::SerialPort;

use crate::commands::{CH9329Message, Command, CommandResult};
use crate::protocol;

/// Background worker responsible for serial communication with a CH9329 device.
///
/// The worker runs in its own thread, reads commands from a crossbeam channel,
/// builds CH9329 protocol frames, and writes them to the serial port.
///
/// # Construction
///
/// Use [`Worker::new`] which returns both the `Worker` (holding the receiver)
/// and a `Sender` for the caller to dispatch commands.
pub struct Worker {
    /// Path to the serial port device (e.g., "/dev/ttyUSB0").
    serial_path: String,
    /// Channel for receiving commands from the control plane.
    rx: Receiver<CH9329Message>,
    /// Shared reference to the open serial port (None until connected).
    port: Option<Box<dyn SerialPort>>,
}

impl fmt::Debug for Worker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Worker")
            .field("serial_path", &self.serial_path)
            .field("port_connected", &self.port.is_some())
            .finish()
    }
}

impl Worker {
    /// Create a new worker and return it along with the channel `Sender` for sending commands.
    ///
    /// The worker is created but not yet running — call [`Worker::run`] to start
    /// the background serial processing thread, or pass this back to the caller
    /// to manage lifecycle externally.
    pub fn new(serial_path: &str) -> (Self, Sender<CH9329Message>) {
        let (tx, rx) = crossbeam_channel::bounded(32);
        (
            Self {
                serial_path: serial_path.to_string(),
                rx,
                port: None,
            },
            tx,
        )
    }

    /// Open the serial port and enter the main command-processing loop.
    ///
    /// This method blocks until the channel is closed or a fatal error occurs.
    /// It consumes `self` and runs the serial communication loop in the
    /// calling thread. Spawn this on a background thread via `std::thread::spawn`.
    pub fn run(self) {
        info!("Worker starting for {}", self.serial_path);

        // Open serial port with CH9329 recommended settings
        let result = serialport::new(&self.serial_path, protocol::BAUD_RATE)
            .timeout(std::time::Duration::from_millis(100))
            .open();

        match result {
            Ok(port) => {
                info!("Serial port opened: {}", self.serial_path);
                self.handle_loop(port);
            }
            Err(e) => {
                error!("Failed to open serial port {}: {}", self.serial_path, e);
                loop {
                    // Wait for disconnect or shutdown signal
                    if self.rx.recv().is_err() {
                        break;
                    }
                }
            }
        }
    }

    /// Main command-processing loop after the serial port is open.
    fn handle_loop(mut self, port: Box<dyn SerialPort>) {
        self.port = Some(port);

        loop {
            match self.rx.recv() {
                Ok(msg) => {
                    debug!("Worker received command: {} (id={})", msg.command, msg.id);
                    let result = self.dispatch_command(&msg.command);
                    debug!(
                        "Command {} (id={}) completed with: {}",
                        msg.command,
                        msg.id,
                        result
                    );
                }
                Err(_) => {
                    // Channel closed — exit the worker loop
                    info!("Worker channel closed, shutting down");
                    break;
                }
            }
        }

        // Close port on shutdown
        if let Some(ref mut p) = self.port {
            if let Err(e) = p.flush() {
                warn!("Error flushing serial port on shutdown: {}", e);
            }
            debug!("Serial port closed");
        }
    }

    /// Dispatch a single command to the CH9329 protocol handler.
    fn dispatch_command(&mut self, cmd: &Command) -> CommandResult {
        let port = match &mut self.port {
            Some(p) => p,
            None => return CommandResult::NotConnected,
        };

        match cmd {
            Command::Connect(path) => {
                info!("Received Connect command for {}", path);
                if path.as_str() == self.serial_path {
                    debug!("Already connected to {}", path);
                    return CommandResult::Ok;
                }
                // Close current port and open new one
                let mut new_port = match serialport::new(path, protocol::BAUD_RATE)
                    .timeout(std::time::Duration::from_millis(100))
                    .open()
                {
                    Ok(p) => p,
                    Err(e) => {
                        error!("Failed to connect to {}: {}", path, e);
                        return CommandResult::WriteError(format!("Connect failed: {}", e));
                    }
                };
                if let Err(e) = new_port.flush() {
                    warn!("Error flushing port on reconnect: {}", e);
                }
                self.port = Some(new_port);
                self.serial_path.clone_from(path);
                CommandResult::Ok
            }
            Command::Disconnect => {
                info!("Received Disconnect command");
                if let Err(e) = port.flush() {
                    warn!("Error flushing port on disconnect: {}", e);
                }
                // Keep the port open but signal intent to disconnect.
                // The actual close happens when the worker thread ends.
                self.port = None;
                CommandResult::Ok
            }
            Command::SendKeys { key_code, modifier } => {
                let frame = build_keyboard_frame(*key_code, *modifier);
                if port.write_all(&frame).is_err() {
                    return CommandResult::WriteError(
                        "Failed to send keyboard command".to_string(),
                    );
                }
                CommandResult::Ok
            }
            Command::ReleaseKeys => {
                let frame = build_release_keys_frame();
                if port.write_all(&frame).is_err() {
                    return CommandResult::WriteError(
                        "Failed to send release command".to_string(),
                    );
                }
                CommandResult::Ok
            }
        }
    }

    /// Get the path of the connected serial port, if any.
    pub fn serial_path(&self) -> &str {
        &self.serial_path
    }

    /// Check whether the worker has an open connection.
    pub fn is_connected(&self) -> bool {
        self.port.is_some()
    }
}

/// Build a CH9329 keyboard press frame for a single key code.
fn build_keyboard_frame(key_code: u8, modifier: u8) -> Vec<u8> {
    // Keyboard press frame: HEAD(2) + ADDR(1) + LEN(1) + CMD(1) + MODIFIER(1) + KEYCODE(1)
    let data_len = 2;
    let mut frame = vec![0u8; protocol::FRAME_HEADER_SIZE + data_len];
    protocol::build_header(&mut frame, protocol::ADDR_HOST, protocol::CMD_KEYBOARD_PRESS, data_len);
    frame[protocol::IDX_DATA] = modifier;
    frame[protocol::IDX_DATA + 1] = key_code;
    // Compute and append checksum
    let checksum = protocol::compute_checksum(&frame);
    frame.push((checksum >> 8) as u8);
    frame.push((checksum & 0xFF) as u8);
    frame
}

/// Build a CH9329 release-all-keys frame.
fn build_release_keys_frame() -> Vec<u8> {
    // Release keys frame: HEAD(2) + ADDR(1) + LEN(1) + CMD(1)
    let data_len = 0;
    let mut frame = vec![0u8; protocol::FRAME_HEADER_SIZE + data_len];
    protocol::build_header(&mut frame, protocol::ADDR_HOST, protocol::CMD_KEYBOARD_RELEASE, data_len);
    // Compute and append checksum
    let checksum = protocol::compute_checksum(&frame);
    frame.push((checksum >> 8) as u8);
    frame.push((checksum & 0xFF) as u8);
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_keyboard_frame_structure() {
        let frame = build_keyboard_frame(0x1A, 0x00);
        // FRAME_HEADER_SIZE (6) + 2 data bytes = 7, then +2 checksum = 9
        assert!(
            frame.len() == protocol::FRAME_HEADER_SIZE + 2 + protocol::CHECKSUM_SIZE,
            "Frame length mismatch: got {}", frame.len()
        );
        assert_eq!(frame[protocol::IDX_HEAD_HIGH], protocol::HEAD_HIGH);
        assert_eq!(frame[protocol::IDX_HEAD_LOW], protocol::HEAD_LOW);
        assert_eq!(frame[protocol::IDX_ADDR], protocol::ADDR_HOST);
        assert_eq!(frame[protocol::IDX_CMD], protocol::CMD_KEYBOARD_PRESS);
        assert_eq!(frame[protocol::IDX_DATA], 0x00); // modifier
        assert_eq!(frame[protocol::IDX_DATA + 1], 0x1A); // key code
    }

    #[test]
    fn test_build_release_keys_frame_structure() {
        let frame = build_release_keys_frame();
        // FRAME_HEADER_SIZE (6) + 0 data bytes + 2 checksum = 8
        assert!(
            frame.len() == protocol::FRAME_HEADER_SIZE + protocol::CHECKSUM_SIZE,
            "Frame length mismatch: got {}", frame.len()
        );
        assert_eq!(frame[protocol::IDX_HEAD_HIGH], protocol::HEAD_HIGH);
        assert_eq!(frame[protocol::IDX_HEAD_LOW], protocol::HEAD_LOW);
        assert_eq!(frame[protocol::IDX_ADDR], protocol::ADDR_HOST);
        assert_eq!(frame[protocol::IDX_LEN], 0);
        assert_eq!(frame[protocol::IDX_CMD], protocol::CMD_KEYBOARD_RELEASE);
    }

    #[test]
    fn test_is_valid_header() {
        let mut buf = vec![0u8; protocol::FRAME_HEADER_SIZE + 4];
        protocol::build_header(&mut buf, protocol::ADDR_HOST, 0x00, 0);
        assert!(protocol::is_valid_header(&buf));

        // Corrupt header
        buf[protocol::IDX_HEAD_HIGH] = 0xFF;
        assert!(!protocol::is_valid_header(&buf));
    }

    #[test]
    fn test_compute_checksum_deterministic() {
        // Verify build_keyboard_frame correctly computes and stores the checksum.
        // The checksum covers bytes from index 2 (ADDR) through end of data.
        let frame = build_keyboard_frame(0x1A, 0x00);
        assert_eq!(frame.len(), 9); // 6 header + 2 data + 2 checksum
        // The checksum covers bytes 2..7 (ADDR + LEN + CMD + DATA)
        let mut expected_sum: u16 = 0;
        for &b in &frame[2..7] {
            expected_sum = expected_sum.wrapping_add(b as u16);
        }
        let stored = (frame[frame.len() - 2] as u16) << 8 | frame[frame.len() - 1] as u16;
        assert_eq!(expected_sum, stored);
    }

    #[test]
    fn test_command_display_connect() {
        let cmd = Command::Connect("/dev/ttyUSB0".to_string());
        assert_eq!(format!("{}", cmd), "Connect(/dev/ttyUSB0)");
    }

    #[test]
    fn test_command_display_send_keys() {
        let cmd = Command::SendKeys {
            key_code: 0x1A,
            modifier: 0x02,
        };
        assert_eq!(format!("{}", cmd), "SendKeys(key=0x1A, mod=0x02)");
    }

    #[test]
    fn test_ch9329_message_new() {
        let msg = CH9329Message::new(Command::Disconnect);
        assert_eq!(msg.id, 0);
        assert!(matches!(msg.command, Command::Disconnect));
    }

    #[test]
    fn test_ch9329_message_with_id() {
        let msg = CH9329Message::with_id(42, Command::SendKeys { key_code: 0x01, modifier: 0x00 });
        assert_eq!(msg.id, 42);
        assert!(matches!(&msg.command, Command::SendKeys { key_code, .. } if *key_code == 0x01));
    }
}
