//! CH9329 USB-HID-to-KVM serial protocol constants.
//!
//! The CH9329 is a USB-to-serial converter that supports keyboard and mouse
//! HID passthrough via a custom binary protocol over UART.

// === Frame Header Constants ===

/// High byte of the 16-bit frame head marker: `0x57`.
pub const HEAD_HIGH: u8 = 0x57;

/// Low byte of the 16-bit frame head marker: `0xAB`.
pub const HEAD_LOW: u8 = 0xAB;

/// Combined 16-bit head marker for quick comparison.
pub const HEAD: u16 = (HEAD_HIGH as u16) << 8 | HEAD_LOW as u16;

// === Address Constants ===

/// Host address — the KVM controller sending commands to the CH9329 device.
pub const ADDR_HOST: u8 = 0x01;

/// Device address — the CH9329 itself responding to or receiving commands.
pub const ADDR_DEVICE: u8 = 0x02;

// === Serial Port Configuration ===

/// Default baud rate for CH9329 communication: 115200 bps.
pub const BAUD_RATE: u32 = 115_200;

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

/// Maximum frame length including head, address, length, command, data, and checksum.
pub const MAX_FRAME_LEN: usize = 18;

/// Number of bytes in the checksum field (last 2 bytes).
pub const CHECKSUM_SIZE: usize = 2;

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

// === Protocol Byte Indexes ===

/// Index of the head high byte within a frame buffer.
pub const IDX_HEAD_HIGH: usize = 0;
/// Index of the head low byte within a frame buffer.
pub const IDX_HEAD_LOW: usize = 1;
/// Index of the destination address within a frame buffer.
pub const IDX_ADDR: usize = 2;
/// Index of the data length field within a frame buffer.
pub const IDX_LEN: usize = 3;
/// Index of the command byte within a frame buffer.
pub const IDX_CMD: usize = 4;
/// Index where payload data begins within a frame buffer.
pub const IDX_DATA: usize = 5;

// === Frame Construction Helpers ===

/// Build a CH9329 frame header into the first bytes of `buf`.
///
/// Returns the number of header bytes written (always `FRAME_HEADER_SIZE`).
pub fn build_header(buf: &mut [u8], dest_addr: u8, cmd: u8, data_len: usize) {
    buf[IDX_HEAD_HIGH] = HEAD_HIGH;
    buf[IDX_HEAD_LOW] = HEAD_LOW;
    buf[IDX_ADDR] = dest_addr;
    let max_data: usize = MAX_FRAME_LEN - FRAME_HEADER_SIZE;
    let clamped_len = data_len.min(max_data);
    buf[IDX_LEN] = clamped_len as u8;
    buf[IDX_CMD] = cmd;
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

/// Maximum payload data length (MAX_FRAME_LEN minus header).
pub const MAX_DATA_LEN: usize = MAX_FRAME_LEN - FRAME_HEADER_SIZE;

/// A CH9329 protocol frame with all fields and serialization support.
///
/// Represents a complete frame: head (2 bytes) + address (1) + length (1)
/// + command (1) + data (variable, up to MAX_DATA_LEN) + checksum (2).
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
    /// Checksum computed over bytes from addr through end of data.
    pub checksum: u16,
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
    /// Computes the head marker (HEAD), clamps data length, copies data into the
    /// fixed-size buffer, and computes the checksum automatically.
    pub fn new(addr: u8, cmd: u8, data: &[u8]) -> Self {
        let clamped_len = data.len().min(MAX_DATA_LEN);
        let mut frame = Self::default();
        frame.addr = addr;
        frame.data_len = clamped_len as u8;
        frame.cmd = cmd;
        frame.data[..clamped_len].copy_from_slice(&data[..clamped_len]);
        frame.checksum = compute_frame_checksum(&frame);
        frame
    }

    /// Total byte length of this frame when serialized.
    pub fn len(&self) -> usize {
        FRAME_HEADER_SIZE + self.data_len as usize + CHECKSUM_SIZE
    }

    /// Whether this frame has zero payload data.
    pub fn is_empty_data(&self) -> bool {
        self.data_len == 0
    }

    /// Serialize the frame to a byte array.
    ///
    /// Layout: HEAD_HIGH(1) + HEAD_LOW(1) + ADDR(1) + LEN(1) + CMD(1) + DATA[data_len] + CHECKSUM[2]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = vec![0u8; self.len()];
        buf[IDX_HEAD_HIGH] = (self.head >> 8) as u8;
        buf[IDX_HEAD_LOW] = (self.head & 0xFF) as u8;
        buf[IDX_ADDR] = self.addr;
        buf[IDX_LEN] = self.data_len;
        buf[IDX_CMD] = self.cmd;
        buf[IDX_DATA..IDX_DATA + self.data_len as usize]
            .copy_from_slice(&self.data[..self.data_len as usize]);
        buf[self.len() - 2] = (self.checksum >> 8) as u8;
        buf[self.len() - 1] = (self.checksum & 0xFF) as u8;
        buf
    }
}

/// Compute the checksum for a Frame by summing bytes from index 2 through data end.
pub fn compute_frame_checksum(frame: &Frame) -> u16 {
    let mut sum: u16 = 0;
    // Sum addr, len, cmd, and data bytes
    sum += frame.addr as u16;
    sum += frame.data_len as u16;
    sum += frame.cmd as u16;
    for i in 0..frame.data_len as usize {
        sum = sum.wrapping_add(frame.data[i] as u16);
    }
    sum
}

// === Packet Builders ===

/// Build a SEND_KB_GENERAL_DATA packet: sends keyboard modifier and key code.
///
/// Frame layout: HEAD(2) + ADDR_HOST(1) + LEN(2) + CMD_SEND_KB_GENERAL_DATA(1) + MODIFIER(1) + KEYCODE(1) + CHECKSUM(2)
pub fn build_kb_general_data_packet(modifier: u8, key_code: u8) -> Frame {
    let data = [modifier, key_code];
    Frame::new(ADDR_HOST, CMD_SEND_KB_GENERAL_DATA, &data)
}

/// Build a SEND_MS_REL_DATA packet: sends mouse relative movement data.
///
/// Frame layout: HEAD(2) + ADDR_HOST(1) + LEN(4) + CMD_SEND_MS_REL_DATA(1) + DX(1) + DY(1) + WHEEL(1) + BUTTONS(1) + CHECKSUM(2)
pub fn build_ms_rel_data_packet(dx: i8, dy: i8, wheel: i8, buttons: u8) -> Frame {
    let data = [dx as u8, dy as u8, wheel as u8, buttons];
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

// === Unit Tests ===

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_checksum_deterministic() {
        // Build a known frame: HEAD(2) + ADDR_HOST(1) + LEN(1) + CMD_SEND_KB_GENERAL_DATA(1) + MODIFIER(1) + KEYCODE(1)
        // Checksum covers bytes from index 2: ADDR + LEN + CMD + DATA bytes
        let frame = build_kb_general_data_packet(0x00, 0x1A);
        let expected_checksum: u16 =
            (ADDR_HOST as u16)
                + (2u16)       // data_len
                + (CMD_SEND_KB_GENERAL_DATA as u16)
                + (0x00u16)    // modifier
                + (0x1Au16);   // key_code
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
        // Verify Frame.checksum matches the legacy compute_checksum(buf) result.
        let frame = build_kb_general_data_packet(0x02, 0x01);
        let bytes = frame.to_bytes();
        // The legacy function sums bytes from index 2 to len-2 (before checksum)
        let buf_checksum: u16 = (2..bytes.len() - 2).fold(0u16, |s, i| s.wrapping_add(bytes[i] as u16));
        assert_eq!(
            frame.checksum,
            buf_checksum,
            "Frame checksum must match legacy compute_checksum on serialized bytes"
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
        let frame = build_ms_rel_data_packet(5, -3, 0, 0);
        assert_eq!(frame.head, HEAD);
        assert_eq!(frame.addr, ADDR_HOST);
        assert_eq!(frame.data_len, 4);
        assert_eq!(frame.cmd, CMD_SEND_MS_REL_DATA);
        assert_eq!(frame.data[0], 5);   // dx
        assert_eq!(frame.data[1], 253); // dy as u8 (i8 -3)
        assert_eq!(frame.data[2], 0);   // wheel
        assert_eq!(frame.data[3], 0);   // buttons
        assert_eq!(frame.len(), FRAME_HEADER_SIZE + 4 + CHECKSUM_SIZE);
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
        // Verify checksum is stored correctly in big-endian
        let stored_checksum = (bytes[bytes.len() - 2] as u16) << 8 | bytes[bytes.len() - 1] as u16;
        assert_eq!(stored_checksum, frame.checksum);
    }

    #[test]
    fn test_ack_parse_success() {
        // Build a success response: HEAD + ADDR_DEVICE + LEN(0) + (CMD | 0x80)
        let cmd_byte = CMD_SEND_KB_GENERAL_DATA | 0x80;
        let response = [
            HEAD_HIGH, HEAD_LOW, ADDR_DEVICE, 0, cmd_byte,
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
        // Build an error response: HEAD + ADDR_DEVICE + LEN(0) + (CMD | 0xC0)
        let cmd_byte = CMD_SEND_MS_REL_DATA | 0xC0;
        let response = [
            HEAD_HIGH, HEAD_LOW, ADDR_DEVICE, 0, cmd_byte,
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
            HEAD_HIGH, HEAD_LOW, ADDR_DEVICE, 0, cmd_byte,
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
        let expected0: u16 = (ADDR_HOST as u16) + 0 + (0x10u16);
        assert_eq!(frame0.checksum, expected0);
        assert_eq!(frame0.len(), FRAME_HEADER_SIZE + CHECKSUM_SIZE);

        // Test with max-length data
        let data = [0xFFu8; MAX_DATA_LEN];
        let frame_max = Frame::new(ADDR_HOST, 0x20, &data);
        let mut expected_max: u16 = (ADDR_HOST as u16) + (MAX_DATA_LEN as u16) + (0x20u16);
        for _ in 0..MAX_DATA_LEN {
            expected_max += 0xFFu16;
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
}
