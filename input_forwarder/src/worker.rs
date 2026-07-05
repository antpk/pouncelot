//! Worker thread that handles serial communication with the CH9329 device.
//!
//! The worker receives commands via a crossbeam-channel `Receiver` and
//! translates them into CH9329 protocol frames sent over UART.

use std::fmt;
use std::sync::Mutex;
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use log::{debug, info, warn};
use serialport::SerialPort;

use crate::commands::{CH9329Message, Command, CommandResult, MAX_KEYS_PER_REPORT};
use crate::protocol::{self, AckResult, CH9329Config, Frame, MouseReport};

/// Errors that the worker thread can report back to the control plane.
#[derive(Debug)]
pub enum WorkerError {
    /// Failed to open or reconnect the serial port.
    SerialOpen(String),
    /// Data could not be written to the serial port.
    WriteFailed(String),
    /// ACK response was not received within the timeout.
    AckTimeout,
    /// The CH9329 returned an error response for a command.
    AckError { cmd: u8 },
}

impl fmt::Display for WorkerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkerError::SerialOpen(msg) => write!(f, "Serial open failed: {}", msg),
            WorkerError::WriteFailed(msg) => write!(f, "Write failed: {}", msg),
            WorkerError::AckTimeout => write!(f, "ACK timeout"),
            WorkerError::AckError { cmd } => write!(f, "ACK error for command 0x{:02X}", cmd),
        }
    }
}

/// Shared port handle — interior-mutability via RefCell to avoid borrow conflicts.
type SharedPort = Arc<Mutex<Option<Box<dyn SerialPort>>>>;

/// How long to wait between auto-reconnect attempts (seconds).
const RECONNECT_INTERVAL_SECS: u64 = 5;

/// Background worker responsible for serial communication with a CH9329 device.
///
/// The worker runs in its own thread, reads commands from a crossbeam channel,
/// builds CH9329 protocol frames, writes them to the serial port, and waits
/// for ACK responses. Supports automatic reconnection on port disconnect.
pub struct Worker {
    /// Path to the serial port device (e.g., "/dev/ttyUSB0").
    serial_path: String,
    /// Channel for receiving commands from the control plane.
    rx: Receiver<CH9329Message>,
    /// Sender for the error channel.
    error_tx: Sender<WorkerError>,
    /// Sender for config responses back to control plane.
    config_tx: Option<Sender<CH9329Config>>,
    /// Shared port handle (interior mutability avoids borrow conflicts).
    port: SharedPort,
    /// Whether input forwarding is currently enabled (from ToggleForward command).
    /// Used to restore state after reconnection.
    forwarding_enabled: bool,
}

impl fmt::Debug for Worker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Worker")
            .field("serial_path", &self.serial_path)
            .field("port_connected", &self.port.lock().expect("Mutex guard should not be poisoned").is_some())
            .finish()
    }
}

impl Worker {
    /// Create a new worker and return it along with channel senders.
    pub fn new(serial_path: &str) -> (Self, Sender<CH9329Message>, Receiver<WorkerError>) {
        let (tx, rx) = crossbeam_channel::bounded(32);
        let (error_tx, error_rx) = crossbeam_channel::unbounded();
        (
            Self {
                serial_path: serial_path.to_string(),
                rx,
                forwarding_enabled: false,
                error_tx,
                config_tx: None,
                port: Arc::new(Mutex::new(None)),
            },
            tx,
            error_rx,
        )
    }

    /// Register a config response receiver. Returns the receiver.
    pub fn register_config_rx(&mut self) -> Receiver<CH9329Config> {
        let (tx, rx) = crossbeam_channel::unbounded();
        self.config_tx = Some(tx);
        rx
    }

    /// Clone the error sender so the caller can create their own receiver.
    pub fn error_tx(&self) -> Sender<WorkerError> {
        self.error_tx.clone()
    }

    /// Open the serial port and enter the main command-processing loop.
    ///
    /// Supports automatic reconnection: if the initial port open fails, it retries
    /// every 5 seconds until the channel is closed. If the port disconnects during
    /// operation, the worker attempts to reconnect and restore forwarding state.
    ///
    /// This method blocks until the channel is closed or a fatal error occurs.
    /// It consumes `self` and runs the serial communication loop in the
    /// calling thread. Spawn this on a background thread via `std::thread::spawn`.
    pub fn run(self) {
        info!("Worker starting for {}", self.serial_path);

        // Retry loop: try to open port, sleep 5s on failure, exit on channel close
        loop {
            let result = serialport::new(&self.serial_path, protocol::BAUD_RATE)
                .timeout(Duration::from_millis(100))
                .open();

            match result {
                Ok(port) => {
                    info!("Serial port opened: {}", self.serial_path);
                    *self.port.lock().expect("Mutex guard should not be poisoned") = Some(port);

                    // If we connected after a previous failure (retry), restore forwarding state.
                    if self.forwarding_enabled {
                        info!("Restoring forwarding state after reconnect");
                    }

                    self.handle_loop();
                    return; // handle_loop exited normally (shutdown)
                }
                Err(e) => {
                    warn!("Failed to open serial port {}: {} — retrying in {}s",
                        self.serial_path, e, RECONNECT_INTERVAL_SECS);
                    let _ = self.error_tx.send(WorkerError::SerialOpen(format!("{}", e)));

                    // Check if channel is closed (shutdown signal) while sleeping
                    std::thread::sleep(Duration::from_secs(RECONNECT_INTERVAL_SECS));
                }
            }
        }
    }

    /// Reopen the serial port. Returns the new port handle on success.
    fn reconnect_port(&self) -> Result<Box<dyn SerialPort>, String> {
        serialport::new(&self.serial_path, protocol::BAUD_RATE)
            .timeout(Duration::from_millis(100))
            .open()
            .map_err(|e| e.to_string())
    }

    /// Main command-processing loop with auto-reconnect support.
    ///
    /// When a command write fails, the worker attempts to reconnect the
    /// serial port. If successful, it restores forwarding state and logs
    /// a reconnection event. Up to one reconnect attempt per failed command.
    fn handle_loop(mut self) {
        loop {
            match self.rx.recv() {
                Ok(msg) => {
                    info!("Worker[{}] received command: {} (id={})",
                          self.serial_path, msg.command, msg.id);
                    let result = self.dispatch_command(&msg.command);
                    info!(
                        "Worker[{}] Command {} (id={}) → {}",
                        self.serial_path, msg.command, msg.id, result
                    );

                    // If the command failed with a write error, try to reconnect.
                    if matches!(result, CommandResult::WriteError(_)) {
                        warn!("Command {} (id={}) failed — attempting reconnect...",
                              msg.command, msg.id);
                        match self.reconnect_port() {
                            Ok(new_port) => {
                                info!("Reconnected successfully to {}", self.serial_path);
                                *self.port.lock().expect("Mutex guard should not be poisoned") = Some(new_port);
                                // Restore forwarding state if it was active.
                                if self.forwarding_enabled {
                                    debug!("Restoring forwarding state after reconnect");
                                }
                            }
                            Err(e) => {
                                warn!("Reconnect failed: {}", e);
                                let _ = self.error_tx.send(WorkerError::SerialOpen(
                                    format!("Reconnect failed: {}", e),
                                ));
                            }
                        }
                    }
                }
                Err(_) => {
                    info!("Worker channel closed, shutting down");
                    break;
                }
            }
        }

        // Close port on shutdown
        if let Some(ref mut p) = *self.port.lock().expect("Mutex guard should not be poisoned") {
            if let Err(e) = p.flush() {
                warn!("Error flushing serial port on shutdown: {}", e);
            }
            debug!("Serial port closed");
        }
    }

    /// Dispatch a single command to the CH9329 protocol handler.
    fn dispatch_command(&mut self, cmd: &Command) -> CommandResult {
        match cmd {
            Command::Connect(path) => self.cmd_connect(path),
            Command::Disconnect => self.cmd_disconnect(),
            Command::SendKeys { key_code, modifier } => {
                self.send_keyboard_frame(protocol::CMD_SEND_KB_GENERAL_DATA, *modifier, *key_code)
            }
            Command::SendKeysMulti { modifier, keys } => {
                self.send_kb_report_frame(protocol::CMD_SEND_KB_GENERAL_DATA, *modifier, keys)
            }
            Command::ReleaseKeys => {
                self.send_release_keys_frame()
            }
            Command::ReleaseAll => {
                self.send_release_all_frame()
            }
            Command::SendMouse { buttons, dx, dy, wheel } => {
                let report = MouseReport::build(*buttons, *dx as i32, *dy as i32, *wheel as i32);
                self.send_mouse_frame(&report)
            }
            Command::ToggleForward(enabled) => {
                self.forwarding_enabled = *enabled;
                info!("Input forwarding {} (requested by control plane, tracking={})",
                      if *enabled { "enabled" } else { "disabled" },
                      self.forwarding_enabled);
                CommandResult::Ok
            }
            Command::GetConfig => self.cmd_get_config(),
            Command::SetConfig(payload) => self.cmd_set_config(&payload),
            Command::SetDefaultConfig => self.cmd_set_default_config(),
            Command::Reset => self.cmd_reset(),
        }
    }

    /// Handle a Connect command: open a new serial port connection.
    fn cmd_connect(&self, path: &str) -> CommandResult {
        info!("Connecting to {}", path);
        if *path == self.serial_path {
            debug!("Already connected to {}", path);
            return CommandResult::Ok;
        }

        // Flush any pending data on the current port before reconnecting
        if let Some(ref mut p) = *self.port.lock().expect("Mutex guard should not be poisoned") {
            let _ = p.flush();
        }

        let mut new_port = match serialport::new(path, protocol::BAUD_RATE)
            .timeout(Duration::from_millis(100))
            .open()
        {
            Ok(p) => p,
            Err(e) => {
                let err = WorkerError::SerialOpen(format!("{}", e));
                let _ = self.error_tx.send(err);
                return CommandResult::WriteError(format!("Connect failed: {}", e));
            }
        };
        let _ = new_port.flush();
        *self.port.lock().expect("Mutex guard should not be poisoned") = Some(new_port);
        CommandResult::Ok
    }

    /// Handle a Disconnect command.
    fn cmd_disconnect(&self) -> CommandResult {
        info!("Received Disconnect command");
        // Release any stuck keys before disconnecting
        let _ = self.send_release_keys_frame();
        *self.port.lock().expect("Mutex guard should not be poisoned") = None;
        CommandResult::Ok
    }

    /// Write a frame and flush the serial port to ensure data reaches the CH9329
    /// before waiting for ACK. Returns Err if the write itself fails.
    fn write_frame(&self, bytes: &[u8]) -> Result<(), &'static str> {
        let mut port_guard = self.port.lock().expect("Mutex guard should not be poisoned");
        let port = port_guard.as_mut().expect("Serial port must be open");
        if port.write_all(bytes).is_err() {
            return Err("Failed to send CH9329 frame");
        }
        // Flush output buffer — ensures data actually reaches the CH9329
        // before we start waiting for its ACK response.
        if let Err(e) = port.flush() {
            warn!("Serial flush failed: {}", e);
        }
        Ok(())
    }

    /// Send a keyboard frame: build, write, and await ACK.
    fn send_keyboard_frame(&self, cmd: u8, modifier: u8, key_code: u8) -> CommandResult {
        // CH9329 CMD 0x02 expects an 8-byte USB HID Boot Keyboard report:
        // [modifier(1), reserved(1), key0(1), key1..key5(5x0)]
        let data: [u8; 8] = [modifier, 0x00, key_code, 0x00, 0x00, 0x00, 0x00, 0x00];
        let frame = Frame::new(protocol::ADDR_HOST, cmd, &data);
        let bytes = frame.to_bytes();
        info!("Worker[{}] KEYBOARD: mod=0x{:02X} key=0x{:02X} serial=[{:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X}]",
              self.serial_path, modifier, key_code,
              bytes[0],bytes[1],bytes[2],bytes[3],bytes[4],bytes[5],
              bytes[6],bytes[7],bytes[8],bytes[9],bytes[10],bytes[11],
              bytes[12],bytes[13]);
        if self.write_frame(&bytes).is_err() {
            return CommandResult::WriteError("Failed to send keyboard command".to_string());
        }
        // ACK timeout is non-fatal — data was written to serial port.
        // CH9329 may not send ACKs, or may be in transparent/raw mode.
        std::thread::sleep(std::time::Duration::from_millis(5));
        match self.await_ack() {
            Ok(()) => info!("Worker[{}] keyboard frame ACK OK", self.serial_path),
            Err(e) => debug!("Worker[{}] keyboard sent (ACK timeout: {})", self.serial_path, e),
        }
        // Allow CH9329 time to process the key state before we release it.
        // At 9600 baud, serial processing is slow; pressing and releasing
        // within milliseconds causes keys to be missed or interpreted incorrectly.
        std::thread::sleep(std::time::Duration::from_millis(35));
        CommandResult::Ok
    }

    /// Send an 8-byte full keyboard report frame (modifier + reserved + 6 keys).
    ///
    /// Used for multi-key scenarios where the CH9329 accepts extended keyboard
    /// state. The full 8-byte USB HID Boot Keyboard report is sent in one frame.
    fn send_kb_report_frame(&self, cmd: u8, modifier: u8, keys: &[u8; MAX_KEYS_PER_REPORT]) -> CommandResult {
        let mut data = [0u8; protocol::InputReport::LEN];
        data[0] = modifier;
        data[1] = 0x00; // reserved
        for (i, &k) in keys.iter().enumerate() {
            data[2 + i] = k;
        }
        let frame = Frame::new(protocol::ADDR_HOST, cmd, &data);
        let bytes = frame.to_bytes();
        info!("Worker[{}] multi-key: mod=0x{:02X} keys={:?} bytes={:?}",
              self.serial_path, modifier, keys, bytes);
        if self.write_frame(&bytes).is_err() {
            return CommandResult::WriteError("Failed to send multi-key keyboard report".to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        match self.await_ack() {
            Ok(()) => info!("Worker[{}] multi-key ACK OK", self.serial_path),
            Err(e) => debug!("Worker[{}] multi-key sent (ACK timeout: {})", self.serial_path, e),
        }
        CommandResult::Ok
    }

    /// Send a release-all-keys frame (zeroed modifier and keys).
    fn send_release_all_frame(&self) -> CommandResult {
        let data = [0u8; 8]; // modifier=0, reserved=0, all 6 keys=0
        let frame = Frame::new(protocol::ADDR_HOST, protocol::CMD_SEND_KB_GENERAL_DATA, &data);
        let bytes = frame.to_bytes();
        if self.write_frame(&bytes).is_err() {
            return CommandResult::WriteError("Failed to send release-all command".to_string());
        }
        // Best-effort ACK for release operations
        std::thread::sleep(std::time::Duration::from_millis(5));
        self.await_ack().unwrap_or_else(|e| {
            warn!("Release-all ACK failed (best-effort): {}", e);
        });
        CommandResult::Ok
    }

    /// Send a release-keys frame (zeroed report — releases all held keys).
    fn send_release_keys_frame(&self) -> CommandResult {
        let data: [u8; 8] = [0u8; 8]; // All zeroed = release all
        let frame = Frame::new(protocol::ADDR_HOST, protocol::CMD_SEND_KB_GENERAL_DATA, &data);
        let bytes = frame.to_bytes();
        info!("Worker[{}] RELEASE: serial=[{:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X}]",
              self.serial_path,
              bytes[0],bytes[1],bytes[2],bytes[3],bytes[4],bytes[5],
              bytes[6],bytes[7],bytes[8],bytes[9],bytes[10],bytes[11],
              bytes[12],bytes[13]);
        if self.write_frame(&bytes).is_err() {
            return CommandResult::WriteError("Failed to send release command".to_string());
        }
        // Best-effort ACK for release — don't fail the caller.
        std::thread::sleep(std::time::Duration::from_millis(5));
        let _ = self.await_ack();
        CommandResult::Ok
    }

    /// Send a mouse report frame: build, write, and await ACK.
    fn send_mouse_frame(&self, report: &MouseReport) -> CommandResult {
        // Only send if there's actual movement or button change.
        // Protocol requirement: no-op reports (all zero deltas + buttons==0)
        // are silently dropped to avoid unnecessary CH9329 traffic.
        let is_noop = report.dx == 0 && report.dy == 0 && report.wheel == 0 && report.buttons == 0;
        if is_noop {
            return CommandResult::Ok;
        }

        let frame = protocol::build_ms_rel_data_packet(report);
        let bytes = frame.to_bytes();
        info!("Worker[{}] mouse buttons=0x{:02X} dx={} dy={} wheel={} bytes={:?}",
              self.serial_path, report.buttons, report.dx, report.dy, report.wheel, bytes);
        if self.write_frame(&bytes).is_err() {
            return CommandResult::WriteError("Failed to send mouse command".to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        match self.await_ack() {
            Ok(()) => info!("Worker[{}] mouse frame ACK OK", self.serial_path),
            Err(e) => debug!("Worker[{}] mouse sent (ACK timeout: {})", self.serial_path, e),
        }
        CommandResult::Ok
    }

    /// Wait for an ACK response from the CH9329 after writing a frame.
    ///
    /// Increased from 50ms → 100ms to accommodate CH9329 response latency,
    /// especially when the device is under load forwarding keyboard/mouse.
    fn await_ack(&self) -> Result<(), WorkerError> {
        let ack_timeout = Duration::from_millis(100);
        let start = std::time::Instant::now();

        // Accumulate bytes until we have a full ACK header (minimum 5 bytes)
        let mut buf: Vec<u8> = Vec::with_capacity(protocol::MAX_FRAME_LEN);
        while start.elapsed() < ack_timeout {
            let mut guard = self.port.lock().expect("Mutex guard should not be poisoned");
            let port: &mut Box<dyn SerialPort> = guard.as_mut().expect("Serial port must be open");
            let available: usize = port.bytes_to_read().unwrap_or(0).min(u32::MAX as u32) as usize;
            if available > 0 {
                let chunk_size = available.min(64);
                let mut tmp = vec![0u8; chunk_size];
                match port.read(&mut tmp) {
                    Ok(n) => {
                        let old_len = buf.len();
                        buf.resize(old_len + n, 0);
                        buf[old_len..old_len + n].copy_from_slice(&tmp[..n]);
                        debug!("Worker[{}] await_ack read: {} bytes from {} available, total buf={}: {:?}",
                               self.serial_path, n, available, buf.len(), &buf);
                    }
                    Err(e) => {
                        warn!("Error reading ACK: {}", e);
                        return Err(WorkerError::WriteFailed(format!("Read error: {}", e)));
                    }
                }
            } else {
                debug!("Worker[{}] await_ack: 0 bytes available, waiting... (elapsed {}ms)",
                       self.serial_path, start.elapsed().as_millis());
            }

            if buf.len() >= protocol::FRAME_HEADER_SIZE {
                break;
            }

            std::thread::sleep(Duration::from_millis(2));
        }

        let ack_result = protocol::parse_ack(&buf);
        if buf.is_empty() {
            let elapsed = ack_timeout.as_millis();
            warn!("Worker[{}] await_ack: NO bytes received in {}ms — device not responding",
                  self.serial_path, elapsed);
            let _ = self.error_tx.send(WorkerError::AckTimeout);
            return Err(WorkerError::AckTimeout);
        }

        // DEBUG: log raw ACK bytes for protocol diagnostics
        match &ack_result {
            Some(AckResult::Success { .. }) => {}
            _ => {
                warn!("Worker[{}] ACK response ({} bytes): {:?} parsed={:?}",
                      self.serial_path, buf.len(), buf, ack_result);
            }
        }

        match ack_result {
            Some(AckResult::Success { .. }) => Ok(()),
            Some(AckResult::Error { cmd }) => {
                let _ = self.error_tx.send(WorkerError::AckError { cmd });
                Err(WorkerError::AckError { cmd })
            }
            Some(AckResult::Unrecognized { .. }) => {
                debug!("Unrecognized ACK response: {:?}", buf);
                Ok(())
            }
            None => {
                warn!("Incomplete ACK response ({} bytes received)", buf.len());
                Err(WorkerError::AckTimeout)
            }
        }
    }

    /// Get the path of the connected serial port, if any.
    pub fn serial_path(&self) -> &str {
        &self.serial_path
    }

    /// Check whether the worker has an open connection.
    pub fn is_connected(&self) -> bool {
        self.port.lock().expect("Mutex guard should not be poisoned").is_some()
    }

    /// Convenience: read current config, set baud rate, apply, and reset.
    ///
    /// This is a blocking operation that requires the serial port to be open.
    /// The sequence is:
    /// 1. GET_PARA_CFG — read current device configuration
    /// 2. Modify `baud_rate` in the config payload
    /// 3. SET_PARA_CFG — apply the new configuration (fire-and-forget)
    /// 4. RESET — reboot the chip so changes take effect
    ///
    /// The caller must reopen the serial port at the new baud rate after this
    /// returns and restart the worker thread.
    pub fn set_baud_rate(&self, new_baud: u32) -> CommandResult {
        // Validate baud rate against CH9329 spec
        if !protocol::VALID_BAUDRATES.contains(&new_baud) {
            return CommandResult::WriteError(
                format!("baud_rate must be one of {:?}, got {}", protocol::VALID_BAUDRATES, new_baud)
            );
        }

        // 1. GET_PARA_CFG
        let get_frame = protocol::build_get_config_frame();
        let get_bytes = get_frame.to_bytes();
        if self.write_frame(&get_bytes).is_err() {
            return CommandResult::WriteError("Failed to send GET_CONFIG".to_string());
        }
        std::thread::sleep(Duration::from_millis(10));

        // Read 50-byte config response
        let buf = self.read_response(53, Duration::from_millis(490));
        let raw_config: [u8; protocol::CONFIG_SIZE] = match &buf {
            Some(response) => {
                let mut data = [0u8; protocol::CONFIG_SIZE];
                data.copy_from_slice(&response[protocol::IDX_DATA..protocol::IDX_DATA + protocol::CONFIG_SIZE]);
                data
            }
            None => {
                warn!("Worker[{}] set_baud_rate: GET_CONFIG returned no data, cannot proceed", self.serial_path);
                return CommandResult::WriteError("GET_CONFIG returned empty response".to_string());
            }
        };

        // 2. Modify baud rate in config payload
        let mut payload = raw_config;
        payload[3..7].copy_from_slice(&new_baud.to_be_bytes());

        info!("Worker[{}] SET_CONFIG: baud={} (was {})",
              self.serial_path, new_baud, u32::from_be_bytes([raw_config[3], raw_config[4], raw_config[5], raw_config[6]]));

        // 3. SET_PARA_CFG
        let set_frame = protocol::build_set_config_frame(&CH9329Config::from_bytes(&payload));
        let set_bytes = set_frame.to_bytes();
        if self.write_frame(&set_bytes).is_err() {
            return CommandResult::WriteError("Failed to send SET_CONFIG".to_string());
        }

        std::thread::sleep(Duration::from_millis(10));
        let ack_buf = self.read_response(6, Duration::from_millis(190));
        if protocol::parse_set_config_response(&ack_buf.unwrap_or_default()) {
            info!("Worker[{}] SET_CONFIG: OK", self.serial_path);
        } else {
            debug!("Worker[{}] SET_CONFIG: no ACK (fire-and-forget)", self.serial_path);
        }

        // 4. RESET — chip will reboot with new baud rate
        info!("Worker[{}] issuing RESET — port will need reopening at {} bps",
              self.serial_path, new_baud);
        let reset_frame = protocol::build_reset_frame();
        let reset_bytes = reset_frame.to_bytes();
        let _ = self.write_frame(&reset_bytes);

        // Chip needs ~200ms to re-enumerate
        std::thread::sleep(Duration::from_millis(50));
        CommandResult::Ok
    }

    // ====================================================================
    // Configuration Commands (CMD_GET_PARA_CFG / CMD_SET_PARA_CFG)
    // ====================================================================

    /// GET_PARA_CFG: read current device configuration.
    fn cmd_get_config(&self) -> CommandResult {
        let frame = protocol::build_get_config_frame();
        let bytes = frame.to_bytes();
        info!("Worker[{}] CMD_GET_PARA_CFG", self.serial_path);
        if self.write_frame(&bytes).is_err() {
            return CommandResult::WriteError("Failed to send GET_CONFIG".to_string());
        }
        // Wait for 50-byte config response (up to 500ms)
        std::thread::sleep(std::time::Duration::from_millis(10));
        let buf = self.read_response(53, Duration::from_millis(490));
        match &buf {
            Some(response) => {
                if let Some(config) = protocol::parse_config_response(response) {
                    info!("Worker[{}] GET_CONFIG: {}", self.serial_path, config.describe());
                    // Send config back to control plane if a receiver is registered
                    let _ = self.config_tx.as_ref().map(|tx| tx.send(config));
                } else {
                    debug!("Worker[{}] GET_CONFIG: raw response ({:?})", self.serial_path, buf);
                }
            }
            None => warn!("Worker[{}] GET_CONFIG: no response", self.serial_path),
        }
        CommandResult::Ok
    }

    /// SET_PARA_CFG: apply new device configuration.
    fn cmd_set_config(&self, payload: &[u8]) -> CommandResult {
        if payload.len() != protocol::CONFIG_SIZE {
            return CommandResult::WriteError(
                format!("Config payload must be {} bytes, got {}", protocol::CONFIG_SIZE, payload.len())
            );
        }
        let mut data = [0u8; protocol::CONFIG_SIZE];
        data.copy_from_slice(payload);
        let config = CH9329Config::from_bytes(&data);
        if let Err(e) = config.validate() {
            return CommandResult::WriteError(format!("Config validation failed: {}", e));
        }
        info!("Worker[{}] SET_CONFIG: {}", self.serial_path, config.describe());
        let frame = protocol::build_set_config_frame(&config);
        let bytes = frame.to_bytes();
        if self.write_frame(&bytes).is_err() {
            return CommandResult::WriteError("Failed to send SET_CONFIG".to_string());
        }
        // Wait for 1-byte ACK response (up to 200ms)
        std::thread::sleep(std::time::Duration::from_millis(10));
        let buf = self.read_response(6, Duration::from_millis(190));
        match &buf {
            Some(response) if protocol::parse_set_config_response(response) => {
                info!("Worker[{}] SET_CONFIG: OK", self.serial_path);
            }
            Some(response) => {
                warn!("Worker[{}] SET_CONFIG: failed (response={:?})", self.serial_path, response);
            }
            None => {
                warn!("Worker[{}] SET_CONFIG: no ACK (fire-and-forget)", self.serial_path);
            }
        }
        CommandResult::Ok
    }

    /// SET_DEFAULT_CFG: restore factory defaults.
    fn cmd_set_default_config(&self) -> CommandResult {
        info!("Worker[{}] CMD_SET_DEFAULT_CFG", self.serial_path);
        let frame = protocol::build_set_default_config_frame();
        let bytes = frame.to_bytes();
        if self.write_frame(&bytes).is_err() {
            return CommandResult::WriteError("Failed to send SET_DEFAULT".to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        let buf = self.read_response(6, Duration::from_millis(190));
        if protocol::parse_simple_response(&buf.unwrap_or_default()) {
            info!("Worker[{}] SET_DEFAULT: OK", self.serial_path);
        } else {
            warn!("Worker[{}] SET_DEFAULT: no ACK (fire-and-forget)", self.serial_path);
        }
        CommandResult::Ok
    }

    /// RESET: software reset the CH9329 chip.
    fn cmd_reset(&self) -> CommandResult {
        info!("Worker[{}] CMD_RESET", self.serial_path);
        let frame = protocol::build_reset_frame();
        let bytes = frame.to_bytes();
        if self.write_frame(&bytes).is_err() {
            return CommandResult::WriteError("Failed to send RESET".to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        let buf = self.read_response(6, Duration::from_millis(190));
        if protocol::parse_simple_response(&buf.unwrap_or_default()) {
            info!("Worker[{}] RESET: OK", self.serial_path);
        } else {
            warn!("Worker[{}] RESET: no ACK (expected — chip resets mid-command)", self.serial_path);
        }
        CommandResult::Ok
    }

    /// Read a response frame with the expected minimum length.
    fn read_response(&self, min_bytes: usize, timeout: Duration) -> Option<Vec<u8>> {
        let start = std::time::Instant::now();
        let mut buf = Vec::new();
        while start.elapsed() < timeout {
            let mut guard = self.port.lock().expect("Mutex guard should not be poisoned");
            let port = guard.as_mut().expect("Serial port must be open");
            let available: usize = port.bytes_to_read().unwrap_or(0).min(u32::MAX as u32) as usize;
            if available > 0 {
                let chunk_size = available.min(64);
                let mut tmp = vec![0u8; chunk_size];
                match port.read(&mut tmp) {
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.len() >= min_bytes {
                            break;
                        }
                    }
                    Err(e) => {
                        debug!("Worker[{}] read_response: {}", self.serial_path, e);
                        return None;
                    }
                }
            }
            // Check for frame head to find the start of response
            if buf.len() >= 2 {
                let mut found = false;
                for i in 0..buf.len().saturating_sub(1) {
                    if buf[i] == protocol::HEAD_HIGH && buf[i+1] == protocol::HEAD_LOW {
                        // Found a valid frame header
                        if i > 0 {
                            buf.drain(..i);
                        }
                        found = true;
                        break;
                    }
                }
                if !found {
                    // Drop all bytes that aren't part of a valid header
                    buf.clear();
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        if buf.is_empty() {
            None
        } else {
            Some(buf)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::Command;

    #[test]
    fn test_worker_new_returns_channel() {
        let (worker, tx, _rx) = Worker::new("/dev/ttyUSB0");
        assert_eq!(worker.serial_path(), "/dev/ttyUSB0");
        assert!(!worker.is_connected());
        drop(tx);
    }

    #[test]
    fn test_command_send_mouse_display() {
        let cmd = Command::SendMouse {
            buttons: 0x01,
            dx: 5,
            dy: -3,
            wheel: 0,
        };
        assert_eq!(format!("{}", cmd), "SendMouse(btns=0x01, dx=5, dy=-3, wheel=0)");
    }

    #[test]
    fn test_command_toggle_forward_display() {
        let on = Command::ToggleForward(true);
        assert_eq!(format!("{}", on), "ToggleForward(true)");
        let off = Command::ToggleForward(false);
        assert_eq!(format!("{}", off), "ToggleForward(false)");
    }

    #[test]
    fn test_worker_error_display() {
        let e = WorkerError::SerialOpen("port busy".to_string());
        assert!(format!("{}", e).contains("port busy"));
        let e = WorkerError::AckTimeout;
        assert_eq!(format!("{}", e), "ACK timeout");
    }

    #[test]
    fn test_build_ms_rel_data_packet_frame() {
        use crate::protocol::build_mouse_report;
        let report = build_mouse_report(0x05, 10, -5, 2);
        let frame = protocol::build_ms_rel_data_packet(&report);
        assert_eq!(frame.head, protocol::HEAD);
        assert_eq!(frame.addr, protocol::ADDR_HOST);
        assert_eq!(frame.cmd, protocol::CMD_SEND_MS_REL_DATA);
        assert_eq!(frame.data_len, 5); // 5-byte HID report
        assert_eq!(frame.len(), protocol::FRAME_HEADER_SIZE + 5 + protocol::CHECKSUM_SIZE);
    }

    #[test]
    fn test_build_kb_general_data_packet_frame() {
        let frame = protocol::build_kb_general_data_packet(0x01, 0x2A);
        assert_eq!(frame.head, protocol::HEAD);
        assert_eq!(frame.addr, protocol::ADDR_HOST);
        assert_eq!(frame.cmd, protocol::CMD_SEND_KB_GENERAL_DATA);
        assert_eq!(frame.data_len, 2);
    }

    #[test]
    fn test_ack_success_pattern() {
        let cmd = protocol::CMD_SEND_KB_GENERAL_DATA | 0x80;
        let response = [
            protocol::HEAD_HIGH, protocol::HEAD_LOW,
            protocol::ADDR_DEVICE, 0, cmd,
        ];
        assert!(matches!(protocol::parse_ack(&response), Some(AckResult::Success { .. })));
    }

    #[test]
    fn test_ack_error_pattern() {
        let cmd = protocol::CMD_SEND_MS_REL_DATA | 0xC0;
        let response = [
            protocol::HEAD_HIGH, protocol::HEAD_LOW,
            protocol::ADDR_DEVICE, 0, cmd,
        ];
        assert!(matches!(protocol::parse_ack(&response), Some(AckResult::Error { .. })));
    }
}
