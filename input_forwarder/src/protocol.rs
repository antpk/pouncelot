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
