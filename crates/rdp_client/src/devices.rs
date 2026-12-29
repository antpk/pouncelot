//! The RDPDR device channel: the static `rdpdr` channel, which answers
//! the start of the channel and shares nothing.
//!
//! Windows sends nothing on the sound channel unless `rdpdr` is announced
//! and its start is completed ([MS-RDPEA] Appendix A). The driver
//! attaches it beside the sound channel when sound is on. The channel
//! keeps no devices: the device list is empty and every device request is
//! refused with a failure status, and nothing on this computer is ever
//! read, written or opened.
//!
//! The wire format is [MS-RDPEFS] section 2.2, checked byte for byte
//! against it: a 4-byte shared header (component and packet id, each a
//! little-endian u16) and small fixed bodies. Every message gets its
//! answer on its own; the channel keeps no order and no device state.

use std::cell::Cell;
use std::fmt;

use ironrdp_core::impl_as_any;
use ironrdp_pdu::{gcc::ChannelName, PduResult};
use ironrdp_svc::{CompressionCondition, SvcClientProcessor, SvcMessage, SvcProcessor};

/// [MS-RDPEFS] 2.2.1.1: the component of every core packet, and the
/// packet ids this channel reads and writes.
const COMPONENT_CORE: u16 = 0x4472;
const PACKET_SERVER_ANNOUNCE: u16 = 0x496E;
const PACKET_CLIENT_ID_CONFIRM: u16 = 0x4343;
const PACKET_CLIENT_NAME: u16 = 0x434E;
const PACKET_SERVER_CAPABILITY: u16 = 0x5350;
const PACKET_CLIENT_CAPABILITY: u16 = 0x4350;
const PACKET_DEVICE_LIST_ANNOUNCE: u16 = 0x4441;
const PACKET_DEVICE_IO_REQUEST: u16 = 0x4952;
const PACKET_DEVICE_IO_COMPLETION: u16 = 0x4943;

/// The shared header: component and packet id.
const HEADER_SIZE: usize = 4;

/// The version and client id after the announce, client id confirm and
/// announce reply headers: major u16, minor u16, client id u32
/// ([MS-RDPEFS] 2.2.2.2, 2.2.2.3, 2.2.2.6).
const VERSION_AND_ID_SIZE: usize = 8;

/// The body of a device I/O request after the header: DeviceId, FileId,
/// CompletionId, MajorFunction and MinorFunction, each a little-endian
/// u32 ([MS-RDPEFS] Device I/O Request). Anything after it is ignored.
const IO_REQUEST_BODY_SIZE: usize = 20;

/// The status of every refused request: unsuccessful
/// (`STATUS_UNSUCCESSFUL`, [MS-ERREF] 2.2).
const IO_STATUS_UNSUCCESSFUL: u32 = 0xC0000001;

/// The protocol version: major 1, and a minor of at most 13, the version
/// this channel implements.
const VERSION_MAJOR: u16 = 1;
const VERSION_MINOR_MAX: u16 = 13;

/// The static `rdpdr` channel: answers the start of the channel, shares
/// nothing, and keeps only the client name and the server's minor version.
pub(crate) struct DeviceChannel {
    client_name: String,
    /// The server's minor version, clamped to 13; 13 until an announce
    /// says otherwise.
    server_minor: u16,
    /// The start, the empty device list and the first refusal are logged
    /// once per connection, however often the server repeats them.
    started_logged: Cell<bool>,
    device_list_logged: Cell<bool>,
    refused_logged: Cell<bool>,
}

impl DeviceChannel {
    pub(crate) fn new(client_name: String) -> Self {
        Self {
            client_name,
            server_minor: VERSION_MINOR_MAX,
            started_logged: Cell::new(false),
            device_list_logged: Cell::new(false),
            refused_logged: Cell::new(false),
        }
    }

    /// The client name the channel sends; tests only.
    #[cfg(test)]
    pub(crate) fn client_name(&self) -> &str {
        &self.client_name
    }
}

impl_as_any!(DeviceChannel);

impl fmt::Debug for DeviceChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The name is the neutral one the connection sends; its length
        // says enough without printing it.
        f.debug_struct("DeviceChannel")
            .field("client_name_len", &self.client_name.len())
            .field("server_minor", &self.server_minor)
            .finish()
    }
}

impl SvcClientProcessor for DeviceChannel {}

impl SvcProcessor for DeviceChannel {
    fn channel_name(&self) -> ChannelName {
        ChannelName::from_static(b"rdpdr\0\0\0")
    }

    fn compression_condition(&self) -> CompressionCondition {
        CompressionCondition::Never
    }

    /// One RDPDR message is small; anything larger is refused by the
    /// chunk layer instead of being kept.
    fn max_message_size(&self) -> Option<usize> {
        Some(64 * 1024)
    }

    fn process(&mut self, payload: &[u8]) -> PduResult<Vec<SvcMessage>> {
        if payload.len() < HEADER_SIZE {
            return Ok(Vec::new());
        }
        let component = u16::from_le_bytes([payload[0], payload[1]]);
        let packet_id = u16::from_le_bytes([payload[2], payload[3]]);
        let body = &payload[HEADER_SIZE..];

        match (component, packet_id) {
            (COMPONENT_CORE, PACKET_SERVER_ANNOUNCE) if body.len() >= VERSION_AND_ID_SIZE => {
                let minor = u16::from_le_bytes([body[2], body[3]]);
                let client_id = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
                self.server_minor = minor.min(VERSION_MINOR_MAX);
                if !self.started_logged.replace(true) {
                    log::info!("RDP device channel: the server started it; nothing is shared");
                }
                Ok(vec![
                    SvcMessage::from(announce_reply(self.server_minor, client_id)),
                    SvcMessage::from(client_name(&self.client_name)),
                ])
            }
            (COMPONENT_CORE, PACKET_SERVER_CAPABILITY) => Ok(vec![SvcMessage::from(
                capability_response(self.server_minor),
            )]),
            (COMPONENT_CORE, PACKET_CLIENT_ID_CONFIRM) if body.len() >= VERSION_AND_ID_SIZE => {
                if !self.device_list_logged.replace(true) {
                    log::info!("RDP device channel: answered with an empty device list");
                }
                Ok(vec![SvcMessage::from(empty_device_list())])
            }
            // Every device request is refused, whatever the major
            // function and known or not: the channel has no devices.
            // A request cut short of its five numbers gets no reply at
            // all.
            (COMPONENT_CORE, PACKET_DEVICE_IO_REQUEST) if body.len() >= IO_REQUEST_BODY_SIZE => {
                if !self.refused_logged.replace(true) {
                    log::warn!(
                        "RDP device channel: the server asked for a device although none is shared; refused"
                    );
                }
                let device_id = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
                let completion_id = u32::from_le_bytes([body[8], body[9], body[10], body[11]]);
                let major_function = u32::from_le_bytes([body[12], body[13], body[14], body[15]]);
                Ok(vec![SvcMessage::from(device_io_completion(
                    device_id,
                    completion_id,
                    major_function,
                ))])
            }
            _ => Ok(Vec::new()),
        }
    }
}

/// One RDPDR message: the shared header and its body, every number a
/// little-endian u16 or u32 as it sits on the wire ([MS-RDPEFS] 2.2.1.1).
fn message(component: u16, packet_id: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_SIZE + body.len());
    out.extend_from_slice(&component.to_le_bytes());
    out.extend_from_slice(&packet_id.to_le_bytes());
    out.extend_from_slice(body);
    out
}

/// The announce reply: version 1 and the clamped server minor, and the
/// server's own client id, echoed ([MS-RDPEFS] 2.2.2.3).
fn announce_reply(minor: u16, client_id: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(VERSION_AND_ID_SIZE);
    body.extend_from_slice(&VERSION_MAJOR.to_le_bytes());
    body.extend_from_slice(&minor.to_le_bytes());
    body.extend_from_slice(&client_id.to_le_bytes());
    message(COMPONENT_CORE, PACKET_CLIENT_ID_CONFIRM, &body)
}

/// The client name: the Unicode flag, the code page 0, the byte length
/// with the NUL, and the name in UTF-16LE ([MS-RDPEFS] 2.2.2.5).
fn client_name(name: &str) -> Vec<u8> {
    let mut utf16 = Vec::with_capacity(name.len() * 2 + 2);
    for unit in name.encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    utf16.extend_from_slice(&0u16.to_le_bytes()); // the NUL

    let mut body = Vec::with_capacity(12 + utf16.len());
    body.extend_from_slice(&1u32.to_le_bytes()); // Unicode flag 1
    body.extend_from_slice(&0u32.to_le_bytes()); // code page 0
    body.extend_from_slice(&u32::try_from(utf16.len()).unwrap_or(u32::MAX).to_le_bytes());
    body.extend_from_slice(&utf16);
    message(COMPONENT_CORE, PACKET_CLIENT_NAME, &body)
}

/// The capability response: one set, the general one, 44 bytes, version
/// 2, and nothing else — no drive, printer, port or smart card
/// ([MS-RDPEFS] 2.2.2.8).
fn capability_response(server_minor: u16) -> Vec<u8> {
    let mut body = Vec::with_capacity(8 + 44);
    body.extend_from_slice(&1u16.to_le_bytes()); // 1 capability set
    body.extend_from_slice(&0u16.to_le_bytes()); // padding
    body.extend_from_slice(&1u16.to_le_bytes()); // capability type: general
    body.extend_from_slice(&44u16.to_le_bytes()); // length 44
    body.extend_from_slice(&2u32.to_le_bytes()); // version 2
    body.extend_from_slice(&0u32.to_le_bytes()); // OS type 0
    body.extend_from_slice(&0u32.to_le_bytes()); // OS version 0
    body.extend_from_slice(&VERSION_MAJOR.to_le_bytes()); // protocol major 1
    body.extend_from_slice(&server_minor.to_le_bytes()); // protocol minor
    body.extend_from_slice(&0x3FFFu32.to_le_bytes()); // IO code 1
    body.extend_from_slice(&0u32.to_le_bytes()); // IO code 2
    body.extend_from_slice(&0x6u32.to_le_bytes()); // extended PDU: display name, user logged on
    body.extend_from_slice(&0u32.to_le_bytes()); // extra flags 1
    body.extend_from_slice(&0u32.to_le_bytes()); // extra flags 2
    body.extend_from_slice(&0u32.to_le_bytes()); // special devices 0
    message(COMPONENT_CORE, PACKET_CLIENT_CAPABILITY, &body)
}

/// The refusal of a device I/O request: the same DeviceId and
/// CompletionId, `0xC0000001`, then zero bytes — 5 for create, write and
/// lock control, whose own replies are longer, 4 for every other value,
/// unknown ones included ([MS-RDPEFS] Device I/O Completion).
fn device_io_completion(device_id: u32, completion_id: u32, major_function: u32) -> Vec<u8> {
    let pads = match major_function {
        0x00 | 0x04 | 0x11 => 5,
        _ => 4,
    };
    let mut body = Vec::with_capacity(12 + pads);
    body.extend_from_slice(&device_id.to_le_bytes());
    body.extend_from_slice(&completion_id.to_le_bytes());
    body.extend_from_slice(&IO_STATUS_UNSUCCESSFUL.to_le_bytes());
    body.resize(12 + pads, 0);
    message(COMPONENT_CORE, PACKET_DEVICE_IO_COMPLETION, &body)
}

/// The device list announce: no devices at all ([MS-RDPEFS] 2.2.2.9).
fn empty_device_list() -> Vec<u8> {
    message(
        COMPONENT_CORE,
        PACKET_DEVICE_LIST_ANNOUNCE,
        &0u32.to_le_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodes each message the way the transport does, without the
    /// channel framing headers, so the tests compare the exact bytes.
    fn encoded(messages: &[SvcMessage]) -> Vec<Vec<u8>> {
        messages
            .iter()
            .map(|message| message.encode_unframed_pdu().unwrap())
            .collect()
    }

    // Every byte below is written out by hand from MS-RDPEFS section
    // 2.2, so the tests pin the wire format exactly.

    /// A server announce, version 1.13, client id 0x12345678
    /// (2.2.2.2): core component, announce id, version, client id.
    const SERVER_ANNOUNCE: [u8; 12] = [
        0x72, 0x44, 0x6E, 0x49, 0x01, 0x00, 0x0D, 0x00, 0x78, 0x56, 0x34, 0x12,
    ];

    /// The announce reply (2.2.2.3): version 1.13 and the same client id.
    const ANNOUNCE_REPLY: [u8; 12] = [
        0x72, 0x44, 0x43, 0x43, 0x01, 0x00, 0x0D, 0x00, 0x78, 0x56, 0x34, 0x12,
    ];

    /// The client name (2.2.2.5): Unicode flag 1, code page 0, 20 bytes,
    /// `pouncelot` in UTF-16LE with the NUL.
    const CLIENT_NAME: [u8; 36] = [
        0x72, 0x44, 0x4E, 0x43, // core, client name
        0x01, 0x00, 0x00, 0x00, // Unicode flag 1
        0x00, 0x00, 0x00, 0x00, // code page 0
        0x14, 0x00, 0x00, 0x00, // 20 bytes: the name and its NUL
        0x70, 0x00, 0x6F, 0x00, 0x75, 0x00, 0x6E, 0x00, // p o u n
        0x63, 0x00, 0x65, 0x00, 0x6C, 0x00, 0x6F, 0x00, // c e l o
        0x74, 0x00, 0x00, 0x00, // t and the NUL
    ];

    /// A server capability request with two sets, the general and a
    /// printer one (2.2.2.7). The client answers with its own set
    /// whatever the server offered.
    const SERVER_CAPABILITY: [u8; 60] = [
        0x72, 0x44, 0x50, 0x53, 0x02, 0x00, 0x00, 0x00, // core, request, 2 sets, padding
        // The general set, version 2, 44 bytes.
        0x01, 0x00, 0x2C, 0x00, 0x02, 0x00, 0x00, 0x00, // general, length 44, version 2
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // OS type and version
        0x01, 0x00, 0x0D, 0x00, 0xFF, 0x3F, 0x00, 0x00, // version 1.13, IO code 1
        0x00, 0x00, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00, // IO code 2, extended PDU
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // extra flags 1 and 2
        0x00, 0x00, 0x00, 0x00, // special devices
        // The printer set, version 1, 8 bytes.
        0x02, 0x00, 0x08, 0x00, 0x01, 0x00, 0x00, 0x00, // printer, length 8, version 1
    ];

    /// The capability response (2.2.2.8): one set, the general one, 44
    /// bytes, version 2, and nothing else.
    const CLIENT_CAPABILITY: [u8; 52] = [
        0x72, 0x44, 0x50, 0x43, 0x01, 0x00, 0x00, 0x00, // core, response, 1 set, padding
        0x01, 0x00, 0x2C, 0x00, 0x02, 0x00, 0x00, 0x00, // general, length 44, version 2
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // OS type and version 0
        0x01, 0x00, 0x0D, 0x00, 0xFF, 0x3F, 0x00, 0x00, // version 1.13, IO code 1
        0x00, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, // IO code 2, extended PDU 0x6
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // extra flags 1 and 2
        0x00, 0x00, 0x00, 0x00, // special devices 0
    ];

    /// The server's client ID confirm (2.2.2.6).
    const CLIENT_ID_CONFIRM: [u8; 12] = [
        0x72, 0x44, 0x43, 0x43, 0x01, 0x00, 0x0D, 0x00, 0x78, 0x56, 0x34, 0x12,
    ];

    /// The device list announce in answer (2.2.2.9): no devices.
    const DEVICE_LIST_EMPTY: [u8; 8] = [0x72, 0x44, 0x41, 0x44, 0x00, 0x00, 0x00, 0x00];

    fn new_channel() -> DeviceChannel {
        DeviceChannel::new("pouncelot".to_string())
    }

    /// P1: the server announce gets the announce reply with the same
    /// client id and version 1.13, then the client name.
    #[test]
    fn p1_server_announce_gets_the_reply_and_the_name() {
        let mut channel = new_channel();
        let replies = encoded(&channel.process(&SERVER_ANNOUNCE).unwrap());
        assert_eq!(
            replies,
            vec![ANNOUNCE_REPLY.to_vec(), CLIENT_NAME.to_vec()],
            "the announce reply and the client name, both at once"
        );
    }

    /// P1: a server minor version above 13 is answered with 13; below it,
    /// with the server's own.
    #[test]
    fn p1_server_minor_is_clamped_to_thirteen() {
        // An announce of version 1.32 is answered with 1.13.
        let mut channel = new_channel();
        let announce = [
            0x72, 0x44, 0x6E, 0x49, 0x01, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let replies = encoded(&channel.process(&announce).unwrap());
        let expected = [
            0x72, 0x44, 0x43, 0x43, 0x01, 0x00, 0x0D, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(replies[0], expected, "version 1.13, clamped from 1.32");

        // An announce of version 1.5 is answered with 1.5, the server's own.
        let mut channel = new_channel();
        let announce = [
            0x72, 0x44, 0x6E, 0x49, 0x01, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let replies = encoded(&channel.process(&announce).unwrap());
        let expected = [
            0x72, 0x44, 0x43, 0x43, 0x01, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(replies[0], expected, "version 1.5, the server's own");
    }

    /// P2: a capability request with several capability sets gets one
    /// response with the general set only, 44 bytes, version 2.
    #[test]
    fn p2_capability_request_gets_one_general_set() {
        let mut channel = new_channel();
        let replies = encoded(&channel.process(&SERVER_CAPABILITY).unwrap());
        assert_eq!(
            replies,
            vec![CLIENT_CAPABILITY.to_vec()],
            "the general set only, whatever the server offered"
        );
    }

    /// P2 after an announce of version 1.5: the capability response
    /// carries the server's minor version, 5.
    #[test]
    fn p2_the_capability_response_carries_the_server_minor() {
        let mut channel = new_channel();
        let announce = [
            0x72, 0x44, 0x6E, 0x49, 0x01, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        channel.process(&announce).expect("the announce is answered");
        let replies = encoded(&channel.process(&SERVER_CAPABILITY).unwrap());
        // The general set of CLIENT_CAPABILITY, with the protocol minor
        // 5 in place of 13: bytes 26 and 27 of the response.
        let mut expected = CLIENT_CAPABILITY.to_vec();
        expected[26] = 0x05;
        expected[27] = 0x00;
        assert_eq!(replies, vec![expected], "the response carries minor 5");
    }

    /// P3: the client ID confirm gets the device list announce with
    /// count 0.
    #[test]
    fn p3_client_id_confirm_gets_an_empty_device_list() {
        let mut channel = new_channel();
        let replies = encoded(&channel.process(&CLIENT_ID_CONFIRM).unwrap());
        assert_eq!(replies, vec![DEVICE_LIST_EMPTY.to_vec()]);
    }

    /// P4: everything else gets no reply: the user logged on, a device
    /// reply, printer data on the printer component, an unknown packet,
    /// an unknown component.
    #[test]
    fn p4_other_packets_and_components_get_no_reply() {
        let mut channel = new_channel();
        let user_logged_on = [0x72, 0x44, 0x4C, 0x55, 0x00, 0x00, 0x00, 0x00];
        let device_reply = [0x72, 0x44, 0x72, 0x64, 0x00, 0x00, 0x00, 0x00];
        let printer_data = [0x52, 0x50, 0x43, 0x50, 0x00, 0x00, 0x00, 0x00];
        let unknown_packet = [0x72, 0x44, 0x99, 0x99, 0x00, 0x00, 0x00, 0x00];
        let unknown_component = [0x99, 0x99, 0x49, 0x6E, 0x00, 0x00, 0x00, 0x00];
        for payload in [
            &user_logged_on,
            &device_reply,
            &printer_data,
            &unknown_packet,
            &unknown_component,
        ] {
            assert!(
                channel.process(payload).unwrap().is_empty(),
                "{payload:02X?} must get no reply"
            );
        }
    }

    /// P6 (start of it): a cut or empty message gets no reply and no
    /// panic.
    #[test]
    fn p6_short_messages_get_no_reply() {
        let mut channel = new_channel();
        let empty: &[u8] = &[];
        let one: &[u8] = &[0x72];
        let two: &[u8] = &[0x72, 0x44];
        let three: &[u8] = &[0x72, 0x44, 0x6E];
        let header_only: &[u8] = &[0x72, 0x44, 0x6E, 0x49];
        // An announce whose body is cut short of the version and id.
        let cut: &[u8] = &[0x72, 0x44, 0x6E, 0x49, 0x01, 0x00];
        for payload in [empty, one, two, three, header_only, cut] {
            assert!(
                channel.process(payload).unwrap().is_empty(),
                "{payload:02X?} must get no reply"
            );
        }
    }

    /// P5: a device I/O request, whatever the major function, gets one
    /// Device I/O completion with the same DeviceId and CompletionId,
    /// `0xC0000001`, then zero bytes: 5 for create, write and lock
    /// control, 4 for every other value. Nothing is ever served.
    #[test]
    fn p5_device_io_requests_get_one_unsuccessful_completion() {
        // The request: core component, I/O request id, then DeviceId,
        // FileId, CompletionId, MajorFunction and MinorFunction, each a
        // little-endian u32, then bytes the channel must ignore.
        let io_request = |major: u32| -> Vec<u8> {
            let mut request = vec![0x72, 0x44, 0x52, 0x49]; // core, 0x4952
            request.extend_from_slice(&[0x78, 0x56, 0x34, 0x12]); // DeviceId
            request.extend_from_slice(&[0x11, 0x22, 0x33, 0x44]); // FileId
            request.extend_from_slice(&[0xDE, 0xFB, 0x9A, 0x11]); // CompletionId
            request.extend_from_slice(&major.to_le_bytes()); // MajorFunction
            request.extend_from_slice(&[0x07, 0x00, 0x00, 0x00]); // MinorFunction
            request.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]); // ignored
            request
        };
        // The reply, byte for byte: core component, completion packet id,
        // DeviceId, CompletionId, IoStatus 0xC0000001, then zeros.
        let io_completion = |pads: usize| -> Vec<u8> {
            let mut reply = vec![0x72, 0x44, 0x43, 0x49]; // core, 0x4943
            reply.extend_from_slice(&[0x78, 0x56, 0x34, 0x12]); // DeviceId
            reply.extend_from_slice(&[0xDE, 0xFB, 0x9A, 0x11]); // CompletionId
            reply.extend_from_slice(&[0x01, 0x00, 0x00, 0xC0]); // IoStatus
            reply.extend(std::iter::repeat(0u8).take(pads));
            reply
        };

        // (major function, zero bytes): create 0x00, write 0x04 and
        // lock control 0x11 get 5, every other value 4, unknown ones
        // included.
        let table: [(u32, usize); 15] = [
            (0x00, 5),
            (0x02, 4),
            (0x03, 4),
            (0x04, 5),
            (0x05, 4),
            (0x06, 4),
            (0x0A, 4),
            (0x0B, 4),
            (0x0C, 4),
            (0x0E, 4),
            (0x11, 5),
            (0x14, 4),
            (0x15, 4),
            (0x1B, 4),
            (0xFFFF_FFFF, 4),
        ];
        let mut channel = new_channel();
        for (major, pads) in table {
            let replies = encoded(&channel.process(&io_request(major)).unwrap());
            assert_eq!(
                replies,
                vec![io_completion(pads)],
                "major function {major:#010X} must get one completion with {pads} zero bytes"
            );
        }
    }

    /// P6: a device I/O request whose body is shorter than the 20 bytes
    /// of its five numbers gets no reply, at every length from 0 bytes
    /// to one short of the full 24.
    #[test]
    fn p6_a_cut_device_io_request_gets_no_reply() {
        let mut channel = new_channel();
        let mut full = vec![0x72, 0x44, 0x52, 0x49]; // core, 0x4952
        for _ in 0..5 {
            full.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
        }
        assert_eq!(full.len(), 24);
        for len in 0..full.len() {
            let replies = channel.process(&full[..len]).unwrap();
            assert!(
                replies.is_empty(),
                "a request cut to {len} bytes must get no reply"
            );
        }
    }

    /// No packet id, on the core component or another, with a junk body,
    /// ever panics, errors or answers more than twice.
    #[test]
    fn no_input_ever_panics_errors_or_answers_more_than_twice() {
        let mut channel = new_channel();
        let junk: Vec<u8> = (0..32).map(|i| (i as u16 * 7 + 3) as u8).collect();
        for component in [0x4472u16, 0x9999] {
            for packet_id in 0..=u16::MAX {
                let mut payload = Vec::with_capacity(HEADER_SIZE + junk.len());
                payload.extend_from_slice(&component.to_le_bytes());
                payload.extend_from_slice(&packet_id.to_le_bytes());
                payload.extend_from_slice(&junk);
                let replies = channel.process(&payload).unwrap();
                assert!(
                    replies.len() <= 2,
                    "component {component:#06}, packet {packet_id:#06} answered {} times",
                    replies.len()
                );
            }
        }
    }

    /// P7: a whole start repeated gets the same answers, on a fresh
    /// channel and on the same one.
    #[test]
    fn p7_the_start_repeated_is_answered_the_same() {
        let start = |channel: &mut DeviceChannel| {
            let mut out = Vec::new();
            out.extend(encoded(&channel.process(&SERVER_ANNOUNCE).unwrap()));
            out.extend(encoded(&channel.process(&SERVER_CAPABILITY).unwrap()));
            out.extend(encoded(&channel.process(&CLIENT_ID_CONFIRM).unwrap()));
            out
        };

        let first = start(&mut new_channel());
        let second = start(&mut new_channel());
        assert_eq!(first, second, "a fresh channel answers the same");

        let mut one = new_channel();
        assert_eq!(start(&mut one), first, "the same channel answers the same");
        assert_eq!(start(&mut one), first, "and again after logon");
    }

    /// One device I/O request, as the server sends it, for the given
    /// major function: DeviceId, FileId, CompletionId, MajorFunction and
    /// MinorFunction, each a little-endian u32.
    fn io_request(major: u32) -> Vec<u8> {
        let mut request = vec![0x72, 0x44, 0x52, 0x49]; // core, 0x4952
        request.extend_from_slice(&[0x78, 0x56, 0x34, 0x12]); // DeviceId
        request.extend_from_slice(&[0x11, 0x22, 0x33, 0x44]); // FileId
        request.extend_from_slice(&[0xDE, 0xFB, 0x9A, 0x11]); // CompletionId
        request.extend_from_slice(&major.to_le_bytes()); // MajorFunction
        request.extend_from_slice(&0x07u32.to_le_bytes()); // MinorFunction
        request
    }

    /// L1: the device channel's log lines come at most once per connection,
    /// however often the server repeats the start or asks for a device, and
    /// carry nothing private.
    #[test]
    fn l1_the_device_channel_log_lines_come_once_per_connection() {
        crate::log_capture_tests::install();
        // Lines earlier tests left on this thread must not count.
        crate::log_capture_tests::take_lines();

        let mut channel = new_channel();

        // The start and two device requests, repeated twice on the same
        // channel object, as a server does after logon.
        for _ in 0..2 {
            assert!(!channel.process(&SERVER_ANNOUNCE).unwrap().is_empty());
            assert!(!channel.process(&CLIENT_ID_CONFIRM).unwrap().is_empty());
            assert!(!channel.process(&io_request(0x00)).unwrap().is_empty());
            assert!(!channel.process(&io_request(0x04)).unwrap().is_empty());
        }

        let lines = crate::log_capture_tests::take_lines();
        let count = |needle: &str| lines.iter().filter(|line| line.contains(needle)).count();
        assert_eq!(
            count("RDP device channel: the server started it"),
            1,
            "the start line exactly once: {lines:?}"
        );
        assert_eq!(
            count("RDP device channel: answered with an empty device list"),
            1,
            "the device list line exactly once: {lines:?}"
        );
        assert_eq!(
            count("RDP device channel: the server asked for a device"),
            1,
            "the refusal warning exactly once: {lines:?}"
        );
        assert!(
            lines.iter().all(|line| !line.contains("pouncelot")),
            "no line may carry the client name: {lines:?}"
        );
    }
}
