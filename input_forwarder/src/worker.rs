//! Worker thread that handles serial communication with the CH9329 device.
//!
//! The worker receives commands via a crossbeam-channel `Receiver` and
//! translates them into CH9329 protocol frames sent over UART.

use std::cell::Cell;
use std::fmt;
use std::sync::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use log::{debug, error, info, warn};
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
    /// A serial operation was attempted while the port is not open.
    PortNotOpen,
}

impl fmt::Display for WorkerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkerError::SerialOpen(msg) => write!(f, "Serial open failed: {}", msg),
            WorkerError::WriteFailed(msg) => write!(f, "Write failed: {}", msg),
            WorkerError::AckTimeout => write!(f, "ACK timeout"),
            WorkerError::AckError { cmd } => write!(f, "ACK error for command 0x{:02X}", cmd),
            WorkerError::PortNotOpen => write!(f, "Serial port is not open"),
        }
    }
}

/// Shared port handle — interior-mutability via RefCell to avoid borrow conflicts.
type SharedPort = Arc<Mutex<Option<Box<dyn SerialPort>>>>;

/// Lock the shared port handle, recovering from a poisoned mutex instead of
/// panicking. A panic elsewhere in the process must not take the worker down
/// (release builds use `panic = "abort"`, so a panic kills the app with no
/// backtrace); the port handle itself is still valid after poisoning.
fn lock_port(port: &SharedPort) -> std::sync::MutexGuard<'_, Option<Box<dyn SerialPort>>> {
    port.lock().unwrap_or_else(|e| e.into_inner())
}

/// Discard bytes before the start of a CH9329 frame (header `0x57 0xAB`).
///
/// Junk bytes that precede a frame header are dropped. A trailing lone `0x57`
/// is kept — it may be the first byte of a header split across two reads. If
/// no header is present at all, everything except that possible trailing
/// `0x57` is dropped.
fn resync_to_frame_header(buf: &mut Vec<u8>) {
    if buf.len() >= 2 {
        if let Some(pos) = buf
            .windows(2)
            .position(|w| w[0] == protocol::HEAD_HIGH && w[1] == protocol::HEAD_LOW)
        {
            buf.drain(..pos);
            return;
        }
    }
    // No complete header in the buffer: keep at most a trailing 0x57.
    let keep = if buf.last() == Some(&protocol::HEAD_HIGH) { 1 } else { 0 };
    buf.drain(..buf.len() - keep);
}

/// Whether `buf` starts at a frame header and already holds the complete
/// frame (header + `data_len` payload bytes + checksum) that the header
/// describes.
fn frame_is_complete(buf: &[u8]) -> bool {
    if buf.len() < protocol::FRAME_HEADER_SIZE {
        return false;
    }
    if buf[0] != protocol::HEAD_HIGH || buf[1] != protocol::HEAD_LOW {
        return false;
    }
    let expected =
        protocol::FRAME_HEADER_SIZE + buf[protocol::IDX_LEN] as usize + protocol::CHECKSUM_SIZE;
    buf.len() >= expected
}

/// Whether the complete frame at the start of `buf` acknowledges `cmd`.
///
/// CH9329 response CMD bytes echo the request with bit 7 set: success is
/// `cmd | 0x80`, error is `cmd | 0xC0` (see [`protocol::parse_ack`]). A
/// frame matching neither encoding is a stray response to a different
/// command and must not satisfy an ACK wait for `cmd`.
fn ack_matches_cmd(buf: &[u8], cmd: u8) -> bool {
    let resp = buf[protocol::IDX_CMD];
    resp == cmd | 0x80 || resp == cmd | 0xC0
}

/// How long to wait between auto-reconnect attempts (seconds).
const RECONNECT_INTERVAL_SECS: u64 = 5;

/// How a command is treated while the serial port is absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisconnectedAction {
    /// Keyboard/mouse input: stale once the port returns, so discarded.
    DiscardInput,
    /// Non-input control command that still takes effect.
    Control,
    /// CH9329 config/reset: never executed from the disconnected path.
    DropConfig,
}

fn disconnected_action(cmd: &Command) -> DisconnectedAction {
    match cmd {
        Command::SendKeys { .. }
        | Command::SendKeysMulti { .. }
        | Command::ReleaseKeys
        | Command::ReleaseAll
        | Command::SendMouse { .. } => DisconnectedAction::DiscardInput,
        Command::Connect(_) | Command::Disconnect | Command::ToggleForward(_) => {
            DisconnectedAction::Control
        }
        Command::GetConfig | Command::SetConfig(_) | Command::Reset => {
            DisconnectedAction::DropConfig
        }
    }
}

/// Background worker responsible for serial communication with a CH9329 device.
///
/// The worker runs in its own thread, reads commands from a crossbeam channel,
/// builds CH9329 protocol frames, writes them to the serial port, and waits
/// for ACK responses. Supports automatic reconnection on port disconnect.
pub struct Worker {
    /// Path to the serial port device (e.g., "/dev/ttyUSB0").
    serial_path: String,
    /// Baud rate used for every serial port open (initial connect, reconnect,
    /// and device switch). Defaults to [`protocol::BAUD_RATE`] (9600); use
    /// [`Worker::new_with_baud`] to override.
    baud_rate: u32,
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
    /// Button mask of the last mouse report successfully written to the
    /// device. Used to suppress no-op mouse packets without dropping
    /// button-release packets (which have zero motion but a changed mask).
    last_sent_buttons: Cell<u8>,
    /// Set when the port was lost (or input was discarded while it was
    /// absent), so keys/buttons may be held on the target. Cleared once an
    /// all-up keyboard + mouse report has been sent after a (re)open.
    needs_release: bool,
}

impl fmt::Debug for Worker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Worker")
            .field("serial_path", &self.serial_path)
            .field("port_connected", &lock_port(&self.port).is_some())
            .finish()
    }
}

impl Worker {
    /// Create a new worker and return it along with channel senders.
    ///
    /// Uses the default baud rate ([`protocol::BAUD_RATE`], 9600). Use
    /// [`Worker::new_with_baud`] to open the port at a different rate.
    pub fn new(serial_path: &str) -> (Self, Sender<CH9329Message>, Receiver<WorkerError>) {
        Self::new_with_baud(serial_path, protocol::BAUD_RATE)
    }

    /// Create a new worker that opens its serial port(s) at `baud_rate`.
    ///
    /// The baud rate applies to the initial connect, every auto-reconnect,
    /// and device switching (`Command::Connect`) — the port is never silently
    /// re-opened at a different rate. It does not reconfigure the CH9329
    /// device itself; the device must already be configured for this baud.
    /// Unsupported rates fall back to [`protocol::BAUD_RATE`] (9600).
    pub fn new_with_baud(
        serial_path: &str,
        baud_rate: u32,
    ) -> (Self, Sender<CH9329Message>, Receiver<WorkerError>) {
        // The CH9329 UART only supports the rates in VALID_BAUDRATES. Reject
        // anything else with a logged fallback to the protocol default —
        // never panic, and never open the port at a rate the device can't
        // decode (every frame would be garbled).
        let baud_rate = if protocol::VALID_BAUDRATES.contains(&baud_rate) {
            baud_rate
        } else {
            error!(
                "Unsupported baud rate {} for CH9329 (valid: {:?}) — falling back to {}",
                baud_rate,
                protocol::VALID_BAUDRATES,
                protocol::BAUD_RATE
            );
            protocol::BAUD_RATE
        };
        let (tx, rx) = crossbeam_channel::bounded(32);
        let (error_tx, error_rx) = crossbeam_channel::unbounded();
        (
            Self {
                serial_path: serial_path.to_string(),
                baud_rate,
                rx,
                forwarding_enabled: false,
                error_tx,
                config_tx: None,
                port: Arc::new(Mutex::new(None)),
                last_sent_buttons: Cell::new(0),
                needs_release: false,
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
    pub fn run(mut self) {
        info!("Worker starting for {}", self.serial_path);

        // Retry loop: try to open port, sleep 5s on failure, exit on channel close
        loop {
            let result = serialport::new(&self.serial_path, self.baud_rate)
                .timeout(Duration::from_millis(100))
                .open();

            match result {
                Ok(port) => {
                    info!("Serial port opened: {}", self.serial_path);
                    *lock_port(&self.port) = Some(port);
                    // Fresh connection: the device has no memory of what we
                    // last sent, so no report may be suppressed until a new
                    // ACK confirms its button state.
                    self.last_sent_buttons.set(0);
                    // Stale input is never replayed; instead make sure the
                    // target holds nothing before anything else is sent.
                    self.release_after_reconnect();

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
                    // While the port is absent a key/button may still be held
                    // on the target; release on the next successful open.
                    self.needs_release = true;

                    // Wait out the retry interval on the command channel rather
                    // than sleeping, so a dropped sender (shutdown) is noticed
                    // immediately instead of after the full interval.
                    if !self.wait_for_retry(Duration::from_secs(RECONNECT_INTERVAL_SECS)) {
                        info!("Worker channel closed before port opened, shutting down");
                        return;
                    }
                }
            }
        }
    }

    /// Block for up to `interval` while the port is closed.
    ///
    /// Returns `false` as soon as the command channel is disconnected (no
    /// more commands can ever arrive, so retrying is pointless). Returns
    /// `true` when the caller should retry the open (interval elapsed, or a
    /// `Connect` changed the target path).
    ///
    /// Commands arriving meanwhile are never queued or replayed: input from
    /// before a reconnect is stale. Keyboard/mouse commands are discarded
    /// (setting `needs_release`); control commands are handled by
    /// [`Worker::handle_disconnected_command`].
    fn wait_for_retry(&mut self, interval: Duration) -> bool {
        let deadline = Instant::now() + interval;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            // Once the deadline has passed, retry the open even if commands
            // keep arriving (recv_timeout(ZERO) would still return queued
            // messages and starve the retry).
            if remaining.is_zero() {
                return true;
            }
            match self.rx.recv_timeout(remaining) {
                Ok(msg) => {
                    if self.handle_disconnected_command(&msg) {
                        return true;
                    }
                }
                Err(RecvTimeoutError::Timeout) => return true,
                Err(RecvTimeoutError::Disconnected) => return false,
            }
        }
    }

    /// Handle one command received while the port is absent.
    ///
    /// Returns `true` if the open should be retried immediately.
    fn handle_disconnected_command(&mut self, msg: &CH9329Message) -> bool {
        match disconnected_action(&msg.command) {
            DisconnectedAction::DiscardInput => {
                debug!("Discarding {} (id={}): port closed", msg.command, msg.id);
                self.needs_release = true;
                false
            }
            DisconnectedAction::Control => match &msg.command {
                Command::Connect(path) => {
                    let changed = *path != self.serial_path;
                    if changed {
                        info!("Connect to {} received while port closed; retargeting", path);
                        self.serial_path = path.clone();
                    }
                    changed
                }
                Command::ToggleForward(enabled) => {
                    self.forwarding_enabled = *enabled;
                    false
                }
                // Already disconnected; nothing to close.
                _ => false,
            },
            DisconnectedAction::DropConfig => {
                warn!("Dropping {} (id={}): CH9329 config commands are never run while disconnected",
                      msg.command, msg.id);
                false
            }
        }
    }

    /// After a (re)open, send the normal all-up keyboard and no-button mouse
    /// reports if anything may have been held. Failures are logged only.
    fn release_after_reconnect(&mut self) {
        if !self.needs_release {
            return;
        }
        info!("Releasing all keys and buttons after (re)connect");
        match self.send_release_all_frame() {
            // Only a delivered release clears the flag: a failed one must be
            // retried on the next (re)open, or a held key stays stuck.
            CommandResult::Ok => self.needs_release = false,
            CommandResult::WriteError(e) => error!("Release-all after reconnect failed: {}", e),
            _ => {}
        }
    }

    /// Reopen the serial port. Returns the new port handle on success.
    fn reconnect_port(&self) -> Result<Box<dyn SerialPort>, String> {
        serialport::new(&self.serial_path, self.baud_rate)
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
                        // Keys/buttons may be held on the target; release
                        // them once the port is back.
                        self.needs_release = true;
                        warn!("Command {} (id={}) failed — attempting reconnect...",
                              msg.command, msg.id);
                        match self.reconnect_port() {
                            Ok(new_port) => {
                                info!("Reconnected successfully to {}", self.serial_path);
                                *lock_port(&self.port) = Some(new_port);
                                // The device was replugged or rebooted — it has
                                // no memory of what we last sent, so no report
                                // may be suppressed until a new ACK confirms
                                // its button state.
                                self.last_sent_buttons.set(0);
                                self.release_after_reconnect();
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
        if let Some(ref mut p) = *lock_port(&self.port) {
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
            Command::Reset => self.cmd_reset(),
        }
    }

    /// Handle a Connect command: open a new serial port connection.
    fn cmd_connect(&mut self, path: &str) -> CommandResult {
        info!("Connecting to {}", path);
        // Already on this path and the port is open — nothing to do. A
        // matching path with a closed port (e.g. after Disconnect) must
        // reopen rather than silently no-op.
        if *path == self.serial_path && self.is_connected() {
            debug!("Already connected to {}", path);
            return CommandResult::Ok;
        }

        // Flush any pending data on the current port before reconnecting
        if let Some(ref mut p) = *lock_port(&self.port) {
            let _ = p.flush();
        }

        let mut new_port = match serialport::new(path, self.baud_rate)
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
        *lock_port(&self.port) = Some(new_port);
        // Remember the path that is actually open so later Connects and
        // auto-reconnects target it (device switching).
        self.serial_path = path.to_string();
        // Fresh connection: the device has no memory of what we last sent,
        // so no report may be suppressed until a new ACK confirms its state.
        self.last_sent_buttons.set(0);
        // Every successful (re)open releases first if anything may be held.
        self.release_after_reconnect();
        CommandResult::Ok
    }

    /// Handle a Disconnect command.
    fn cmd_disconnect(&self) -> CommandResult {
        info!("Received Disconnect command");
        // Release any stuck keys before disconnecting
        let _ = self.send_release_keys_frame();
        *lock_port(&self.port) = None;
        // Connection is gone — the device may have been unplugged or reset,
        // so its button state is unknown. Nothing may be suppressed until
        // the next connect.
        self.last_sent_buttons.set(0);
        CommandResult::Ok
    }

    /// Write a frame and flush the serial port to ensure data reaches the CH9329
    /// before waiting for ACK. Returns `Err(WorkerError::PortNotOpen)` if the
    /// port is closed, or `Err(WorkerError::WriteFailed)` if the write fails.
    fn write_frame(&self, bytes: &[u8]) -> Result<(), WorkerError> {
        let mut port_guard = lock_port(&self.port);
        let port = match port_guard.as_mut() {
            Some(port) => port,
            None => return Err(WorkerError::PortNotOpen),
        };
        if port.write_all(bytes).is_err() {
            return Err(WorkerError::WriteFailed("Failed to send CH9329 frame".to_string()));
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
        match self.await_ack_cmd(Some(cmd)) {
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
        match self.await_ack_cmd(Some(cmd)) {
            Ok(()) => info!("Worker[{}] multi-key ACK OK", self.serial_path),
            Err(e) => debug!("Worker[{}] multi-key sent (ACK timeout: {})", self.serial_path, e),
        }
        CommandResult::Ok
    }

    /// Send a release-all frame: releases every keyboard key AND every mouse
    /// button held on the chip.
    ///
    /// The keyboard all-up frame alone does NOT release mouse buttons — the
    /// chip tracks them separately — so a zeroed relative-mouse report (the
    /// same packet builder `send_mouse_frame` uses) is written as well. The
    /// button mask is cleared only after BOTH writes succeed, so a later
    /// zero-motion release can never be suppressed against state the chip
    /// may still hold.
    fn send_release_all_frame(&self) -> CommandResult {
        // Keyboard all-up: zeroed modifier and keys.
        let data = [0u8; 8]; // modifier=0, reserved=0, all 6 keys=0
        let frame = Frame::new(protocol::ADDR_HOST, protocol::CMD_SEND_KB_GENERAL_DATA, &data);
        let bytes = frame.to_bytes();
        if self.write_frame(&bytes).is_err() {
            return CommandResult::WriteError("Failed to send release-all command".to_string());
        }
        // Await the keyboard ACK BEFORE writing the mouse frame. Writing both
        // frames back to back and then awaiting two ACKs let the first await
        // drain BOTH ACKs into its local buffer and discard the second — the
        // mouse wait then always timed out (a 100 ms stall plus a false
        // AckTimeout on the error channel). Sequential write -> await ->
        // write -> await keeps each ACK paired with its frame. A device that
        // never ACKs just costs the timeout; the release state is committed
        // on the wire either way.
        std::thread::sleep(std::time::Duration::from_millis(5));
        self.await_ack_cmd(Some(protocol::CMD_SEND_KB_GENERAL_DATA)).unwrap_or_else(|e| {
            warn!("Release-all keyboard ACK failed (best-effort): {}", e);
        });
        // Mouse all-up: buttons=0, dx=dy=wheel=0. Without this frame the chip
        // can keep a mouse button held while the worker believes it is
        // released — and then suppress the real release as a no-op.
        let mouse_up = protocol::build_mouse_report(0, 0, 0, 0);
        let mouse_frame = protocol::build_ms_rel_data_packet(&mouse_up);
        if self.write_frame(&mouse_frame.to_bytes()).is_err() {
            return CommandResult::WriteError("Failed to send release-all mouse command".to_string());
        }
        // Both all-up frames are on the wire: the device holds no keys and no
        // buttons — nothing may be suppressed against stale state.
        self.last_sent_buttons.set(0);
        std::thread::sleep(std::time::Duration::from_millis(5));
        self.await_ack_cmd(Some(protocol::CMD_SEND_MS_REL_DATA)).unwrap_or_else(|e| {
            warn!("Release-all mouse ACK failed (best-effort): {}", e);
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
        let _ = self.await_ack_cmd(Some(protocol::CMD_SEND_KB_GENERAL_DATA));
        CommandResult::Ok
    }

    /// Send a mouse report frame: build, write, and await ACK.
    fn send_mouse_frame(&self, report: &MouseReport) -> CommandResult {
        // Suppress a report only when nothing moved AND the button mask is
        // unchanged from the last one we sent. A zero-motion report with a
        // *changed* mask is meaningful — e.g. buttons==0 after a press is a
        // button-release packet and must reach the device.
        if Self::is_suppressed_mouse_report(report, self.last_sent_buttons.get()) {
            return CommandResult::Ok;
        }

        let frame = protocol::build_ms_rel_data_packet(report);
        let bytes = frame.to_bytes();
        info!("Worker[{}] mouse buttons=0x{:02X} dx={} dy={} wheel={} bytes={:?}",
              self.serial_path, report.buttons, report.dx, report.dy, report.wheel, bytes);
        if self.write_frame(&bytes).is_err() {
            return CommandResult::WriteError("Failed to send mouse command".to_string());
        }
        // Advance the suppression mask as soon as the WRITE succeeds: the
        // chip has the bytes and almost certainly applied them. Updating the
        // mask only after a successful ACK (the old rule) left it stale when
        // an ACK timed out — a later zero-motion release (buttons=0, no
        // movement) then compared equal to the stale mask and was suppressed,
        // leaving the button stuck down on the target. The write-based rule's
        // worst case is a redundant release of a button the chip never saw
        // (a no-op there); the old rule's worst case was a stuck button.
        self.last_sent_buttons.set(report.buttons);
        // ACK timeout is non-fatal — the frame was written. Match the ACK to
        // this command so a stray response to an earlier frame is skipped.
        std::thread::sleep(std::time::Duration::from_millis(5));
        match self.await_ack_cmd(Some(protocol::CMD_SEND_MS_REL_DATA)) {
            Ok(()) => info!("Worker[{}] mouse frame ACK OK", self.serial_path),
            Err(e) => debug!("Worker[{}] mouse sent (ACK timeout: {})", self.serial_path, e),
        }
        CommandResult::Ok
    }

    /// Whether a mouse report can be suppressed as a no-op.
    ///
    /// True only when there is no movement, no wheel, and the button mask is
    /// identical to `last_buttons` (the mask of the last report successfully
    /// WRITTEN to the device). A zero-motion report with a changed mask is
    /// not suppressed.
    fn is_suppressed_mouse_report(report: &MouseReport, last_buttons: u8) -> bool {
        report.dx == 0 && report.dy == 0 && report.wheel == 0 && report.buttons == last_buttons
    }

    /// Wait for the ACK of a specific command from the CH9329.
    ///
    /// Increased from 50ms → 100ms to accommodate CH9329 response latency,
    /// especially when the device is under load forwarding keyboard/mouse.
    ///
    /// CH9329 responses echo the request's CMD byte with bit 7 set (success:
    /// `cmd | 0x80`, error: `cmd | 0xC0` — see [`protocol::parse_ack`]). When
    /// `expected_cmd` is `Some`, a complete frame whose CMD matches neither
    /// encoding is a stray response to an earlier write (e.g. the keyboard
    /// ACK arriving while waiting for the mouse ACK): it is drained from the
    /// buffer and skipped, and waiting continues until a matching frame
    /// arrives or the timeout expires. `None` accepts the first complete
    /// frame regardless of its CMD.
    fn await_ack_cmd(&self, expected_cmd: Option<u8>) -> Result<(), WorkerError> {
        let ack_timeout = Duration::from_millis(100);
        let start = std::time::Instant::now();

        // Accumulate bytes until a complete ACK frame arrives (resyncing on
        // the 0x57 0xAB header so junk bytes preceding it are discarded),
        // or the timeout expires.
        let mut buf: Vec<u8> = Vec::with_capacity(protocol::MAX_FRAME_LEN);
        while start.elapsed() < ack_timeout {
            let mut guard = lock_port(&self.port);
            let port: &mut Box<dyn SerialPort> = match guard.as_mut() {
                Some(port) => port,
                None => return Err(WorkerError::PortNotOpen),
            };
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

            // Discard junk bytes before the frame header, then stop once the
            // complete frame (header + payload + checksum) has arrived.
            resync_to_frame_header(&mut buf);
            if frame_is_complete(&buf) {
                // A complete frame that does not acknowledge `expected_cmd`
                // is a stray response to an earlier write: drain it and keep
                // waiting for the real ACK.
                if let Some(expected) = expected_cmd {
                    if !ack_matches_cmd(&buf, expected) {
                        let frame_len = protocol::FRAME_HEADER_SIZE
                            + buf[protocol::IDX_LEN] as usize
                            + protocol::CHECKSUM_SIZE;
                        debug!("Worker[{}] await_ack: skipping stray frame (cmd=0x{:02X}, waiting for ACK of 0x{:02X})",
                               self.serial_path, buf[protocol::IDX_CMD], expected);
                        buf.drain(..frame_len);
                        continue;
                    }
                }
                break;
            }

            std::thread::sleep(Duration::from_millis(2));
        }

        // Resync once more before parsing: on timeout the buffer may still
        // hold junk that arrived after the last loop iteration.
        resync_to_frame_header(&mut buf);
        // Apply the same cmd matching the loop uses: a complete frame that
        // does not acknowledge `expected_cmd` is a stray response to an
        // earlier write — drain it so it cannot be parsed as this command's
        // ACK. A matching frame behind strays is still accepted.
        if let Some(expected) = expected_cmd {
            while frame_is_complete(&buf) && !ack_matches_cmd(&buf, expected) {
                let frame_len = protocol::FRAME_HEADER_SIZE
                    + buf[protocol::IDX_LEN] as usize
                    + protocol::CHECKSUM_SIZE;
                debug!("Worker[{}] await_ack: draining stray frame after timeout (cmd=0x{:02X}, expected 0x{:02X})",
                       self.serial_path, buf[protocol::IDX_CMD], expected);
                buf.drain(..frame_len);
                resync_to_frame_header(&mut buf);
            }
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
        lock_port(&self.port).is_some()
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
        // Wait for the 50-byte config response frame (up to 500ms)
        std::thread::sleep(std::time::Duration::from_millis(10));
        let buf = match self.read_response(Duration::from_millis(490)) {
            Ok(b) => b,
            Err(e) => {
                warn!("Worker[{}] GET_CONFIG: port not open ({})", self.serial_path, e);
                return CommandResult::WriteError(format!("Port not open: {}", e));
            }
        };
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
        let frame = match protocol::build_set_config_frame(&config) {
            Ok(f) => f,
            Err(e) => {
                warn!("Worker[{}] SET_CONFIG refused: {}", self.serial_path, e);
                return CommandResult::WriteError(format!("Cannot send SET_PARA_CFG: {}", e));
            }
        };
        let bytes = frame.to_bytes();
        if self.write_frame(&bytes).is_err() {
            return CommandResult::WriteError("Failed to send SET_CONFIG".to_string());
        }
        // Wait for the ACK response frame (up to 200ms)
        std::thread::sleep(std::time::Duration::from_millis(10));
        let buf = match self.read_response(Duration::from_millis(190)) {
            Ok(b) => b,
            Err(e) => {
                warn!("Worker[{}] SET_CONFIG: port not open ({})", self.serial_path, e);
                return CommandResult::WriteError(format!("Port not open: {}", e));
            }
        };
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

    /// RESET: software reset the CH9329 chip.
    fn cmd_reset(&self) -> CommandResult {
        info!("Worker[{}] CMD_RESET", self.serial_path);
        let frame = protocol::build_reset_frame();
        let bytes = frame.to_bytes();
        if self.write_frame(&bytes).is_err() {
            return CommandResult::WriteError("Failed to send RESET".to_string());
        }
        // The chip reboots and forgets everything — nothing may be
        // suppressed until it comes back.
        self.last_sent_buttons.set(0);
        std::thread::sleep(std::time::Duration::from_millis(10));
        let buf = match self.read_response(Duration::from_millis(190)) {
            Ok(b) => b,
            Err(e) => {
                warn!("Worker[{}] RESET: port not open ({})", self.serial_path, e);
                return CommandResult::WriteError(format!("Port not open: {}", e));
            }
        };
        if protocol::parse_simple_response(&buf.unwrap_or_default()) {
            info!("Worker[{}] RESET: OK", self.serial_path);
        } else {
            warn!("Worker[{}] RESET: no ACK (expected — chip resets mid-command)", self.serial_path);
        }
        CommandResult::Ok
    }

    /// Read one complete response frame, resyncing on the `0x57 0xAB` header.
    ///
    /// Junk bytes before the header are discarded; the read stops as soon as
    /// a complete frame (header + `data_len` payload bytes + checksum) has
    /// arrived. Returns `Err(WorkerError::PortNotOpen)` if the port is
    /// closed; `Ok(None)` on timeout or read error with no data collected.
    fn read_response(&self, timeout: Duration) -> Result<Option<Vec<u8>>, WorkerError> {
        let start = std::time::Instant::now();
        let mut buf = Vec::new();
        while start.elapsed() < timeout {
            {
                let mut guard = lock_port(&self.port);
                let port = match guard.as_mut() {
                    Some(port) => port,
                    None => return Err(WorkerError::PortNotOpen),
                };
                let available: usize = port.bytes_to_read().unwrap_or(0).min(u32::MAX as u32) as usize;
                if available > 0 {
                    let chunk_size = available.min(64);
                    let mut tmp = vec![0u8; chunk_size];
                    match port.read(&mut tmp) {
                        Ok(n) => {
                            buf.extend_from_slice(&tmp[..n]);
                        }
                        Err(e) => {
                            debug!("Worker[{}] read_response: {}", self.serial_path, e);
                            return Ok(None);
                        }
                    }
                }
            }
            // Discard junk bytes before the frame header, then stop once the
            // complete frame has arrived.
            resync_to_frame_header(&mut buf);
            if frame_is_complete(&buf) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        // Resync once more: on timeout the buffer may still hold junk that
        // arrived after the last loop iteration.
        resync_to_frame_header(&mut buf);
        if buf.is_empty() {
            Ok(None)
        } else {
            Ok(Some(buf))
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
        let e = WorkerError::PortNotOpen;
        assert_eq!(format!("{}", e), "Serial port is not open");
    }

    #[test]
    fn test_new_with_baud_sets_baud_rate() {
        let (worker, _tx, _rx) = Worker::new_with_baud("/dev/ttyUSB0", 115_200);
        assert_eq!(worker.baud_rate, 115_200);
        // Default path stays at the protocol default.
        let (worker, _tx, _rx) = Worker::new("/dev/ttyUSB0");
        assert_eq!(worker.baud_rate, protocol::BAUD_RATE);
        drop(_tx);
    }

    #[test]
    fn test_write_frame_returns_port_not_open_when_closed() {
        // No serial port is open on a fresh Worker: write_frame must return a
        // structured PortNotOpen error, never panic.
        let (worker, tx, _rx) = Worker::new("/dev/ttyUSB0");
        let result = worker.write_frame(&[0x57, 0xAB]);
        assert!(matches!(result, Err(WorkerError::PortNotOpen)), "got {:?}", result);
        drop(tx);
    }

    #[test]
    fn test_read_response_returns_port_not_open_when_closed() {
        let (worker, tx, _rx) = Worker::new("/dev/ttyUSB0");
        let result = worker.read_response(Duration::from_millis(10));
        assert!(matches!(result, Err(WorkerError::PortNotOpen)), "got {:?}", result);
        drop(tx);
    }

    #[test]
    fn test_suppressed_mouse_report_logic() {
        use crate::protocol::build_mouse_report;

        // Zero motion, no buttons, nothing sent yet -> suppressed no-op.
        let noop = build_mouse_report(0, 0, 0, 0);
        assert!(Worker::is_suppressed_mouse_report(&noop, 0));

        // Zero motion but a button pressed vs last-sent 0 -> NOT suppressed
        // (a press must reach the device).
        let press = build_mouse_report(0x01, 0, 0, 0);
        assert!(!Worker::is_suppressed_mouse_report(&press, 0));

        // Zero motion, buttons released (last sent had left button) -> NOT
        // suppressed: this is the button-release packet the old code dropped.
        let release = build_mouse_report(0x00, 0, 0, 0);
        assert!(!Worker::is_suppressed_mouse_report(&release, 0x01));

        // Zero motion, same buttons as last sent -> suppressed.
        assert!(Worker::is_suppressed_mouse_report(&release, 0x00));

        // Any movement or wheel is never suppressed.
        let moved = build_mouse_report(0, 0, 1, 0);
        assert!(!Worker::is_suppressed_mouse_report(&moved, 0));
        let scrolled = build_mouse_report(0, 0, 0, -2);
        assert!(!Worker::is_suppressed_mouse_report(&scrolled, 0));
    }

    #[test]
    fn test_send_mouse_frame_release_not_dropped_when_port_closed() {
        // With no port open: a suppressed no-op returns Ok without touching
        // the port, while a release (mask changed) is not suppressed and
        // attempts a write — which fails with PortNotOpen surfaced as a
        // WriteError. The last-sent mask only changes on a successful write.
        let (worker, tx, _rx) = Worker::new("/dev/ttyUSB0");
        use crate::protocol::build_mouse_report;

        let release = build_mouse_report(0x00, 0, 0, 0);
        // last_sent_buttons starts at 0, so a zero-motion zero-button report
        // is suppressed (Ok, no write attempted).
        let result = worker.send_mouse_frame(&release);
        assert!(matches!(result, CommandResult::Ok), "got {:?}", result);

        // Simulate a prior press: mask 0x01 was last sent. Now a zero-motion
        // zero-button report is a release and must NOT be suppressed.
        worker.last_sent_buttons.set(0x01);
        let result = worker.send_mouse_frame(&release);
        assert!(
            matches!(result, CommandResult::WriteError(_)),
            "release must not be suppressed, got {:?}",
            result
        );
        // Failed write must not update the mask.
        assert_eq!(worker.last_sent_buttons.get(), 0x01);
        drop(tx);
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
            protocol::ADDR_DEVICE, cmd, 0,
        ];
        assert!(matches!(protocol::parse_ack(&response), Some(AckResult::Success { .. })));
    }

    #[test]
    fn test_ack_error_pattern() {
        let cmd = protocol::CMD_SEND_MS_REL_DATA | 0xC0;
        let response = [
            protocol::HEAD_HIGH, protocol::HEAD_LOW,
            protocol::ADDR_DEVICE, cmd, 0,
        ];
        assert!(matches!(protocol::parse_ack(&response), Some(AckResult::Error { .. })));
    }

    #[test]
    fn run_exits_promptly_when_port_cannot_open_and_sender_dropped() {
        let (worker, tx, _errors) = Worker::new("/dev/project-x-test-no-such-port");
        let started = std::time::Instant::now();
        let handle = std::thread::spawn(move || worker.run());
        // Let the first open attempt fail and the worker enter its wait.
        std::thread::sleep(Duration::from_millis(100));
        drop(tx);
        handle.join().expect("worker thread panicked");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "worker took {:?} to exit after sender dropped",
            started.elapsed()
        );
    }

    // ====================================================================
    // Test fixtures: in-memory serial port stub (never touches hardware)
    // ====================================================================

    use serialport::{ClearBuffer, DataBits, Error, ErrorKind, FlowControl, Parity, StopBits};
    use std::io::{Read, Write};

    /// Build a well-formed 7-byte ACK frame for `cmd` (LEN=1, zero payload).
    fn ack_frame(cmd: u8) -> Vec<u8> {
        protocol::Frame::new(protocol::ADDR_DEVICE, cmd | 0x80, &[0u8; 1]).to_bytes()
    }

    /// In-memory [`SerialPort`] stub: reads come from a pre-loaded queue,
    /// writes are recorded. Used to exercise the frame read/ACK paths
    /// without opening real serial hardware.
    struct MockPort {
        read_queue: std::collections::VecDeque<u8>,
        /// Write log, shared so tests can inspect the bytes the worker wrote
        /// after the port has been boxed into the `Worker`.
        written: Arc<Mutex<Vec<u8>>>,
        /// When true, every written frame is acknowledged immediately with
        /// its ACK frame (cmd | 0x80), simulating a healthy CH9329 that
        /// answers each write in order.
        auto_ack: bool,
    }

    impl MockPort {
        fn new(read_bytes: &[u8]) -> Self {
            Self {
                read_queue: read_bytes.iter().copied().collect(),
                written: Arc::new(Mutex::new(Vec::new())),
                auto_ack: false,
            }
        }

        /// Port that acknowledges every written frame as the real chip does,
        /// so each `await_ack_cmd` sees exactly one matching ACK.
        fn with_auto_ack() -> Self {
            Self {
                read_queue: std::collections::VecDeque::new(),
                written: Arc::new(Mutex::new(Vec::new())),
                auto_ack: true,
            }
        }

        /// Handle to the write log: clone it before boxing the port into the
        /// worker, then lock and inspect what was written.
        fn write_log(&self) -> Arc<Mutex<Vec<u8>>> {
            self.written.clone()
        }
    }

    impl std::io::Read for MockPort {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let mut n = 0;
            for slot in buf.iter_mut() {
                match self.read_queue.pop_front() {
                    Some(b) => {
                        *slot = b;
                        n += 1;
                    }
                    None => break,
                }
            }
            Ok(n)
        }
    }

    impl std::io::Write for MockPort {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(buf);
            if self.auto_ack
                && buf.len() >= protocol::FRAME_HEADER_SIZE + protocol::CHECKSUM_SIZE
            {
                // Simulate the CH9329: acknowledge the written command so
                // each write is paired with exactly one ACK, in write order.
                let cmd = buf[protocol::IDX_CMD];
                self.read_queue.extend(ack_frame(cmd));
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl SerialPort for MockPort {
        fn name(&self) -> Option<String> {
            Some("mock".to_string())
        }
        fn baud_rate(&self) -> Result<u32, Error> {
            Ok(protocol::BAUD_RATE)
        }
        fn data_bits(&self) -> Result<DataBits, Error> {
            Ok(DataBits::Eight)
        }
        fn flow_control(&self) -> Result<FlowControl, Error> {
            Ok(FlowControl::None)
        }
        fn parity(&self) -> Result<Parity, Error> {
            Ok(Parity::None)
        }
        fn stop_bits(&self) -> Result<StopBits, Error> {
            Ok(StopBits::One)
        }
        fn timeout(&self) -> Duration {
            Duration::from_millis(0)
        }
        fn set_baud_rate(&mut self, _baud_rate: u32) -> Result<(), Error> {
            Ok(())
        }
        fn set_data_bits(&mut self, _data_bits: DataBits) -> Result<(), Error> {
            Ok(())
        }
        fn set_flow_control(&mut self, _flow_control: FlowControl) -> Result<(), Error> {
            Ok(())
        }
        fn set_parity(&mut self, _parity: Parity) -> Result<(), Error> {
            Ok(())
        }
        fn set_stop_bits(&mut self, _stop_bits: StopBits) -> Result<(), Error> {
            Ok(())
        }
        fn set_timeout(&mut self, _timeout: Duration) -> Result<(), Error> {
            Ok(())
        }
        fn write_request_to_send(&mut self, _level: bool) -> Result<(), Error> {
            Ok(())
        }
        fn write_data_terminal_ready(&mut self, _level: bool) -> Result<(), Error> {
            Ok(())
        }
        fn read_clear_to_send(&mut self) -> Result<bool, Error> {
            Ok(false)
        }
        fn read_data_set_ready(&mut self) -> Result<bool, Error> {
            Ok(false)
        }
        fn read_ring_indicator(&mut self) -> Result<bool, Error> {
            Ok(false)
        }
        fn read_carrier_detect(&mut self) -> Result<bool, Error> {
            Ok(false)
        }
        fn bytes_to_read(&self) -> Result<u32, Error> {
            Ok(self.read_queue.len() as u32)
        }
        fn bytes_to_write(&self) -> Result<u32, Error> {
            Ok(0)
        }
        fn clear(&self, _buffer_to_clear: ClearBuffer) -> Result<(), Error> {
            Ok(())
        }
        fn try_clone(&self) -> Result<Box<dyn SerialPort>, Error> {
            Err(Error::new(ErrorKind::Unknown, "mock port cannot be cloned"))
        }
        fn set_break(&self) -> Result<(), Error> {
            Ok(())
        }
        fn clear_break(&self) -> Result<(), Error> {
            Ok(())
        }
    }

    #[test]
    fn test_mock_port_fixture_round_trip() {
        // Sanity-check the fixture itself: writes are recorded, reads pop
        // the pre-loaded queue.
        let mut port = MockPort::new(&[7]);
        port.write_all(&[1, 2, 3]).unwrap();
        assert_eq!(*port.write_log().lock().unwrap(), vec![1, 2, 3]);
        let mut buf = [0u8; 4];
        assert_eq!(port.read(&mut buf).unwrap(), 1);
        assert_eq!(buf[0], 7);
        assert_eq!(port.read(&mut buf).unwrap(), 0);
    }

    #[test]
    fn test_new_with_baud_rejects_unsupported_rate() {
        // 12345 is not a CH9329-supported rate: fall back to 9600, no panic.
        let (worker, tx, _rx) = Worker::new_with_baud("/dev/ttyUSB0", 12_345);
        assert_eq!(worker.baud_rate, protocol::BAUD_RATE);
        drop(tx);

        // Just outside the valid set also falls back.
        let (worker, tx, _rx) = Worker::new_with_baud("/dev/ttyUSB0", 9601);
        assert_eq!(worker.baud_rate, protocol::BAUD_RATE);
        drop(tx);

        // Every documented CH9329 rate is accepted unchanged.
        for rate in protocol::VALID_BAUDRATES {
            let (worker, tx, _rx) = Worker::new_with_baud("/dev/ttyUSB0", rate);
            assert_eq!(worker.baud_rate, rate);
            drop(tx);
        }
    }

    #[test]
    fn test_mouse_press_ack_timeout_then_release_still_written() {
        use crate::protocol::build_mouse_report;
        let (worker, tx, _rx) = Worker::new("/dev/ttyUSB0");
        // Silent device: writes succeed, ACKs never arrive.
        let port = MockPort::new(&[]);
        let writes = port.write_log();
        *lock_port(&worker.port) = Some(Box::new(port) as Box<dyn SerialPort>);

        // Press: written, ACK times out — but the mask advances on the
        // write, not on an ACK that may never come.
        let press = build_mouse_report(0x01, 0, 0, 0);
        let result = worker.send_mouse_frame(&press);
        assert!(matches!(result, CommandResult::Ok), "got {:?}", result);
        assert_eq!(
            worker.last_sent_buttons.get(),
            0x01,
            "mask must advance when the write succeeds, even without an ACK"
        );

        // Release (zero motion, buttons=0): differs from the written mask,
        // so it must NOT be suppressed — otherwise the button stays stuck
        // down on the target (the bug the write-based mask fixes).
        let release = build_mouse_report(0x00, 0, 0, 0);
        let result = worker.send_mouse_frame(&release);
        assert!(matches!(result, CommandResult::Ok), "got {:?}", result);
        assert_eq!(worker.last_sent_buttons.get(), 0x00);

        // Both frames actually reached the wire, press first.
        let mut expected = protocol::build_ms_rel_data_packet(&press).to_bytes();
        expected.extend_from_slice(&protocol::build_ms_rel_data_packet(&release).to_bytes());
        assert_eq!(*writes.lock().unwrap(), expected);
        drop(tx);
    }

    #[test]
    fn test_mouse_mask_updated_with_ack() {
        use crate::protocol::build_mouse_report;
        let (worker, tx, _rx) = Worker::new("/dev/ttyUSB0");
        let report = build_mouse_report(0x02, 0, 0, 0);

        // With a valid ACK in the queue, the mask advances after the write.
        let ack = ack_frame(protocol::CMD_SEND_MS_REL_DATA);
        *lock_port(&worker.port) = Some(Box::new(MockPort::new(&ack)) as Box<dyn SerialPort>);
        let result = worker.send_mouse_frame(&report);
        assert!(matches!(result, CommandResult::Ok), "got {:?}", result);
        assert_eq!(worker.last_sent_buttons.get(), 0x02);
        drop(tx);
    }

    #[test]
    fn test_disconnect_resets_button_mask() {
        let (worker, tx, _rx) = Worker::new("/dev/ttyUSB0");
        worker.last_sent_buttons.set(0x07);
        // No port is open: the release-keys write fails, but Disconnect must
        // still clear the port handle and the button mask.
        let result = worker.cmd_disconnect();
        assert!(matches!(result, CommandResult::Ok), "got {:?}", result);
        assert_eq!(worker.last_sent_buttons.get(), 0x00);
        assert!(!worker.is_connected());
        drop(tx);
    }

    #[test]
    fn test_resync_and_frame_complete_helpers() {
        // Junk before the header is dropped.
        let mut buf = vec![
            0x01, 0x02,
            protocol::HEAD_HIGH, protocol::HEAD_LOW, 0x05,
        ];
        resync_to_frame_header(&mut buf);
        assert_eq!(buf, vec![protocol::HEAD_HIGH, protocol::HEAD_LOW, 0x05]);

        // Pure junk with no header is dropped entirely.
        let mut buf = vec![0x01, 0x02, 0x03];
        resync_to_frame_header(&mut buf);
        assert!(buf.is_empty());

        // A trailing lone 0x57 is kept — it may be a split header.
        let mut buf = vec![0x01, protocol::HEAD_HIGH];
        resync_to_frame_header(&mut buf);
        assert_eq!(buf, vec![protocol::HEAD_HIGH]);

        // Empty buffer stays empty.
        let mut buf: Vec<u8> = Vec::new();
        resync_to_frame_header(&mut buf);
        assert!(buf.is_empty());

        // Completeness for a LEN=1 frame: header(5) + payload(1) + checksum(1).
        let mut frame = vec![
            protocol::HEAD_HIGH, protocol::HEAD_LOW, protocol::ADDR_DEVICE, 0x81, 1,
        ];
        assert!(!frame_is_complete(&frame)); // 5 bytes: payload + checksum missing
        frame.push(0x00);
        assert!(!frame_is_complete(&frame)); // 6 bytes: checksum missing
        frame.push(0x00);
        assert!(frame_is_complete(&frame)); // 7 bytes: complete

        // Junk at the front never counts as complete.
        let junk = vec![
            0xFF,
            protocol::HEAD_HIGH, protocol::HEAD_LOW, 0x81, 1, 0, 0,
        ];
        assert!(!frame_is_complete(&junk));
    }

    #[test]
    fn test_read_response_resyncs_on_junk() {
        let (worker, tx, _rx) = Worker::new("/dev/ttyUSB0");
        // Junk bytes, then a complete frame: read_response must discard the
        // junk and return exactly the frame starting at the header.
        let mut bytes = vec![0xDE, 0xAD, 0xBE];
        let frame = protocol::Frame::new(
            protocol::ADDR_DEVICE,
            protocol::CMD_GET_PARA_CFG | 0x80,
            &[0x42; 3],
        );
        bytes.extend_from_slice(&frame.to_bytes());
        *lock_port(&worker.port) = Some(Box::new(MockPort::new(&bytes)) as Box<dyn SerialPort>);
        let buf = worker
            .read_response(Duration::from_millis(200))
            .expect("port is open")
            .expect("frame should arrive");
        assert_eq!(buf[0], protocol::HEAD_HIGH);
        assert_eq!(buf[1], protocol::HEAD_LOW);
        assert_eq!(buf.len(), frame.len());
        assert_eq!(
            &buf[protocol::IDX_DATA..protocol::IDX_DATA + frame.data_len as usize],
            &frame.data[..frame.data_len as usize]
        );
        drop(tx);
    }

    #[test]
    fn test_await_ack_resyncs_junk_and_parses_ack() {
        let (worker, tx, _rx) = Worker::new("/dev/ttyUSB0");
        // Junk bytes, then a valid ACK frame: await_ack must resync past the
        // junk and parse the ACK as Success.
        let mut bytes = vec![0xFF, 0xFF];
        bytes.extend_from_slice(&ack_frame(protocol::CMD_SEND_MS_REL_DATA));
        *lock_port(&worker.port) = Some(Box::new(MockPort::new(&bytes)) as Box<dyn SerialPort>);
        assert!(worker.await_ack_cmd(None).is_ok());
        drop(tx);
    }

    #[test]
    fn test_await_ack_timeout_when_device_silent() {
        let (worker, tx, _rx) = Worker::new("/dev/ttyUSB0");
        // Open port, device never responds: AckTimeout, no panic.
        *lock_port(&worker.port) = Some(Box::new(MockPort::new(&[])) as Box<dyn SerialPort>);
        assert!(matches!(
            worker.await_ack_cmd(None),
            Err(WorkerError::AckTimeout)
        ));
        drop(tx);
    }

    #[test]
    fn test_await_ack_cmd_skips_mismatched_frame() {
        let (worker, tx, _rx) = Worker::new("/dev/ttyUSB0");

        // A keyboard ACK arrives while waiting for the mouse ACK: its CMD
        // (0x82) matches neither 0x85 nor 0xC5, so it is drained as a stray —
        // with no mouse ACK behind it, the wait ends in AckTimeout.
        let stray = ack_frame(protocol::CMD_SEND_KB_GENERAL_DATA);
        *lock_port(&worker.port) = Some(Box::new(MockPort::new(&stray)) as Box<dyn SerialPort>);
        assert!(matches!(
            worker.await_ack_cmd(Some(protocol::CMD_SEND_MS_REL_DATA)),
            Err(WorkerError::AckTimeout)
        ));

        // Stray keyboard ACK followed by the matching mouse ACK: the stray is
        // skipped and the real ACK returned.
        let mut bytes = ack_frame(protocol::CMD_SEND_KB_GENERAL_DATA);
        bytes.extend_from_slice(&ack_frame(protocol::CMD_SEND_MS_REL_DATA));
        *lock_port(&worker.port) = Some(Box::new(MockPort::new(&bytes)) as Box<dyn SerialPort>);
        assert!(worker
            .await_ack_cmd(Some(protocol::CMD_SEND_MS_REL_DATA))
            .is_ok());

        // Without an expected command, the first complete frame is accepted
        // regardless of its CMD (legacy behavior).
        let mut bytes = ack_frame(protocol::CMD_SEND_KB_GENERAL_DATA);
        bytes.extend_from_slice(&ack_frame(protocol::CMD_SEND_MS_REL_DATA));
        *lock_port(&worker.port) = Some(Box::new(MockPort::new(&bytes)) as Box<dyn SerialPort>);
        assert!(worker.await_ack_cmd(None).is_ok());
        drop(tx);
    }

    #[test]
    fn test_release_all_sends_keyboard_and_mouse_up_frames() {
        let (worker, tx, err_rx) = Worker::new("/dev/ttyUSB0");
        worker.last_sent_buttons.set(0x01);
        // Echoing port: each written frame is acknowledged as the real chip
        // does, so every await sees exactly one matching ACK.
        let port = MockPort::with_auto_ack();
        let writes = port.write_log();
        *lock_port(&worker.port) = Some(Box::new(port) as Box<dyn SerialPort>);

        let result = worker.send_release_all_frame();
        assert!(matches!(result, CommandResult::Ok), "got {:?}", result);

        // Both all-up frames were written: the keyboard zeroed report, then a
        // zeroed relative-mouse report (the fix: the mouse frame used to be
        // missing, leaving buttons stuck down on the chip).
        let kb_up = Frame::new(
            protocol::ADDR_HOST,
            protocol::CMD_SEND_KB_GENERAL_DATA,
            &[0u8; 8],
        )
        .to_bytes();
        let mouse_up =
            protocol::build_ms_rel_data_packet(&protocol::build_mouse_report(0, 0, 0, 0))
                .to_bytes();
        let mut expected = kb_up;
        expected.extend_from_slice(&mouse_up);
        assert_eq!(*writes.lock().unwrap(), expected);
        assert_eq!(worker.last_sent_buttons.get(), 0x00);

        // Both ACKs matched. The old shape wrote both frames back to back and
        // then awaited two ACKs: the first await drained BOTH ACKs into its
        // local buffer and discarded the second, so the mouse wait always
        // ended in a false AckTimeout on the error channel.
        assert!(
            matches!(err_rx.try_recv(), Err(crossbeam_channel::TryRecvError::Empty)),
            "a healthy device must not produce AckTimeout (or any error) for release-all"
        );
        drop(tx);
    }

    #[test]
    fn disconnected_action_classifies_every_variant() {
        use DisconnectedAction::*;
        assert_eq!(disconnected_action(&Command::SendKeys { key_code: 4, modifier: 0 }), DiscardInput);
        assert_eq!(disconnected_action(&Command::SendKeysMulti { modifier: 0, keys: [0; MAX_KEYS_PER_REPORT] }), DiscardInput);
        assert_eq!(disconnected_action(&Command::ReleaseKeys), DiscardInput);
        assert_eq!(disconnected_action(&Command::ReleaseAll), DiscardInput);
        assert_eq!(disconnected_action(&Command::SendMouse { buttons: 1, dx: 0, dy: 0, wheel: 0 }), DiscardInput);
        assert_eq!(disconnected_action(&Command::Connect("x".into())), Control);
        assert_eq!(disconnected_action(&Command::Disconnect), Control);
        assert_eq!(disconnected_action(&Command::ToggleForward(true)), Control);
        assert_eq!(disconnected_action(&Command::GetConfig), DropConfig);
        assert_eq!(disconnected_action(&Command::SetConfig(vec![0; 50])), DropConfig);
        assert_eq!(disconnected_action(&Command::Reset), DropConfig);
    }

    #[test]
    fn wait_for_retry_honours_deadline_under_continuous_stream() {
        let (mut worker, tx, _errors) = Worker::new("/dev/project-x-test-no-such-port");
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop2 = stop.clone();
        let feeder = std::thread::spawn(move || {
            let mut id = 0u64;
            while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
                let msg = CH9329Message {
                    id,
                    command: Command::SendKeys { key_code: 4, modifier: 0 },
                };
                if tx.send_timeout(msg, Duration::from_millis(10)).is_err()
                    && stop2.load(std::sync::atomic::Ordering::Relaxed)
                {
                    break;
                }
                id += 1;
            }
            tx
        });
        let started = Instant::now();
        let retry = worker.wait_for_retry(Duration::from_millis(200));
        let elapsed = started.elapsed();
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _tx = feeder.join().expect("feeder panicked");
        assert!(retry, "deadline must ask for an open retry");
        assert!(elapsed < Duration::from_secs(2), "took {:?}", elapsed);
        assert!(worker.needs_release, "discarded input must mark needs_release");
    }

    #[test]
    fn wait_for_retry_zero_interval_returns_without_receiving() {
        let (mut worker, tx, _errors) = Worker::new("/dev/project-x-test-no-such-port");
        tx.send(CH9329Message { id: 1, command: Command::ReleaseAll }).unwrap();
        assert!(worker.wait_for_retry(Duration::ZERO));
        // The queued message was not consumed.
        assert_eq!(worker.rx.len(), 1);
    }

    #[test]
    fn input_while_disconnected_is_discarded_not_replayed() {
        let (mut worker, tx, _errors) = Worker::new("/dev/project-x-test-no-such-port");
        for id in 0..40u64 {
            tx.send(CH9329Message {
                id,
                command: if id % 2 == 0 {
                    Command::SendKeys { key_code: 4, modifier: 0 }
                } else {
                    Command::SendMouse { buttons: 1, dx: 1, dy: 1, wheel: 0 }
                },
            })
            .ok();
            if tx.len() >= 30 {
                // Drain via the worker so the bounded channel never blocks.
                let _ = worker.wait_for_retry(Duration::from_millis(20));
            }
        }
        let _ = worker.wait_for_retry(Duration::from_millis(20));
        assert!(worker.rx.is_empty(), "nothing may stay queued");
        assert!(worker.needs_release);

        // Connect a mock port: only the release-all pair is written.
        let port = MockPort::with_auto_ack();
        let writes = port.write_log();
        *lock_port(&worker.port) = Some(Box::new(port) as Box<dyn SerialPort>);
        worker.release_after_reconnect();
        let kb_up = Frame::new(protocol::ADDR_HOST, protocol::CMD_SEND_KB_GENERAL_DATA, &[0u8; 8]).to_bytes();
        let mouse_up = protocol::build_ms_rel_data_packet(&protocol::build_mouse_report(0, 0, 0, 0)).to_bytes();
        let mut expected = kb_up;
        expected.extend_from_slice(&mouse_up);
        assert_eq!(*writes.lock().unwrap(), expected, "release-all must be the only traffic, first");
        assert!(!worker.needs_release);

        // A second reconnect with nothing held sends nothing more.
        worker.release_after_reconnect();
        assert_eq!(writes.lock().unwrap().len(), expected.len());
    }

    #[test]
    fn undelivered_release_keeps_needs_release_set() {
        // No port open: the release-all cannot be delivered, so the flag
        // must survive for the next (re)open instead of being cleared.
        let (mut worker, _tx, _errors) = Worker::new("/dev/project-x-test-no-such-port");
        worker.needs_release = true;
        worker.release_after_reconnect();
        assert!(worker.needs_release, "a failed release must be retried later");

        // Once a port is there, the release goes out and the flag clears.
        let port = MockPort::with_auto_ack();
        *lock_port(&worker.port) = Some(Box::new(port) as Box<dyn SerialPort>);
        worker.release_after_reconnect();
        assert!(!worker.needs_release);
    }

    #[test]
    fn control_commands_take_effect_while_disconnected() {
        let (mut worker, _tx, _errors) = Worker::new("/dev/old");
        let connect = CH9329Message { id: 1, command: Command::Connect("/dev/new".into()) };
        assert!(worker.handle_disconnected_command(&connect), "path change retries now");
        assert_eq!(worker.serial_path(), "/dev/new");
        let tog = CH9329Message { id: 2, command: Command::ToggleForward(true) };
        assert!(!worker.handle_disconnected_command(&tog));
        assert!(worker.forwarding_enabled);
        for c in [Command::GetConfig, Command::SetConfig(vec![0; 50]), Command::Reset] {
            let m = CH9329Message { id: 3, command: c };
            assert!(!worker.handle_disconnected_command(&m));
        }
        assert!(!worker.needs_release, "config drops are not input");
    }
}
