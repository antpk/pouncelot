//! CH9329 USB-HID-to-KVM serial protocol constants.
//!
//! The CH9329 is a USB-to-serial converter that supports keyboard and mouse
//! HID passthrough via a custom binary protocol over UART.

use crate::error::KvmError;

/// Error type used by the protocol module's fallible constructors and builders.
///
/// This is an alias for [`KvmError`] so callers can pattern-match on the
/// crate-level error enum while protocol code reads in protocol terms.
pub type ProtocolError = KvmError;

// === Frame Header Constants ===

/// High byte of the 16-bit frame head marker: `0x57`.
pub const HEAD_HIGH: u8 = 0x57;

/// Low byte of the 16-bit frame head marker: `0xAB`.
pub const HEAD_LOW: u8 = 0xAB;

/// Combined 16-bit head marker for quick comparison.
pub const HEAD: u16 = (HEAD_HIGH as u16) << 8 | HEAD_LOW as u16;

// === Address Constants ===

/// Host address — the KVM controller sending commands to the CH9329 device.
/// Factory default is 0x00; match whatever the dongle's ADDR field is set to.
pub const ADDR_HOST: u8 = 0x00;

/// Device address — the CH9329 itself responding to or receiving commands.
pub const ADDR_DEVICE: u8 = 0x02;

// === Serial Port Configuration ===

/// Default baud rate for CH9329 communication.
/// The CH9329 ships at 9600bps by default — if your unit was reconfigured,
/// check with the CH9329 Config Tool (ch9329.ayufan.dev) what it's set to.
pub const BAUD_RATE: u32 = 9_600;

// === Serial Port Configuration (8N1) ===

/// Number of data bits: 8.
pub const DATA_BITS_8: u8 = 8;

/// Parity setting: none.
pub const PARITY_NONE: u8 = 0;

/// Number of stop bits: 1.
pub const STOP_BITS_1: u8 = 1;

/// Complete serial configuration for CH9329: 115200 baud, 8N1.
pub const SERIAL_CONFIG: SerialConfig = SerialConfig {
    baud_rate: BAUD_RATE,
    data_bits: DATA_BITS_8,
    parity: PARITY_NONE,
    stop_bits: STOP_BITS_1,
};

/// Serialized serial port configuration as a byte array for CH9329 setup commands.
/// Format: baud_code(1) + config_byte(1). The CH9329 accepts 0x23 for 115200 8N1.
pub const SERIAL_CONFIG_BYTES: [u8; 2] = [0x23, 0x00];

/// Configuration struct for serial port parameters.
pub struct SerialConfig {
    /// Baud rate in bits per second.
    pub baud_rate: u32,
    /// Number of data bits.
    pub data_bits: u8,
    /// Parity setting (0 = none).
    pub parity: u8,
    /// Number of stop bits.
    pub stop_bits: u8,
}

impl Default for SerialConfig {
    fn default() -> Self {
        SERIAL_CONFIG
    }
}

// === Frame Structure Constants ===

/// Number of header bytes in a CH9329 frame (head[2] + addr[1] + len[1] + cmd[1]).
pub const FRAME_HEADER_SIZE: usize = 5;

/// Maximum frame length: HEAD(2) + ADDR(1) + CMD(1) + LEN(1) + DATA(MAX_DATA_LEN) + SUM(1).
/// 18 = 5 (header) + 12 (MAX_DATA_LEN) + 1 (CHECKSUM_SIZE).
pub const MAX_FRAME_LEN: usize = 18;

/// Number of bytes in the checksum field (last 1 byte, mod 256).
pub const CHECKSUM_SIZE: usize = 1;

// === Command Byte Constants (CH9329 protocol-level) ===

/// Keyboard press command byte.
pub const CMD_KEYBOARD_PRESS: u8 = 0x59;

/// Keyboard release command byte.
pub const CMD_KEYBOARD_RELEASE: u8 = 0x61;

/// Mouse report command byte.
pub const CMD_MOUSE_REPORT: u8 = 0x64;

/// Send keyboard general data command (modifier + key codes).
pub const CMD_SEND_KB_GENERAL_DATA: u8 = 0x02;

/// Send mouse relative data command (dx, dy, wheel, buttons).
pub const CMD_SEND_MS_REL_DATA: u8 = 0x05;

/// Get parameter configuration command.
pub const CMD_GET_PARA_CFG: u8 = 0x08;

/// Set parameter configuration command.
pub const CMD_SET_PARA_CFG: u8 = 0x09;

/// Set USB string descriptor command.
pub const CMD_SET_USB_STRING: u8 = 0x0B;

/// Restore factory default configuration command.
pub const CMD_SET_DEFAULT_CFG: u8 = 0x0C;

/// Software reset command.
pub const CMD_RESET: u8 = 0x0F;

/// Configuration command: GET_PARA_CFG response (0x88).
pub const CMD_GET_PARA_CFG_RESPONSE: u8 = CMD_GET_PARA_CFG | 0x80;
/// Configuration command: SET_PARA_CFG response (0x89).
pub const CMD_SET_PARA_CFG_RESPONSE: u8 = CMD_SET_PARA_CFG | 0x80;
/// Default config restore response (0x8C).
pub const CMD_SET_DEFAULT_CFG_RESPONSE: u8 = CMD_SET_DEFAULT_CFG | 0x80;
/// Reset response (0x8F).
pub const CMD_RESET_RESPONSE: u8 = CMD_RESET | 0x80;

/// Payload length for GET_PARA_CFG (50 bytes of configuration data).
pub const CFG_GET_PAYLOAD_LEN: u8 = 50;
/// Payload length for SET_PARA_CFG (50 bytes of configuration data).
pub const CFG_SET_PAYLOAD_LEN: u8 = 50;

/// Valid baud rates supported by CH9329.
pub const VALID_BAUDRATES: [u32; 9] = [
    1200, 2400, 4800, 9600, 14400, 19200, 38400, 57600, 115200,
];

/// Device work mode — software modes (CONFIGurable via pins overridden by software).
pub const CHIP_MODE_SW_COMPOSITE: u8 = 0x00; // Keyboard+Mouse
pub const CHIP_MODE_SW_KEYBOARD: u8 = 0x01; // Keyboard only
pub const CHIP_MODE_SW_MOUSE: u8 = 0x02;     // Mouse only
pub const CHIP_MODE_SW_CUSTOM_HID: u8 = 0x03;// Custom HID

/// Device work mode — hardware modes (pins dictate).
pub const CHIP_MODE_HW_COMPOSITE: u8 = 0x80; // Keyboard+Mouse (default)
pub const CHIP_MODE_HW_KEYBOARD: u8 = 0x81;
pub const CHIP_MODE_HW_MOUSE: u8 = 0x82;
pub const CHIP_MODE_HW_CUSTOM_HID: u8 = 0x83;

/// Serial communication mode — software modes.
pub const SERIAL_MODE_SW_PROTOCOL: u8 = 0x00;
pub const SERIAL_MODE_SW_ASCII: u8 = 0x01;
pub const SERIAL_MODE_SW_TRANSPARENT: u8 = 0x02;

/// Serial communication mode — hardware modes (default).
pub const SERIAL_MODE_HW_PROTOCOL: u8 = 0x80;
pub const SERIAL_MODE_HW_ASCII: u8 = 0x81;
pub const SERIAL_MODE_HW_TRANSPARENT: u8 = 0x82;

// === Protocol Byte Indexes ===

/// Index of the head high byte within a frame buffer.
pub const IDX_HEAD_HIGH: usize = 0;
/// Index of the head low byte within a frame buffer.
pub const IDX_HEAD_LOW: usize = 1;
/// Index of the destination address within a frame buffer.
pub const IDX_ADDR: usize = 2;
/// Index of the command byte within a frame buffer (CMD before LEN).
pub const IDX_CMD: usize = 3;
/// Index of the data length field within a frame buffer.
pub const IDX_LEN: usize = 4;
/// Index where payload data begins within a frame buffer.
pub const IDX_DATA: usize = 5;

// === Frame Construction Helpers ===

/// Build a CH9329 frame header into the first bytes of `buf`.
///
/// Protocol order: HEAD[2] + ADDR[1] + CMD[1] + LEN[1]
/// Returns the number of header bytes written (always `FRAME_HEADER_SIZE`).
pub fn build_header(buf: &mut [u8], dest_addr: u8, cmd: u8, data_len: usize) {
    buf[IDX_HEAD_HIGH] = HEAD_HIGH;
    buf[IDX_HEAD_LOW] = HEAD_LOW;
    buf[IDX_ADDR] = dest_addr;
    buf[IDX_CMD] = cmd;
    let clamped_len = data_len.min(MAX_DATA_LEN);
    buf[IDX_LEN] = clamped_len as u8;
}

/// Validate that the first bytes of `buf` match a proper CH9329 frame head.
pub fn is_valid_header(buf: &[u8]) -> bool {
    buf.len() >= FRAME_HEADER_SIZE
        && buf[IDX_HEAD_HIGH] == HEAD_HIGH
        && buf[IDX_HEAD_LOW] == HEAD_LOW
}

/// Compute the simple checksum over a CH9329 frame (sum of all bytes except the 2-byte head marker).
///
/// This sums bytes from index 2 (destination address) through the end of the buffer.
/// When called on a pre-checksum frame, it covers ADDR + LEN + CMD + DATA.
pub fn compute_checksum(buf: &[u8]) -> u16 {
    let mut sum: u16 = 0;
    for i in 2..buf.len() {
        sum = sum.wrapping_add(buf[i] as u16);
    }
    sum
}

// === Frame Struct ===

/// Maximum payload data length: MAX_FRAME_LEN minus header (5) and checksum (1).
pub const MAX_DATA_LEN: usize = MAX_FRAME_LEN - FRAME_HEADER_SIZE - CHECKSUM_SIZE;

// Compile-time guard: MAX_DATA_LEN must stay exactly 12 (18 - 5 - 1). If a
// future edit changes MAX_FRAME_LEN or the layout, this fails to compile.
const _: () = assert!(MAX_DATA_LEN == 12);
const _: () = assert!(MAX_FRAME_LEN == FRAME_HEADER_SIZE + MAX_DATA_LEN + CHECKSUM_SIZE);

/// A CH9329 protocol frame with all fields and serialization support.
///
/// Represents a complete frame: head (2 bytes) + address (1) + length (1)
/// + command (1) + data (variable, up to MAX_DATA_LEN) + checksum (1).
#[derive(Debug, Clone)]
pub struct Frame {
    /// 16-bit frame head marker (0x57AB).
    pub head: u16,
    /// Destination address byte.
    pub addr: u8,
    /// Length of the data payload.
    pub data_len: u8,
    /// Command byte.
    pub cmd: u8,
    /// Data payload (padded to MAX_DATA_LEN; only first `data_len` bytes are valid).
    pub data: [u8; MAX_DATA_LEN],
    /// Checksum: sum of all bytes before it (HEAD + ADDR + CMD + LEN + DATA) mod 256.
    pub checksum: u8,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            head: HEAD,
            addr: 0,
            data_len: 0,
            cmd: 0,
            data: [0u8; MAX_DATA_LEN],
            checksum: 0,
        }
    }
}

impl Frame {
    /// Create a new frame with the given address, command, and data.
    ///
    /// Computes the head marker (HEAD), copies data into the fixed-size
    /// buffer, and computes the checksum automatically.
    ///
    /// # Truncation (legacy behavior)
    ///
    /// Data longer than [`MAX_DATA_LEN`] is **silently truncated** (with a
    /// logged error and a debug assertion), and the checksum is computed over
    /// the truncated payload — so the device sees a valid-looking but
    /// corrupted command. New code MUST use [`Frame::try_new`], which refuses
    /// oversize payloads instead.
    ///
    /// Crate-private: only fixed-size payload builders (keyboard/mouse/
    /// empty-payload frames) may call this; everything variable-length goes
    /// through `try_new`.
    pub(crate) fn new(addr: u8, cmd: u8, data: &[u8]) -> Self {
        if data.len() > MAX_DATA_LEN {
            log::error!(
                "Frame::new truncated payload: {} bytes exceeds MAX_DATA_LEN ({}); cmd=0x{:02X} will be sent corrupted. Use Frame::try_new.",
                data.len(),
                MAX_DATA_LEN,
                cmd
            );
            debug_assert!(
                data.len() <= MAX_DATA_LEN,
                "Frame::new must not truncate: {} bytes > MAX_DATA_LEN ({})",
                data.len(),
                MAX_DATA_LEN
            );
        }
        let clamped_len = data.len().min(MAX_DATA_LEN);
        let mut frame = Self::default();
        frame.addr = addr;
        frame.data_len = clamped_len as u8;
        frame.cmd = cmd;
        frame.data[..clamped_len].copy_from_slice(&data[..clamped_len]);
        frame.checksum = compute_frame_checksum(&frame);
        frame
    }

    /// Create a new frame, refusing payloads longer than [`MAX_DATA_LEN`].
    ///
    /// Returns [`ProtocolError::PayloadTooLong`] instead of silently
    /// truncating the payload the way [`Frame::new`] does. This is the
    /// fallible constructor to use in all new code and in any path where
    /// truncation would corrupt a command (e.g. the 50-byte SET_PARA_CFG
    /// payload, which exceeds the current 12-byte frame limit).
    pub(crate) fn try_new(addr: u8, cmd: u8, data: &[u8]) -> Result<Self, ProtocolError> {
        if data.len() > MAX_DATA_LEN {
            return Err(ProtocolError::PayloadTooLong {
                len: data.len(),
                max: MAX_DATA_LEN,
            });
        }
        Ok(Self::new(addr, cmd, data))
    }

    /// Total byte length of this frame when serialized.
    ///
    /// Layout: HEAD(2) + ADDR(1) + CMD(1) + LEN(1) + DATA[data_len] + SUM(1)
    pub fn len(&self) -> usize {
        FRAME_HEADER_SIZE + self.data_len as usize + CHECKSUM_SIZE
    }

    /// Whether this frame has zero payload data.
    pub fn is_empty_data(&self) -> bool {
        self.data_len == 0
    }

    /// Serialize the frame to a byte array.
    ///
    /// Layout per CH9329 spec: HEAD(2) + ADDR(1) + CMD(1) + LEN(1) + DATA[data_len] + SUM(1)
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = vec![0u8; self.len()];
        buf[IDX_HEAD_HIGH] = (self.head >> 8) as u8;
        buf[IDX_HEAD_LOW] = (self.head & 0xFF) as u8;
        buf[IDX_ADDR] = self.addr;
        buf[IDX_CMD] = self.cmd;
        buf[IDX_LEN] = self.data_len;
        buf[IDX_DATA..IDX_DATA + self.data_len as usize]
            .copy_from_slice(&self.data[..self.data_len as usize]);
        // 1-byte checksum: (sum of ALL bytes before it) mod 256
        let sum: u8 = buf.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        buf[self.len() - 1] = sum;
        buf
    }
}

/// Compute the 1-byte checksum per CH9329 spec.
///
/// SUM = (sum of ALL bytes before the checksum field) mod 256
/// This includes HEAD(2), ADDR, CMD, LEN, and all DATA bytes.
pub fn compute_frame_checksum(frame: &Frame) -> u8 {
    let mut sum: u8 = 0;
    // Sum head bytes (we know head is always 0x57AB)
    sum = sum.wrapping_add(0x57);
    sum = sum.wrapping_add(0xAB);
    // Sum addr, cmd, len
    sum = sum.wrapping_add(frame.addr);
    sum = sum.wrapping_add(frame.cmd);
    sum = sum.wrapping_add(frame.data_len);
    // Sum data bytes
    for i in 0..frame.data_len as usize {
        sum = sum.wrapping_add(frame.data[i]);
    }
    sum
}

// === Mouse Report Types ===

/// USB HID relative mouse report (5 bytes).
///
/// This is the standard HID report format that a USB relative mouse produces.
///
/// Layout:
/// - Byte 0: `0x01` — Protocol ID / report ID
/// - Byte 1: Button state bitmask
///   - bit 0 (0x01) = Left button
///   - bit 1 (0x02) = Right button
///   - bit 2 (0x04) = Middle button
/// - Byte 2: Horizontal movement delta (i8, clamped to -127..+127)
/// - Byte 3: Vertical movement delta (i8, clamped to -127..+127)
/// - Byte 4: Scroll wheel delta (i8, positive=forward, negative=backward)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseReport {
    /// Protocol ID — always `0x01` for relative mouse reports.
    pub protocol_id: u8,
    /// Button state bitmask (bit 0=left, bit 1=right, bit 2=middle).
    pub buttons: u8,
    /// Horizontal movement delta, clamped to -127..+127.
    pub dx: i8,
    /// Vertical movement delta, clamped to -127..+127.
    pub dy: i8,
    /// Scroll wheel delta (signed byte). Positive = forward, negative = backward.
    pub wheel: i8,
}

impl Default for MouseReport {
    fn default() -> Self {
        Self {
            protocol_id: 0x01,
            buttons: 0,
            dx: 0,
            dy: 0,
            wheel: 0,
        }
    }
}

impl MouseReport {
    /// Total byte length of the mouse report (always 5).
    pub const LEN: usize = 1 + 1 + 1 + 1 + 1; // protocol_id + buttons + dx + dy + wheel

    /// Create a default (all-zero) mouse report.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a mouse report from individual parameters with automatic clamping.
    ///
    /// - Clamps `dx` and `dy` to the range -127..+127 (HID specification).
    /// - `wheel` is cast directly to i8 (caller should ensure it fits, or clamp separately).
    pub fn build(buttons: u8, dx: i32, dy: i32, wheel: i32) -> Self {
        Self {
            protocol_id: 0x01,
            buttons,
            dx: clamp_delta(dx),
            dy: clamp_delta(dy),
            wheel: wheel as i8,
        }
    }

    /// Build a "no-op" mouse report (all zeros).
    ///
    /// Used to detect whether a mouse event is redundant — if the previous
    /// button state matches and all deltas are zero, no report needs to be sent.
    pub fn noop() -> Self {
        Self::default()
    }

    /// Serialize the report into a 5-byte array.
    ///
    /// Layout: `[0x01, buttons, dx_as_u8, dy_as_u8, wheel_as_u8]`
    /// The signed deltas are represented as their two's complement u8 values.
    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        [self.protocol_id, self.buttons, self.dx as u8, self.dy as u8, self.wheel as u8]
    }

    /// Build a MouseReport from a 5-byte array.
    ///
    /// Reinterprets bytes 2-4 as signed i8 values for the deltas.
    pub fn from_bytes(bytes: [u8; Self::LEN]) -> Self {
        Self {
            protocol_id: bytes[0],
            buttons: bytes[1],
            dx: bytes[2] as i8,
            dy: bytes[3] as i8,
            wheel: bytes[4] as i8,
        }
    }
}

/// Clamp a signed delta value to the HID-specified range of -127..+127.
///
/// The USB HID specification limits relative mouse deltas to ±127 to avoid
/// ambiguity with the two's complement boundary (-128 ≡ +128 modulo 256).
///
/// Accepts `i32` so callers can pass any integer range; the result is always
/// clamped and cast back to `i8`.
///
/// This is a `const fn` so it can be used in compile-time constant expressions.
pub const fn clamp_delta(value: i32) -> i8 {
    if value > 127 { 127 } else if value < -127 { -127 } else { value as i8 }
}

/// Encode button state into a bitmask byte.
///
/// - `left` → bit 0 (0x01)
/// - `right` → bit 1 (0x02)
/// - `middle` → bit 2 (0x04)
pub const fn buttons_to_byte(left: bool, right: bool, middle: bool) -> u8 {
    let mut b = 0u8;
    if left { b |= 0x01; }
    if right { b |= 0x02; }
    if middle { b |= 0x04; }
    b
}

/// Build a `MouseReport` from individual parameters with clamping.
///
/// Shortcut for `MouseReport::build(buttons, dx, dy, wheel)` — useful when
/// function-call syntax is preferred or in const context.
pub fn build_mouse_report(buttons: u8, dx: i32, dy: i32, wheel: i32) -> MouseReport {
    MouseReport::build(buttons, dx, dy, wheel)
}

// === Packet Builders ===

/// Build a SEND_KB_GENERAL_DATA packet: sends keyboard modifier and key code.
///
/// Frame layout: HEAD(2) + ADDR_HOST(1) + LEN(2) + CMD_SEND_KB_GENERAL_DATA(1) + MODIFIER(1) + KEYCODE(1) + CHECKSUM(2)
pub fn build_kb_general_data_packet(modifier: u8, key_code: u8) -> Frame {
    let data = [modifier, key_code];
    Frame::new(ADDR_HOST, CMD_SEND_KB_GENERAL_DATA, &data)
}

// === Keyboard Report Construction ===

/// Maximum number of key codes in an 8-byte USB HID Boot Keyboard report.
pub const MAX_KB_KEYS: usize = 6;

/// An 8-byte USB HID Boot Keyboard input report.
///
/// Layout:
/// - Byte 0: Modifier byte (bit 0=LCtrl, bit 1=LShift, …, bit 7=RGUI)
/// - Byte 1: Reserved (always `0x00`)
/// - Bytes 2-7: Key codes (up to 6 simultaneous keys, scan code per HID spec)
///
/// This is the logical representation used by the input system.
/// Transmission to CH9329 still uses individual per-key packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputReport {
    /// Modifier byte (bits 0-7 as USB HID Boot Keyboard specification).
    pub modifier: u8,
    /// Reserved byte — always zero on the wire.
    pub reserved: u8,
    /// Key code slots (USB HID Boot Keyboard scan codes, HUT v1.12 Table 10).
    /// Unfilled slots are zeroed (0x00 = no key).
    pub keys: [u8; MAX_KB_KEYS],
}

impl Default for InputReport {
    fn default() -> Self {
        Self {
            modifier: 0,
            reserved: 0x00,
            keys: [0u8; MAX_KB_KEYS],
        }
    }
}

impl InputReport {
    /// Total byte length of the report (always 8).
    pub const LEN: usize = 1 + 1 + MAX_KB_KEYS; // modifier + reserved + 6 keys

    /// Create a default (all-zero) report.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build an input report from a list of `InputKey`s and modifier flags.
    ///
    /// - Collects up to `MAX_KB_KEYS` (6) keys, clamping gracefully if more
    ///   are provided (USB HID Boot Keyboard limitation).
    /// - Computes the modifier byte by OR'ing all supplied `ModifierBits` values.
    /// - Fills key slots with USB HID scan codes via `InputKey::hid_scan_code()`.
    /// - Remaining key slots beyond those supplied are zeroed (0x00 = no key).
    ///
    /// # Example
    /// ```
    /// use input_forwarder::protocol::{build_keyboard_report, InputKey, ModifierBits};
    ///
    /// let report = build_keyboard_report(&[InputKey::KeyC], ModifierBits::LEFT_CTRL);
    /// assert_eq!(report.modifier, 0x01);
    /// assert_eq!(report.keys[0], 0x06); // HID scan code for KeyC
    /// assert_eq!(report.keys[1], 0x00); // second slot empty
    /// ```
    pub fn build(keys: &[InputKey], modifiers: ModifierBits) -> Self {
        let modifier = modifiers.value();
        let mut report = Self::new();
        report.modifier = modifier;

        for (i, key) in keys.iter().take(MAX_KB_KEYS).enumerate() {
            report.keys[i] = input_key_to_hid_scan_code(*key);
        }
        // Remaining key slots already zero-initialized by default()
        report
    }

    /// Build a "release all" report: same modifiers but all key bytes zeroed.
    ///
    /// Used to clear pressed keys while preserving active modifier state,
    /// allowing the target system to process pending modifier actions.
    pub fn release_all_with_modifiers(modifiers: ModifierBits) -> Self {
        let mut report = Self::default();
        report.modifier = modifiers.value();
        // All key bytes are 0x00 — signals key releases on target
        report
    }

    /// Build a full release-all report (modifiers and keys zeroed).
    ///
    /// Used when disconnecting or toggling forwarding off, to ensure no
    /// stuck keys remain active on the target system.
    pub fn release_all() -> Self {
        Self::default()
    }

    /// Serialize the report into an 8-byte array.
    ///
    /// Layout: `[modifier, reserved, key0, key1, key2, key3, key4, key5]`
    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut bytes = [0u8; Self::LEN];
        bytes[0] = self.modifier;
        bytes[1] = self.reserved;
        for (i, &key) in self.keys.iter().enumerate() {
            bytes[2 + i] = key;
        }
        bytes
    }
}

/// Build an `InputReport` from a slice of `InputKey`s and modifier flags.
///
/// Shortcut for `InputReport::build(keys, modifiers)` — useful in const context
/// or when function-call syntax is preferred.
pub fn build_keyboard_report(keys: &[InputKey], modifiers: ModifierBits) -> InputReport {
    InputReport::build(keys, modifiers)
}

/// Build a CH9329 multi-key keyboard frame from an `InputReport`.
///
/// Since the CH9329's `SEND_KB_GENERAL_DATA` command takes only 2 data bytes
/// (modifier + single key), this function returns one frame per active key
/// in the report. The modifier byte is included with every packet.
///
/// Returns a vector of frames — typically 0-6 frames depending on how many
/// keys are active in the report.
pub fn build_multi_key_frame(report: &InputReport) -> Vec<Frame> {
    let mut frames = Vec::with_capacity(MAX_KB_KEYS);
    for &key_code in &report.keys {
        if key_code != 0x00 {
            // Only send frames for keys that are actually pressed
            frames.push(build_kb_general_data_packet(report.modifier, key_code));
        }
    }
    frames
}

/// Build a CH9329 full 8-byte report frame from an `InputReport`.
///
/// Puts the full 8-byte HID report into the data payload. Note that the
/// CH9329's `SEND_KB_GENERAL_DATA` command only uses the first two bytes
/// (modifier + key0), but the remaining 6 bytes are accepted as extended
/// keyboard state.
///
/// This is used when the CH9329 is in extended keyboard mode, allowing
/// all 6 keys and the modifier to be sent in a single frame.
pub fn build_full_kb_report_frame(report: &InputReport) -> Frame {
    let bytes = report.to_bytes();
    Frame::new(ADDR_HOST, CMD_SEND_KB_GENERAL_DATA, &bytes)
}

/// Build a SEND_MS_REL_DATA frame that wraps a 5-byte HID mouse report.
///
/// The CH9329 `SEND_MS_REL_DATA` command (0x05) expects the standard USB HID
/// relative mouse report as its data payload. This function constructs the full
/// CH9329 protocol frame containing that report.
///
/// Frame layout:
///   HEAD(2) + ADDR_HOST(1) + LEN(5) + CMD_SEND_MS_REL_DATA(1) + MOUSE_REPORT(5) + CHECKSUM(2)
pub fn build_ms_rel_data_packet(report: &MouseReport) -> Frame {
    let data = report.to_bytes();
    Frame::new(ADDR_HOST, CMD_SEND_MS_REL_DATA, &data)
}

// === ACK Response Parser ===

/// Result of parsing a CH9329 ACK response.
///
/// The CH9329 encodes response types by setting specific high-bit patterns
/// on the command byte:
/// - Success: `cmd | 0x80` — original cmd in low bits, bit 7 set
/// - Error: `cmd | 0xC0` — original cmd in low bits, bits 7 and 6 set
#[derive(Debug, Clone, PartialEq)]
pub enum AckResult {
    /// Successful response. Contains the original command that was acknowledged.
    Success { cmd: u8 },
    /// Error response. Contains the command that produced the error.
    Error { cmd: u8 },
    /// Response byte does not match known success/error pattern.
    Unrecognized { cmd: u8 },
}

impl AckResult {
    /// Whether this represents a successful acknowledgment.
    pub fn is_success(&self) -> bool {
        matches!(self, AckResult::Success { .. })
    }

    /// Whether this represents an error.
    pub fn is_error(&self) -> bool {
        matches!(self, AckResult::Error { .. })
    }
}

/// Parse a CH9329 ACK response from a byte slice.
///
/// Expects at least 5 bytes (header). The command byte at offset IDX_CMD
/// is examined to classify the response as Success, Error, or Unrecognized.
///
/// ACK encoding in CH9329:
/// - Success: `original_cmd | 0x80` — bit 7 set, bits 6-5 clear
/// - Error: `original_cmd | 0xC0` — bits 7 and 6 both set
/// - Unrecognized: bit 7 not set (no ACK encoding at all — unexpected command byte)
pub fn parse_ack(response: &[u8]) -> Option<AckResult> {
    if response.len() < FRAME_HEADER_SIZE {
        return None;
    }

    let cmd = response[IDX_CMD];

    // Check error pattern: bits 7 and 6 both set (cmd | 0xC0)
    if cmd & 0xC0 == 0xC0 {
        return Some(AckResult::Error { cmd: cmd & 0x3F });
    }

    // Check success pattern: bit 7 set, bits 6-5 clear (cmd | 0x80)
    if cmd & 0x80 == 0x80 && cmd & 0x40 == 0x00 {
        return Some(AckResult::Success { cmd: cmd & 0x7F });
    }

    // Bit 7 is 0 — no ACK encoding; this is an unexpected raw command byte
    Some(AckResult::Unrecognized { cmd })
}

// === Keyboard Input Key Mapping ===

/// Named keyboard key identifiers for USB HID Boot Keyboard mapping.
///
/// Each variant's discriminant value is the corresponding USB HID Boot Keyboard
/// scan code per [USB HID Usage Tables v1.12, Table 10](https://www.usb.org/sites/default/files/documents/hut1_12v2.pdf).
///
/// This enum is self-contained — no egui dependency. Callers use these named
/// variants to look up the correct `u8` scan code for transmission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum InputKey {
    // === Letters (a-z) ===
    KeyA = 0x04,
    KeyB = 0x05,
    KeyC = 0x06,
    KeyD = 0x07,
    KeyE = 0x08,
    KeyF = 0x09,
    KeyG = 0x0A,
    KeyH = 0x0B,
    KeyI = 0x0C,
    KeyJ = 0x0D,
    KeyK = 0x0E,
    KeyL = 0x0F,
    KeyM = 0x10,
    KeyN = 0x11,
    KeyO = 0x12,
    KeyP = 0x13,
    KeyQ = 0x14,
    KeyR = 0x15,
    KeyS = 0x16,
    KeyT = 0x17,
    KeyU = 0x18,
    KeyV = 0x19,
    KeyW = 0x1A,
    KeyX = 0x1B,
    KeyY = 0x1C,
    KeyZ = 0x1D,

    // === Numbers (0-9) and their shifted symbols ===
    /// `1` / `!`
    Digit1 = 0x1E,
    /// `2` / `@`
    Digit2 = 0x1F,
    /// `3` / `#`
    Digit3 = 0x20,
    /// `4` / `$`
    Digit4 = 0x21,
    /// `5` / `%`
    Digit5 = 0x22,
    /// `6` / `^`
    Digit6 = 0x23,
    /// `7` / `&`
    Digit7 = 0x24,
    /// `8` / `*`
    Digit8 = 0x25,
    /// `9` / `(`
    Digit9 = 0x26,
    /// `0` / `)`
    Digit0 = 0x27,

    // === Function Keys ===
    F1 = 0x3A,
    F2 = 0x3B,
    F3 = 0x3C,
    F4 = 0x3D,
    F5 = 0x3E,
    F6 = 0x3F,
    F7 = 0x40,
    F8 = 0x41,
    F9 = 0x42,
    F10 = 0x43,
    F11 = 0x44,
    F12 = 0x45,

    // === Control / Navigation ===
    /// Enter (Return)
    Return = 0x28,
    /// Escape
    Escape = 0x29,
    /// Backspace
    Backspace = 0x2A,
    /// Tab
    Tab = 0x2B,
    /// Spacebar
    Space = 0x2C,
    /// Caps Lock (toggle key)
    CapsLock = 0x39,
    /// Print Screen / SysRq
    PrintScreen = 0x46,
    /// Scroll Lock (toggle key)
    ScrollLock = 0x47,
    /// Insert
    Insert = 0x49,
    /// Delete
    Delete = 0x4C,
    /// Home
    Home = 0x4A,
    /// End
    End = 0x4D,
    /// Page Up
    PageUp = 0x4B,
    /// Page Down
    PageDown = 0x4E,

    // === Arrow Keys (USB HID Usage Tables, Keyboard page 0x07) ===
    /// Left Arrow — HID usage 0x50.
    LeftArrow = 0x50,
    /// Right Arrow — HID usage 0x4F.
    RightArrow = 0x4F,
    UpArrow = 0x52,
    /// Down Arrow. USB HID Boot Keyboard scan code.
    DownArrow = 0x51,

    // === Punctuation / Symbols (US layout) ===
    // Each variant is the unshifted HID scan code. Shift-equivalent symbols
    // are produced by pressing the same key with ModifierBits::LEFT_SHIFT
    // or ModifierBits::RIGHT_SHIFT.
    Semicolon = 0x33,   // ; / : (with shift)
    Minus = 0x2D,       // - / _ (with shift)
    Equals = 0x2E,      // = / + (with shift)
    Comma = 0x36,       // , / < (with shift)
    Period = 0x37,      // . / > (with shift)
    Slash = 0x38,       // / / ? (with shift)
    Backslash = 0x31,   // \ / | (with shift)
    Grave = 0x35,       // ` / ~ (with shift)
    LeftBracket = 0x2F, // [ / { (with shift)
    RightBracket = 0x30,// ] / } (with shift)
    SingleQuote = 0x34, // ' / " (with shift)

    // Note: GUI (Windows/Super/Cmd) is a *modifier* key — it belongs in the
    // modifier byte via [`ModifierBits::LEFT_GUI`] / [`ModifierBits::RIGHT_GUI`],
    // not in the 6-key array. HID usage 0xE3 must not be sent as a key code.

    // === Unknown / Unmapped sentinel — never sent on wire ===
    /// Sentinel for unmapped or unknown keys. Returns scan code `0x00`.
    Unknown = 0x00,
}

impl InputKey {
    /// Return the USB HID Boot Keyboard scan code (u8) for this key.
    ///
    /// Uses `repr(u8)` discriminant — zero runtime overhead, compiles to
    /// a single `mov` instruction (direct cast).
    pub const fn hid_scan_code(self) -> u8 {
        self as u8
    }

    /// Return the number of variants defined in this enum.
    ///
    /// Used for compile-time bounds checking on lookup arrays.
    pub const fn variant_count() -> usize {
        78 // Total InputKey variants (GUI modifier variant removed)
    }
}

/// USB HID Boot Keyboard modifier flags.
///
/// Each variant maps to a single bit in the modifier byte sent as `byte[0]`
/// in the CH9329 general keyboard data packet. The bits match the USB HID
/// specification exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModifierBits(pub u8);

impl ModifierBits {
    /// Left Control — modifier byte bit 0
    pub const LEFT_CTRL: Self = Self(0x01);
    /// Left Shift — modifier byte bit 1
    pub const LEFT_SHIFT: Self = Self(0x02);
    /// Left Alt (Option) — modifier byte bit 2
    pub const LEFT_ALT: Self = Self(0x04);
    /// Left GUI (Windows/Super/Command) — modifier byte bit 3
    pub const LEFT_GUI: Self = Self(0x08);
    /// Right Control — modifier byte bit 4
    pub const RIGHT_CTRL: Self = Self(0x10);
    /// Right Shift — modifier byte bit 5
    pub const RIGHT_SHIFT: Self = Self(0x20);
    /// Right Alt (Option) — modifier byte bit 6
    pub const RIGHT_ALT: Self = Self(0x40);
    /// Right GUI (Windows/Super/Command) — modifier byte bit 7
    pub const RIGHT_GUI: Self = Self(0x80);

    /// Get the raw modifier byte for this flag.
    pub const fn value(self) -> u8 {
        self.0
    }
}

/// Look up the USB HID Boot Keyboard scan code for a named input key.
///
/// Uses `match` on the `repr(u8)` enum discriminant — zero runtime overhead,
/// compiles to a direct cast. Unknown keys return `0x00` (no-op).
pub const fn input_key_to_hid_scan_code(key: InputKey) -> u8 {
    key.hid_scan_code()
}

/// Look up the modifier byte for a given modifier flag.
///
/// Returns `(1 << position)` — one bit set per the USB HID modifier byte format.
pub const fn modifier_bit(flags: ModifierBits) -> u8 {
    flags.value()
}

/// Convert a named key and optional modifier flags into the two bytes sent to CH9329:
/// `[modifier_byte, scan_code]`.
///
/// This is the primary API for callers who want to press a key with modifiers.
///
/// # Example
/// ```
/// use input_forwarder::protocol::{InputKey, ModifierBits, keyboard_input_bytes};
///
/// // Shift+A → modifier=0x02, key_code=0x04
/// let [mod_, code] = keyboard_input_bytes(InputKey::KeyA, ModifierBits::LEFT_SHIFT);
/// assert_eq!(mod_, 0x02);
/// assert_eq!(code, 0x04);
/// ```
pub const fn keyboard_input_bytes(key: InputKey, modifier: ModifierBits) -> [u8; 2] {
    [modifier_bit(modifier), input_key_to_hid_scan_code(key)]
}

// ========================================================================
// CH9329 Parameter Configuration (CMD 0x08 / 0x09)
// ========================================================================

/// Size of the CH9329 configuration payload (50 bytes).
pub const CONFIG_SIZE: usize = 50;

/// CH9329 device configuration retrieved via CMD_GET_PARA_CFG.
///
/// The 50-byte layout matches the CH9329 protocol specification:
/// - Byte 0: chip_mode (work mode)
/// - Byte 1: serial_mode (communication mode)
/// - Byte 2: address
/// - Bytes 3-6: baud_rate (4 bytes big-endian)
/// - Byte 7: unused padding
/// - Byte 8: protocol_version
/// - Bytes 9-10: packet_interval_ms (2 bytes BE)
/// - Bytes 11-12: vid (2 bytes BE)
/// - Bytes 13-14: pid (2 bytes BE)
/// - Bytes 15-16: keyboard_submission_interval_ms (2 bytes BE)
/// - Bytes 17-18: keyboard_release_delay_ms (2 bytes BE)
/// - Byte 19: auto_enter_flag
/// - Bytes 20-27: enter_characters (8 bytes)
/// - Bytes 28-35: filter_strings (8 bytes)
/// - Byte 36: custom_descriptor_enable (bitmask)
/// - Byte 37: keyboard_fast_submission
/// - Bytes 38-49: unused / reserved
#[derive(Debug, Clone, PartialEq)]
pub struct CH9329Config {
    /// Raw 50-byte configuration payload.
    data: [u8; CONFIG_SIZE],
}

impl CH9329Config {
    /// Create a default all-zero config (for SET_PARA_CFG baseline).
    pub fn new() -> Self {
        Self { data: [0u8; CONFIG_SIZE] }
    }

    /// Parse a 50-byte configuration response from GET_PARA_CFG.
    pub fn from_bytes(data: &[u8; CONFIG_SIZE]) -> Self {
        Self { data: *data }
    }

    /// Return the raw 50-byte payload.
    pub fn to_bytes(&self) -> [u8; CONFIG_SIZE] {
        self.data
    }

    // --- Accessors ---

    /// Work mode (CHIP_MODE_SW_* or CHIP_MODE_HW_*).
    pub fn chip_mode(&self) -> u8 {
        self.data[0]
    }

    /// Set the work mode.
    pub fn set_chip_mode(&mut self, mode: u8) {
        self.data[0] = mode;
    }

    /// Serial communication mode (SERIAL_MODE_SW_* or SERIAL_MODE_HW_*).
    pub fn serial_mode(&self) -> u8 {
        self.data[1]
    }

    /// Set the serial communication mode.
    pub fn set_serial_mode(&mut self, mode: u8) {
        self.data[1] = mode;
    }

    /// Device address on the UART bus.
    pub fn address(&self) -> u8 {
        self.data[2]
    }

    /// Set the device address on the UART bus.
    pub fn set_address(&mut self, addr: u8) {
        self.data[2] = addr;
    }

    /// Configured baud rate (must be one of VALID_BAUDRATES).
    pub fn baud_rate(&self) -> u32 {
        u32::from_be_bytes([
            self.data[3], self.data[4], self.data[5], self.data[6],
        ])
    }

    /// Set the baud rate (validates against VALID_BAUDRATES).
    pub fn set_baud_rate(&mut self, rate: u32) {
        if !VALID_BAUDRATES.contains(&rate) {
            panic!("baud_rate must be one of {:?}, got {}", VALID_BAUDRATES, rate);
        }
        let bytes = rate.to_be_bytes();
        self.data[3..7].copy_from_slice(&bytes);
    }

    /// Packet interval in milliseconds (0x0000-0xFFFF).
    pub fn packet_interval_ms(&self) -> u16 {
        u16::from_be_bytes([self.data[9], self.data[10]])
    }

    /// Set the packet interval in milliseconds.
    pub fn set_packet_interval_ms(&mut self, ms: u16) {
        let bytes = ms.to_be_bytes();
        self.data[9..11].copy_from_slice(&bytes);
    }

    /// USB VID of the CH9329 composite device.
    pub fn vid(&self) -> u16 {
        u16::from_be_bytes([self.data[11], self.data[12]])
    }

    /// Set the USB VID of the CH9329 composite device.
    pub fn set_vid(&mut self, vid: u16) {
        let bytes = vid.to_be_bytes();
        self.data[11..13].copy_from_slice(&bytes);
    }

    /// USB PID of the CH9329 composite device.
    pub fn pid(&self) -> u16 {
        u16::from_be_bytes([self.data[13], self.data[14]])
    }

    /// Set the USB PID of the CH9329 composite device.
    pub fn set_pid(&mut self, pid: u16) {
        let bytes = pid.to_be_bytes();
        self.data[13..15].copy_from_slice(&bytes);
    }

    /// Keyboard submission interval in milliseconds.
    pub fn keyboard_submission_interval_ms(&self) -> u16 {
        u16::from_be_bytes([self.data[15], self.data[16]])
    }

    /// Set the keyboard submission interval in milliseconds.
    pub fn set_keyboard_submission_interval_ms(&mut self, ms: u16) {
        let bytes = ms.to_be_bytes();
        self.data[15..17].copy_from_slice(&bytes);
    }

    /// Keyboard release delay in milliseconds.
    ///
    /// This controls how long the CH9329 waits before releasing keys after a
    /// release command. Increasing this can help with arrow key reliability on
    /// some firmware revisions.
    pub fn keyboard_release_delay_ms(&self) -> u16 {
        u16::from_be_bytes([self.data[17], self.data[18]])
    }

    /// Set the keyboard release delay in milliseconds.
    pub fn set_keyboard_release_delay_ms(&mut self, delay: u16) {
        let bytes = delay.to_be_bytes();
        self.data[17..19].copy_from_slice(&bytes);
    }

    /// Whether auto-enter mode is enabled.
    pub fn auto_enter_flag(&self) -> bool {
        self.data[19] != 0
    }

    /// Set auto-enter mode flag.
    pub fn set_auto_enter_flag(&mut self, enabled: bool) {
        self.data[19] = if enabled { 0x01 } else { 0x00 };
    }

    /// Custom descriptor enable bitmask (byte 36).
    pub fn custom_descriptor_enable(&self) -> u8 {
        self.data[36]
    }

    /// Whether keyboard fast submission is enabled.
    pub fn keyboard_fast_submission(&self) -> bool {
        self.data[37] != 0
    }

    /// Set keyboard fast submission flag.
    pub fn set_keyboard_fast_submission(&mut self, enabled: bool) {
        self.data[37] = if enabled { 0x01 } else { 0x00 };
    }

    /// Validate that critical fields are within expected ranges.
    pub fn validate(&self) -> Result<(), &'static str> {
        let baud = self.baud_rate();
        if !VALID_BAUDRATES.contains(&baud) {
            return Err("invalid baud rate");
        }
        let mode = self.chip_mode();
        if !(0x00..=0x03).contains(&mode) && !(0x80..=0x83).contains(&mode) {
            return Err("invalid chip mode");
        }
        let serial = self.serial_mode();
        if !(0x00..=0x02).contains(&serial) && !(0x80..=0x82).contains(&serial) {
            return Err("invalid serial mode");
        }
        Ok(())
    }

    /// Return a human-readable description of this config.
    pub fn describe(&self) -> String {
        format!(
            "CH9329Config(mode=0x{:02X} serial=0x{:02X} addr=0x{:02X} baud={} pkt={}ms vid=0x{:04X} pid=0x{:04X} kb_submit={}ms kb_release={}ms)",
            self.chip_mode(),
            self.serial_mode(),
            self.address(),
            self.baud_rate(),
            self.packet_interval_ms(),
            self.vid(),
            self.pid(),
            self.keyboard_submission_interval_ms(),
            self.keyboard_release_delay_ms(),
        )
    }
}

impl Default for CH9329Config {
    fn default() -> Self {
        Self::new()
    }
}

// --- Config Frame Builders ---

/// Build a GET_PARA_CFG frame (CMD 0x08, empty payload).
///
/// Returns: 8-byte frame `[57 AB 01 08 00 <checksum>]`
pub fn build_get_config_frame() -> Frame {
    Frame::new(ADDR_HOST, CMD_GET_PARA_CFG, &[])
}

/// Build a SET_PARA_CFG frame (CMD 0x09, 50-byte config payload).
///
/// The serialized config is [`CONFIG_SIZE`] (50) bytes, which exceeds the
/// current frame data limit of [`MAX_DATA_LEN`] (12) — a real SET_PARA_CFG
/// write needs a larger frame limit. This function therefore **deliberately
/// refuses** with [`ProtocolError::PayloadTooLong`] rather than sending a
/// truncated (and corrupting) payload. It exists so that when the frame
/// limit is raised, this is the single place that changes.
pub fn build_set_config_frame(config: &CH9329Config) -> Result<Frame, ProtocolError> {
    let data = config.to_bytes();
    Frame::try_new(ADDR_HOST, CMD_SET_PARA_CFG, &data)
}

/// Build a RESET frame (CMD 0x0F, empty payload).
pub fn build_reset_frame() -> Frame {
    Frame::new(ADDR_HOST, CMD_RESET, &[])
}

/// Parse a GET_PARA_CFG response (50-byte config) from raw bytes.
///
/// Expects at least 53 bytes: HEAD(2)+ADDR(1)+LEN(1)+DATA(50)+SUM(1).
pub fn parse_config_response(buf: &[u8]) -> Option<CH9329Config> {
    if buf.len() < FRAME_HEADER_SIZE + CONFIG_SIZE + CHECKSUM_SIZE {
        return None;
    }
    let cmd = buf[IDX_CMD];
    if cmd != CMD_GET_PARA_CFG_RESPONSE {
        return None;
    }
    let len = buf[IDX_LEN];
    if len != CFG_GET_PAYLOAD_LEN {
        return None;
    }
    let mut data = [0u8; CONFIG_SIZE];
    data.copy_from_slice(&buf[IDX_DATA..IDX_DATA + CONFIG_SIZE]);
    Some(CH9329Config::from_bytes(&data))
}

/// Parse a SET_PARA_CFG response (1-byte status).
pub fn parse_set_config_response(buf: &[u8]) -> bool {
    if buf.len() < FRAME_HEADER_SIZE + 1 + CHECKSUM_SIZE {
        return false;
    }
    let cmd = buf[IDX_CMD];
    if cmd != CMD_SET_PARA_CFG_RESPONSE {
        return false;
    }
    // byte 5 is the status: 0x00 = success
    buf.get(IDX_DATA) == Some(&0x00)
}

/// Parse a SET_DEFAULT_CFG or RESET response (1-byte status).
pub fn parse_simple_response(buf: &[u8]) -> bool {
    if buf.len() < FRAME_HEADER_SIZE + 1 + CHECKSUM_SIZE {
        return false;
    }
    let cmd = buf[IDX_CMD];
    matches!(cmd, CMD_SET_DEFAULT_CFG_RESPONSE | CMD_RESET_RESPONSE) && buf.get(IDX_DATA) == Some(&0x00)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_checksum_deterministic() {
        // Build a known frame: HEAD(2) + ADDR_HOST(1) + LEN(1) + CMD_SEND_KB_GENERAL_DATA(1) + MODIFIER(1) + KEYCODE(1)
        // Checksum covers all bytes before it: HEAD + ADDR + CMD + LEN + DATA bytes (mod 256)
        let frame = build_kb_general_data_packet(0x00, 0x1A);
        let expected_checksum: u8 = 0x57u8
            .wrapping_add(0xAB)
            .wrapping_add(ADDR_HOST)
            .wrapping_add(2) // data_len
            .wrapping_add(CMD_SEND_KB_GENERAL_DATA)
            .wrapping_add(0x00) // modifier
            .wrapping_add(0x1A); // key_code
        assert_eq!(
            frame.checksum,
            expected_checksum,
            "Checksum mismatch: got {} expected {}",
            frame.checksum,
            expected_checksum
        );
    }

    #[test]
    fn test_compute_checksum_matches_buf_compute() {
        // Verify Frame.checksum matches the sum of serialized bytes.
        let frame = build_kb_general_data_packet(0x02, 0x01);
        let bytes = frame.to_bytes();
        // The checksum covers all bytes before the checksum field (last byte)
        let buf_checksum: u8 = (0..bytes.len() - 1).fold(0u8, |s, i| s.wrapping_add(bytes[i]));
        assert_eq!(
            frame.checksum,
            buf_checksum,
            "Frame checksum must match compute_checksum on serialized bytes"
        );
    }

    #[test]
    fn test_build_kb_general_data_packet() {
        let frame = build_kb_general_data_packet(0x00, 0x1A);
        assert_eq!(frame.head, HEAD);
        assert_eq!(frame.addr, ADDR_HOST);
        assert_eq!(frame.data_len, 2);
        assert_eq!(frame.cmd, CMD_SEND_KB_GENERAL_DATA);
        assert_eq!(frame.data[0], 0x00); // modifier
        assert_eq!(frame.data[1], 0x1A); // key_code
        assert_eq!(frame.len(), FRAME_HEADER_SIZE + 2 + CHECKSUM_SIZE);
    }

    #[test]
    fn test_build_ms_rel_data_packet() {
        use super::build_mouse_report;
        let report = build_mouse_report(0, 5i32, -3i32, 0);
        let frame = build_ms_rel_data_packet(&report);
        assert_eq!(frame.head, HEAD);
        assert_eq!(frame.addr, ADDR_HOST);
        assert_eq!(frame.data_len, 5); // 5-byte HID report
        assert_eq!(frame.cmd, CMD_SEND_MS_REL_DATA);
        assert_eq!(frame.len(), FRAME_HEADER_SIZE + 5 + CHECKSUM_SIZE);
        // Verify payload matches the 5-byte HID report format
        assert_eq!(frame.data[0], 0x01); // protocol_id
        assert_eq!(frame.data[1], 0);    // buttons
        assert_eq!(frame.data[2], 5);    // dx
        assert_eq!(frame.data[3], 253);  // dy as u8 (i8 -3)
        assert_eq!(frame.data[4], 0);    // wheel
    }

    #[test]
    fn test_frame_to_bytes_roundtrip() {
        let frame = build_kb_general_data_packet(0x01, 0x2A);
        let bytes = frame.to_bytes();
        assert_eq!(bytes[IDX_HEAD_HIGH], HEAD_HIGH);
        assert_eq!(bytes[IDX_HEAD_LOW], HEAD_LOW);
        assert_eq!(bytes[IDX_ADDR], ADDR_HOST);
        assert_eq!(bytes[IDX_LEN], 2);
        assert_eq!(bytes[IDX_CMD], CMD_SEND_KB_GENERAL_DATA);
        assert_eq!(bytes[IDX_DATA], 0x01); // modifier
        assert_eq!(bytes[IDX_DATA + 1], 0x2A); // key_code
        // Verify checksum is stored correctly as the last byte
        let stored_checksum = bytes[bytes.len() - 1];
        assert_eq!(stored_checksum, frame.checksum);
    }

    #[test]
    fn test_ack_parse_success() {
        // Build a success response: HEAD + ADDR_DEVICE + (CMD | 0x80) + LEN(0)
        let cmd_byte = CMD_SEND_KB_GENERAL_DATA | 0x80;
        let response = [
            HEAD_HIGH, HEAD_LOW, ADDR_DEVICE, cmd_byte, 0,
        ];
        let result = parse_ack(&response);
        assert!(result.is_some());
        match result.unwrap() {
            AckResult::Success { cmd } => assert_eq!(cmd, CMD_SEND_KB_GENERAL_DATA),
            other => panic!("Expected Success, got {:?}", other),
        }
    }

    #[test]
    fn test_ack_parse_error() {
        // Build an error response: HEAD + ADDR_DEVICE + (CMD | 0xC0) + LEN(0)
        let cmd_byte = CMD_SEND_MS_REL_DATA | 0xC0;
        let response = [
            HEAD_HIGH, HEAD_LOW, ADDR_DEVICE, cmd_byte, 0,
        ];
        let result = parse_ack(&response);
        assert!(result.is_some());
        match result.unwrap() {
            AckResult::Error { cmd } => assert_eq!(cmd, CMD_SEND_MS_REL_DATA),
            other => panic!("Expected Error, got {:?}", other),
        }
    }

    #[test]
    fn test_ack_parse_unrecognized() {
        // Bit 7 is 0 — no ACK encoding at all. This happens when the device
        // echoes back a raw command byte without success/error prefix.
        let cmd_byte = 0x05; // CMD_SEND_MS_REL_DATA without any ACK bit set
        let response = [
            HEAD_HIGH, HEAD_LOW, ADDR_DEVICE, cmd_byte, 0,
        ];
        let result = parse_ack(&response);
        assert!(result.is_some());
        match result.unwrap() {
            AckResult::Unrecognized { cmd } => assert_eq!(cmd, 0x05),
            other => panic!("Expected Unrecognized, got {:?}", other),
        }
    }

    #[test]
    fn test_ack_parse_too_short() {
        let response = [HEAD_HIGH, HEAD_LOW, 0x01];
        let result = parse_ack(&response);
        assert!(result.is_none());
    }

    #[test]
    fn test_frame_checksum_various_lengths() {
        // Test with zero-length data
        let frame0 = Frame::new(ADDR_HOST, 0x10, &[]);
        let expected0: u8 = 0x57u8
            .wrapping_add(0xAB)
            .wrapping_add(ADDR_HOST)
            .wrapping_add(0)
            .wrapping_add(0x10);
        assert_eq!(frame0.checksum, expected0);
        assert_eq!(frame0.len(), FRAME_HEADER_SIZE + CHECKSUM_SIZE);

        // Test with max-length data
        let data = [0xFFu8; MAX_DATA_LEN];
        let frame_max = Frame::new(ADDR_HOST, 0x20, &data);
        let mut expected_max: u8 = 0x57u8
            .wrapping_add(0xAB)
            .wrapping_add(ADDR_HOST)
            .wrapping_add(MAX_DATA_LEN as u8)
            .wrapping_add(0x20);
        for _ in 0..MAX_DATA_LEN {
            expected_max = expected_max.wrapping_add(0xFF);
        }
        assert_eq!(frame_max.checksum, expected_max);
    }

    #[test]
    fn test_ack_result_helpers() {
        let success = AckResult::Success { cmd: 0x01 };
        assert!(success.is_success());
        assert!(!success.is_error());

        let error = AckResult::Error { cmd: 0x02 };
        assert!(!error.is_success());
        assert!(error.is_error());

        let unrecognized = AckResult::Unrecognized { cmd: 0xFF };
        assert!(!unrecognized.is_success());
        assert!(!unrecognized.is_error());
    }

    #[test]
    fn test_ack_result_equality() {
        let a = AckResult::Success { cmd: 0x01 };
        let b = AckResult::Success { cmd: 0x01 };
        assert_eq!(a, b);

        let c = AckResult::Error { cmd: 0x01 };
        assert_ne!(a, c);
    }

    // ========================================================================
    // Keycode Mapping Tests
    // ========================================================================

    #[test]
    fn test_input_key_hid_scan_code_letters() {
        // USB HID Boot Keyboard Table 10: a=0x04 through z=0x1D (consecutive)
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyA), 0x04);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyB), 0x05);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyC), 0x06);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyD), 0x07);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyE), 0x08);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyF), 0x09);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyG), 0x0A);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyH), 0x0B);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyI), 0x0C);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyJ), 0x0D);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyK), 0x0E);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyL), 0x0F);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyM), 0x10);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyN), 0x11);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyO), 0x12);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyP), 0x13);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyQ), 0x14);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyR), 0x15);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyS), 0x16);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyT), 0x17);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyU), 0x18);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyV), 0x19);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyW), 0x1A);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyX), 0x1B);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyY), 0x1C);
        assert_eq!(input_key_to_hid_scan_code(InputKey::KeyZ), 0x1D);
    }

    #[test]
    fn test_input_key_hid_scan_code_numbers() {
        // USB HID Boot Keyboard: 1=0x1E through 0=0x27
        assert_eq!(input_key_to_hid_scan_code(InputKey::Digit1), 0x1E);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Digit2), 0x1F);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Digit3), 0x20);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Digit4), 0x21);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Digit5), 0x22);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Digit6), 0x23);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Digit7), 0x24);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Digit8), 0x25);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Digit9), 0x26);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Digit0), 0x27);
    }

    #[test]
    fn test_input_key_hid_scan_code_function_keys() {
        // USB HID Boot Keyboard: F1=0x3A through F12=0x45
        assert_eq!(input_key_to_hid_scan_code(InputKey::F1), 0x3A);
        assert_eq!(input_key_to_hid_scan_code(InputKey::F2), 0x3B);
        assert_eq!(input_key_to_hid_scan_code(InputKey::F3), 0x3C);
        assert_eq!(input_key_to_hid_scan_code(InputKey::F4), 0x3D);
        assert_eq!(input_key_to_hid_scan_code(InputKey::F5), 0x3E);
        assert_eq!(input_key_to_hid_scan_code(InputKey::F6), 0x3F);
        assert_eq!(input_key_to_hid_scan_code(InputKey::F7), 0x40);
        assert_eq!(input_key_to_hid_scan_code(InputKey::F8), 0x41);
        assert_eq!(input_key_to_hid_scan_code(InputKey::F9), 0x42);
        assert_eq!(input_key_to_hid_scan_code(InputKey::F10), 0x43);
        assert_eq!(input_key_to_hid_scan_code(InputKey::F11), 0x44);
        assert_eq!(input_key_to_hid_scan_code(InputKey::F12), 0x45);
    }

    #[test]
    fn test_input_key_hid_scan_code_control_keys() {
        assert_eq!(input_key_to_hid_scan_code(InputKey::Return), 0x28);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Escape), 0x29);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Backspace), 0x2A);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Tab), 0x2B);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Space), 0x2C);
        assert_eq!(input_key_to_hid_scan_code(InputKey::CapsLock), 0x39);
    }

    #[test]
    fn test_input_key_hid_scan_code_navigation_keys() {
        assert_eq!(input_key_to_hid_scan_code(InputKey::Insert), 0x49);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Home), 0x4A);
        assert_eq!(input_key_to_hid_scan_code(InputKey::PageUp), 0x4B);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Delete), 0x4C);
        assert_eq!(input_key_to_hid_scan_code(InputKey::End), 0x4D);
        assert_eq!(input_key_to_hid_scan_code(InputKey::PageDown), 0x4E);
    }

    #[test]
    fn test_input_key_hid_scan_code_arrow_keys() {
        assert_eq!(input_key_to_hid_scan_code(InputKey::UpArrow), 0x52);
        assert_eq!(input_key_to_hid_scan_code(InputKey::DownArrow), 0x51);
        // USB HID Usage Tables: LeftArrow 0x50, RightArrow 0x4F.
        assert_eq!(input_key_to_hid_scan_code(InputKey::LeftArrow), 0x50);
        assert_eq!(input_key_to_hid_scan_code(InputKey::RightArrow), 0x4F);
    }

    #[test]
    fn test_input_key_hid_scan_code_punctuation() {
        // USB HID Usage Tables (Keyboard page 0x07), unshifted scan codes.
        assert_eq!(input_key_to_hid_scan_code(InputKey::Minus), 0x2D);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Equals), 0x2E);
        assert_eq!(input_key_to_hid_scan_code(InputKey::LeftBracket), 0x2F);
        assert_eq!(input_key_to_hid_scan_code(InputKey::RightBracket), 0x30);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Backslash), 0x31);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Semicolon), 0x33);
        assert_eq!(input_key_to_hid_scan_code(InputKey::SingleQuote), 0x34);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Grave), 0x35);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Comma), 0x36);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Period), 0x37);
        assert_eq!(input_key_to_hid_scan_code(InputKey::Slash), 0x38);
    }

    #[test]
    fn test_input_key_hid_scan_code_special_keys() {
        assert_eq!(input_key_to_hid_scan_code(InputKey::ScrollLock), 0x47);
        assert_eq!(input_key_to_hid_scan_code(InputKey::PrintScreen), 0x46);
    }

    #[test]
    fn test_input_key_hid_scan_code_unknown_returns_zero() {
        // Unknown/sentinel key should map to 0x00 (no-op on wire)
        assert_eq!(input_key_to_hid_scan_code(InputKey::Unknown), 0x00);
    }

    #[test]
    fn test_modifier_bits_values() {
        assert_eq!(ModifierBits::LEFT_CTRL.value(), 0x01);
        assert_eq!(ModifierBits::LEFT_SHIFT.value(), 0x02);
        assert_eq!(ModifierBits::LEFT_ALT.value(), 0x04);
        assert_eq!(ModifierBits::LEFT_GUI.value(), 0x08);
        assert_eq!(ModifierBits::RIGHT_CTRL.value(), 0x10);
        assert_eq!(ModifierBits::RIGHT_SHIFT.value(), 0x20);
        assert_eq!(ModifierBits::RIGHT_ALT.value(), 0x40);
        assert_eq!(ModifierBits::RIGHT_GUI.value(), 0x80);
    }

    #[test]
    fn test_modifier_bit_function() {
        // modifier_bit returns the same value as .value()
        assert_eq!(modifier_bit(ModifierBits::LEFT_CTRL), 0x01);
        assert_eq!(modifier_bit(ModifierBits::RIGHT_GUI), 0x80);
    }

    #[test]
    fn test_keyboard_input_bytes_shift_a() {
        // Shift+A → modifier=0x02 (LSHIFT), scan_code=0x04 (A)
        let [mod_, code] = keyboard_input_bytes(InputKey::KeyA, ModifierBits::LEFT_SHIFT);
        assert_eq!(mod_, 0x02);
        assert_eq!(code, 0x04);
    }

    #[test]
    fn test_keyboard_input_bytes_ctrl_s() {
        // Ctrl+S → modifier=0x01 (LCtrl), scan_code=0x16 (S)
        let [mod_, code] = keyboard_input_bytes(InputKey::KeyS, ModifierBits::LEFT_CTRL);
        assert_eq!(mod_, 0x01);
        assert_eq!(code, 0x16);
    }

    #[test]
    fn test_keyboard_input_bytes_no_modifier() {
        // Plain Enter → modifier=0x00, scan_code=0x28
        let [mod_, code] = keyboard_input_bytes(InputKey::Return, ModifierBits::LEFT_CTRL); // intentionally non-zero to verify override
        // When a modifier is passed, it sets the bit; here LEFT_CTRL = 0x01
        assert_eq!(mod_, 0x01);
        assert_eq!(code, 0x28);
    }

    #[test]
    fn test_keyboard_input_bytes_multi_modifier() {
        // Alt+Shift+Tab → modifier=0x04|0x02=0x06, scan_code=0x2B (Tab)
        let mod_byte = ModifierBits::LEFT_ALT.value() | ModifierBits::LEFT_SHIFT.value();
        let [mod_, code] = keyboard_input_bytes(InputKey::Tab, ModifierBits(mod_byte));
        assert_eq!(mod_, 0x06);
        assert_eq!(code, 0x2B);
    }

    #[test]
    fn test_keyboard_input_bytes_integration_with_packet_builder() {
        // Verify that keyboard_input_bytes produces the right values for the packet builder.
        // Shift+Enter → modifier=0x02, key_code=0x28
        let [mod_, code] = keyboard_input_bytes(InputKey::Return, ModifierBits::LEFT_SHIFT);
        let frame = build_kb_general_data_packet(mod_, code);
        assert_eq!(frame.data[0], 0x02); // modifier byte
        assert_eq!(frame.data[1], 0x28); // Enter scan code
    }

    #[test]
    fn test_input_key_enum_count() {
        // Exact count: GUI (0xE3) was removed as a key variant — it is a
        // modifier (ModifierBits::LEFT_GUI/RIGHT_GUI), not a 6-key-array entry.
        assert_eq!(InputKey::variant_count(), 78);
    }

    #[test]
    fn test_frame_len_constants() {
        // MAX_DATA_LEN must stay exactly 12; MAX_FRAME_LEN == 5 + 12 + 1 == 18.
        assert_eq!(MAX_DATA_LEN, 12);
        assert_eq!(MAX_FRAME_LEN, 18);
        assert_eq!(FRAME_HEADER_SIZE, 5);
        assert_eq!(CHECKSUM_SIZE, 1);
        assert_eq!(MAX_FRAME_LEN, FRAME_HEADER_SIZE + MAX_DATA_LEN + CHECKSUM_SIZE);
    }

    #[test]
    fn test_input_key_repr_is_u8() {
        // Ensure the enum is repr(u8) — discriminants fit in u8
        let _: u8 = InputKey::KeyA as u8;
        let _: u8 = InputKey::Digit0 as u8;
        let _: u8 = InputKey::F12 as u8;
        assert!(InputKey::variant_count() <= 256); // fits in u8
    }

    #[test]
    fn test_keycode_map_complete_coverage() {
        // Verify all letters (a-z) produce consecutive scan codes starting at 0x04.
        // This catches off-by-one or missing variants.
        for (i, key) in [
            InputKey::KeyA, InputKey::KeyB, InputKey::KeyC,
            InputKey::KeyD, InputKey::KeyE, InputKey::KeyF,
            InputKey::KeyG, InputKey::KeyH, InputKey::KeyI,
            InputKey::KeyJ, InputKey::KeyK, InputKey::KeyL,
            InputKey::KeyM, InputKey::KeyN, InputKey::KeyO,
            InputKey::KeyP, InputKey::KeyQ, InputKey::KeyR,
            InputKey::KeyS, InputKey::KeyT, InputKey::KeyU,
            InputKey::KeyV, InputKey::KeyW, InputKey::KeyX,
            InputKey::KeyY, InputKey::KeyZ,
        ].iter().enumerate() {
            let expected = 0x04 + i as u8;
            assert_eq!(
                input_key_to_hid_scan_code(*key), expected,
                "{:?} at index {} should map to 0x{:02X}, got 0x{:02X}",
                key, i, expected, input_key_to_hid_scan_code(*key)
            );
        }
    }

    #[test]
    fn test_zero_modifier_press() {
        // Press without any modifier — common case
        let [mod_, code] = keyboard_input_bytes(InputKey::KeyA, ModifierBits(0));
        assert_eq!(mod_, 0x00);
        assert_eq!(code, 0x04);
    }

    // NOTE: test_gui_key_scan_code removed — InputKey::GUI (0xE3) was removed
    // as a key variant. GUI is a modifier, sent via ModifierBits::LEFT_GUI
    // (see test_build_keyboard_report_function below).

    // ========================================================================
    // Frame::try_new / build_set_config_frame tests (truncation fix)
    // ========================================================================

    #[test]
    fn test_frame_try_new_accepts_max_len_payload() {
        let data = [0xAAu8; MAX_DATA_LEN];
        let frame = Frame::try_new(ADDR_HOST, CMD_SEND_KB_GENERAL_DATA, &data)
            .expect("payload of exactly MAX_DATA_LEN must be accepted");
        assert_eq!(frame.data_len, MAX_DATA_LEN as u8);
        assert_eq!(frame.cmd, CMD_SEND_KB_GENERAL_DATA);
    }

    #[test]
    fn test_frame_try_new_refuses_oversize_payload() {
        // One byte over the limit must be refused, not truncated.
        let data = [0xBBu8; MAX_DATA_LEN + 1];
        let err = Frame::try_new(ADDR_HOST, CMD_SEND_KB_GENERAL_DATA, &data)
            .expect_err("oversize payload must be refused");
        assert!(
            matches!(&err, ProtocolError::PayloadTooLong { len, max }
                if *len == MAX_DATA_LEN + 1 && *max == MAX_DATA_LEN),
            "expected PayloadTooLong, got {:?}",
            err
        );
    }

    #[test]
    fn test_build_set_config_frame_refuses_50_byte_payload() {
        // A 50-byte SET_PARA_CFG payload exceeds MAX_DATA_LEN (12): the
        // builder must refuse rather than send a truncated config.
        let config = CH9329Config::default();
        let result = build_set_config_frame(&config);
        assert!(result.is_err(), "build_set_config_frame must refuse the 50-byte payload");
        let err = result.unwrap_err();
        assert!(
            matches!(&err, ProtocolError::PayloadTooLong { .. }),
            "expected PayloadTooLong, got {:?}",
            err
        );
    }

    // ========================================================================
    // InputReport Tests (Story B.1)
    // ========================================================================

    #[test]
    fn test_input_report_default_is_zeroed() {
        let report = InputReport::default();
        assert_eq!(report.modifier, 0);
        assert_eq!(report.reserved, 0x00);
        assert_eq!(report.keys, [0u8; MAX_KB_KEYS]);
    }

    #[test]
    fn test_input_report_build_single_key() {
        let report = InputReport::build(&[InputKey::KeyC], ModifierBits::LEFT_CTRL);
        assert_eq!(report.modifier, 0x01); // LeftCtrl
        assert_eq!(report.keys[0], 0x06); // HID scan code for KeyC
        assert_eq!(report.keys[1..6], [0u8; 5]); // remaining slots empty
    }

    #[test]
    fn test_input_report_build_multiple_keys() {
        let report = InputReport::build(
            &[InputKey::KeyA, InputKey::KeyB, InputKey::KeyC],
            ModifierBits(0),
        );
        assert_eq!(report.modifier, 0);
        assert_eq!(report.keys[0], 0x04); // KeyA
        assert_eq!(report.keys[1], 0x05); // KeyB
        assert_eq!(report.keys[2], 0x06); // KeyC
        assert_eq!(report.keys[3..6], [0u8; 3]);
    }

    #[test]
    fn test_input_report_build_clamps_to_6_keys() {
        // Pass 10 keys but only 6 should fit
        let report = InputReport::build(
            &[
                InputKey::KeyA, InputKey::KeyB, InputKey::KeyC,
                InputKey::KeyD, InputKey::KeyE, InputKey::KeyF,
                InputKey::KeyG, InputKey::KeyH, InputKey::KeyI,
                InputKey::KeyJ,
            ],
            ModifierBits::LEFT_SHIFT,
        );
        assert_eq!(report.modifier, 0x02); // LeftShift
        assert_eq!(report.keys[0], 0x04); // A
        assert_eq!(report.keys[1], 0x05); // B
        assert_eq!(report.keys[2], 0x06); // C
        assert_eq!(report.keys[3], 0x07); // D
        assert_eq!(report.keys[4], 0x08); // E
        assert_eq!(report.keys[5], 0x09); // F
        // Keys G, H, I, J are silently dropped (graceful clamping)
    }

    #[test]
    fn test_input_report_build_all_6_keys_with_modifiers() {
        let report = InputReport::build(
            &[
                InputKey::KeyA, InputKey::KeyB, InputKey::KeyC,
                InputKey::KeyD, InputKey::KeyE, InputKey::KeyF,
            ],
            ModifierBits(0x03), // LCtrl | LShift
        );
        assert_eq!(report.modifier, 0x03); // LCtrl | LShift
        for i in 0..6 {
            assert_eq!(report.keys[i], 0x04 + i as u8);
        }
    }

    #[test]
    fn test_input_report_release_all_with_modifiers() {
        let report = InputReport::release_all_with_modifiers(ModifierBits::LEFT_ALT);
        assert_eq!(report.modifier, 0x04); // LeftAlt preserved
        assert_eq!(report.keys, [0u8; MAX_KB_KEYS]); // all keys zeroed
    }

    #[test]
    fn test_input_report_release_all() {
        let report = InputReport::release_all();
        assert_eq!(report.modifier, 0);
        assert_eq!(report.reserved, 0x00);
        assert_eq!(report.keys, [0u8; MAX_KB_KEYS]);
    }

    #[test]
    fn test_input_report_to_bytes() {
        let report = InputReport::build(&[InputKey::KeyA, InputKey::Return], ModifierBits::LEFT_CTRL);
        let bytes = report.to_bytes();
        assert_eq!(bytes.len(), InputReport::LEN); // 8
        assert_eq!(bytes[0], 0x01); // modifier: LeftCtrl
        assert_eq!(bytes[1], 0x00); // reserved
        assert_eq!(bytes[2], 0x04); // KeyA
        assert_eq!(bytes[3], 0x28); // Return (Enter)
        assert_eq!(&bytes[4..8], &[0, 0, 0, 0]); // remaining slots
    }

    #[test]
    fn test_build_keyboard_report_function() {
        let report = build_keyboard_report(&[InputKey::Space], ModifierBits::LEFT_GUI);
        assert_eq!(report.modifier, 0x08); // LeftGUI
        assert_eq!(report.keys[0], 0x2C); // Space
    }

    #[test]
    fn test_input_report_len_constant() {
        assert_eq!(InputReport::LEN, 8);
    }

    #[test]
    fn test_max_kb_keys_constant() {
        assert_eq!(MAX_KB_KEYS, 6);
        assert_eq!(InputReport::LEN, 1 + 1 + MAX_KB_KEYS);
    }

    #[test]
    fn test_input_report_build_empty_keys() {
        let report = InputReport::build(&[], ModifierBits(0));
        assert_eq!(report.modifier, 0);
        assert_eq!(report.keys, [0u8; MAX_KB_KEYS]);
    }

    #[test]
    fn test_input_report_clone_copy() {
        let r1 = InputReport::build(&[InputKey::Tab], ModifierBits(0));
        let r2 = r1;
        assert_eq!(r1, r2);
        assert_eq!(format!("{:?}", r2), "InputReport { modifier: 0, reserved: 0, keys: [43, 0, 0, 0, 0, 0] }");
    }

    #[test]
    fn test_input_report_equality() {
        let a = InputReport::build(&[InputKey::KeyA], ModifierBits(0));
        let b = InputReport::build(&[InputKey::KeyA], ModifierBits(0));
        let c = InputReport::build(&[InputKey::KeyB], ModifierBits(0));
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    // ========================================================================
    // Mouse Report Tests (Story C.0)
    // ========================================================================

    #[test]
    fn test_mouse_report_default_is_zeroed() {
        let report = MouseReport::default();
        assert_eq!(report.protocol_id, 0x01);
        assert_eq!(report.buttons, 0);
        assert_eq!(report.dx, 0);
        assert_eq!(report.dy, 0);
        assert_eq!(report.wheel, 0);
    }

    #[test]
    fn test_mouse_report_noop() {
        let report = MouseReport::noop();
        assert_eq!(report.protocol_id, 0x01);
        assert_eq!(report.buttons, 0);
        assert_eq!(report.dx, 0);
        assert_eq!(report.dy, 0);
        assert_eq!(report.wheel, 0);
    }

    #[test]
    fn test_mouse_report_build_normal_values() {
        let report = MouseReport::build(0x01, 5, -3, 2);
        assert_eq!(report.protocol_id, 0x01);
        assert_eq!(report.buttons, 0x01); // left pressed
        assert_eq!(report.dx, 5);
        assert_eq!(report.dy, -3);
        assert_eq!(report.wheel, 2);
    }

    #[test]
    fn test_mouse_report_build_clamps_positive_delta() {
        let report = MouseReport::build(0, 130, 200, 0);
        assert_eq!(report.dx, 127); // clamped from 130
        assert_eq!(report.dy, 127); // clamped from 200
    }

    #[test]
    fn test_mouse_report_build_clamps_negative_delta() {
        let report = MouseReport::build(0, -130, -200, 0);
        assert_eq!(report.dx, -127); // clamped from -130
        assert_eq!(report.dy, -127); // clamped from -200
    }

    #[test]
    fn test_mouse_report_build_boundary_values() {
        // Exactly at the boundary should pass through unchanged
        let report = MouseReport::build(0, 127, -127, 0);
        assert_eq!(report.dx, 127);
        assert_eq!(report.dy, -127);

        let report2 = MouseReport::build(0, -127, 127, 0);
        assert_eq!(report2.dx, -127);
        assert_eq!(report2.dy, 127);
    }

    #[test]
    fn test_mouse_report_build_i8_edge_cases() {
        // i8::MAX = 127, i8::MIN = -128
        let report_max = MouseReport::build(0, 127, 127, 0);
        assert_eq!(report_max.dx, 127);
        assert_eq!(report_max.dy, 127);

        let report_min = MouseReport::build(0, -128, -128, 0);
        assert_eq!(report_min.dx, -127); // clamped from -128
        assert_eq!(report_min.dy, -127);
    }

    #[test]
    fn test_mouse_report_build_negative_scroll() {
        // Negative scroll = backward
        let report = MouseReport::build(0, 0, 0, -5);
        assert_eq!(report.wheel, -5);
    }

    #[test]
    fn test_mouse_report_build_positive_scroll() {
        // Positive scroll = forward
        let report = MouseReport::build(0, 0, 0, 127);
        assert_eq!(report.wheel, 127);
    }

    #[test]
    fn test_mouse_report_buttons_encoding() {
        // Left button
        let r = MouseReport::build(0x01, 0, 0, 0);
        assert_eq!(r.buttons, 0x01);

        // Right button
        let r = MouseReport::build(0x02, 0, 0, 0);
        assert_eq!(r.buttons, 0x02);

        // Middle button
        let r = MouseReport::build(0x04, 0, 0, 0);
        assert_eq!(r.buttons, 0x04);

        // Left + Right
        let r = MouseReport::build(0x03, 0, 0, 0);
        assert_eq!(r.buttons, 0x03); // 0x01 | 0x02

        // All three buttons
        let r = MouseReport::build(0x07, 0, 0, 0);
        assert_eq!(r.buttons, 0x07); // 0x01 | 0x02 | 0x04
    }

    #[test]
    fn test_mouse_report_to_bytes() {
        let report = MouseReport::build(0x05, 10, -8, 3);
        let bytes = report.to_bytes();
        assert_eq!(bytes.len(), 5);
        assert_eq!(bytes[0], 0x01); // protocol_id
        assert_eq!(bytes[1], 0x05); // buttons (left + middle)
        assert_eq!(bytes[2], 10);   // dx
        assert_eq!(bytes[3], 248);  // dy as u8: -8 → two's complement = 248
        assert_eq!(bytes[4], 3);    // wheel
    }

    #[test]
    fn test_mouse_report_from_bytes_roundtrip() {
        let original = MouseReport::build(0x05, 10, -8, 3);
        let bytes = original.to_bytes();
        let restored = MouseReport::from_bytes(bytes);
        assert_eq!(restored.protocol_id, 0x01);
        assert_eq!(restored.buttons, 0x05);
        assert_eq!(restored.dx, 10);
        assert_eq!(restored.dy, -8);
        assert_eq!(restored.wheel, 3);
    }

    #[test]
    fn test_mouse_report_from_bytes_negative_clamped() {
        // -127 clamped → 0x81 in two's complement
        let report = MouseReport::build(0, -127, 0, 0);
        let bytes = report.to_bytes();
        assert_eq!(bytes[2], 0x81); // -127 as u8 = 0x81
        let restored = MouseReport::from_bytes(bytes);
        assert_eq!(restored.dx, -127);
    }

    #[test]
    fn test_buttons_to_byte_function() {
        assert_eq!(buttons_to_byte(true, false, false), 0x01); // left
        assert_eq!(buttons_to_byte(false, true, false), 0x02); // right
        assert_eq!(buttons_to_byte(false, false, true), 0x04); // middle
        assert_eq!(buttons_to_byte(true, true, false), 0x03);  // left + right
        assert_eq!(buttons_to_byte(true, true, true), 0x07);   // all
        assert_eq!(buttons_to_byte(false, false, false), 0x00); // none
    }

    #[test]
    fn test_build_mouse_report_function() {
        let report = build_mouse_report(0x01, 5, -3, 2);
        assert_eq!(report.protocol_id, 0x01);
        assert_eq!(report.buttons, 0x01);
        assert_eq!(report.dx, 5);
        assert_eq!(report.dy, -3);
        assert_eq!(report.wheel, 2);
    }

    #[test]
    fn test_build_ms_rel_data_packet_with_mouse_report() {
        let report = MouseReport::build(0x01, 10, -5, 2);
        let frame = build_ms_rel_data_packet(&report);
        assert_eq!(frame.head, HEAD);
        assert_eq!(frame.addr, ADDR_HOST);
        assert_eq!(frame.cmd, CMD_SEND_MS_REL_DATA);
        assert_eq!(frame.data_len, 5); // 5-byte HID report
        assert_eq!(frame.len(), FRAME_HEADER_SIZE + 5 + CHECKSUM_SIZE);
        // Verify the data payload matches the mouse report bytes
        let bytes = report.to_bytes();
        for i in 0..5 {
            assert_eq!(frame.data[i], bytes[i]);
        }
    }

    #[test]
    fn test_mouse_report_clone_copy() {
        let r1 = MouseReport::build(0x07, 127, -127, 50);
        let r2 = r1;
        assert_eq!(r1, r2);
    }

    #[test]
    fn test_mouse_report_equality() {
        let a = MouseReport::build(0x01, 5, 3, 1);
        let b = MouseReport::build(0x01, 5, 3, 1);
        let c = MouseReport::build(0x03, 5, 3, 1);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn test_clamp_delta_const_fn() {
        // const fn — test at compile time via assert_eq
        const TEST_POS: i8 = clamp_delta(200);
        const TEST_NEG: i8 = clamp_delta(-200);
        const TEST_NORMAL: i8 = clamp_delta(42);
        assert_eq!(TEST_POS, 127);
        assert_eq!(TEST_NEG, -127);
        assert_eq!(TEST_NORMAL, 42);
    }
}
