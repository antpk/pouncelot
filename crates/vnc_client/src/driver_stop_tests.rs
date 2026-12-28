//! The driver must release held keys on a stop that arrives while the
//! refresh request is waiting to be sent.

use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{channel, Receiver as KeyEvents};

thread_local! {
    /// Set by a test: the next refresh request waits for ever, as it does on
    /// a full channel, and the provider is dropped while it waits.
    static STALL_REFRESH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) async fn stall_refresh(stop: &AtomicBool) {
    if STALL_REFRESH.take() {
        stop.store(true, Ordering::Relaxed);
        std::future::pending::<()>().await;
    }
}

/// A server without authentication that reports every key event and never
/// sends a picture.
fn silent_server() -> (u16, KeyEvents<(u32, bool)>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local address").port();
    let (send, events) = channel();
    std::thread::spawn(move || -> std::io::Result<()> {
        let (mut stream, _) = listener.accept()?;
        stream.write_all(b"RFB 003.008\n")?;
        stream.read_exact(&mut [0; 12])?;
        stream.write_all(&[1, 1])?; // one security type: none
        stream.read_exact(&mut [0; 1])?;
        stream.write_all(&[0; 4])?; // login accepted
        stream.read_exact(&mut [0; 1])?;
        // ServerInit: 4x4, 32 bit true colour, an empty name.
        stream.write_all(&[0, 4, 0, 4])?;
        stream.write_all(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0])?;
        stream.write_all(&[0; 4])?;
        loop {
            let mut kind = [0; 1];
            stream.read_exact(&mut kind)?;
            match kind[0] {
                0 => stream.read_exact(&mut [0; 19])?,
                2 => {
                    let mut head = [0; 3];
                    stream.read_exact(&mut head)?;
                    let count = usize::from(u16::from_be_bytes([head[1], head[2]]));
                    stream.read_exact(&mut vec![0; count * 4])?;
                }
                3 => stream.read_exact(&mut [0; 9])?,
                4 => {
                    let mut body = [0; 7];
                    stream.read_exact(&mut body)?;
                    let key = u32::from_be_bytes([body[3], body[4], body[5], body[6]]);
                    let _ = send.send((key, body[0] == 1));
                }
                5 => stream.read_exact(&mut [0; 5])?,
                _ => return Ok(()),
            }
        }
    });
    (port, events)
}

#[test]
fn a_stop_during_the_refresh_request_releases_held_keys() {
    const CTRL_L: u32 = 0xffe3;
    let (port, events) = silent_server();
    let slot = Arc::new(InputSlot::new());
    let gen = slot.begin_connection();
    slot.record_key_held(gen, CTRL_L);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let outcome = runtime.block_on(async {
        let stream = connect("127.0.0.1", port).await.expect("connect");
        let target = VncTarget {
            host: "127.0.0.1".to_string(),
            port,
            login: VncLogin::None,
            max_fps: 60,
            input: None,
        };
        let client = login(target, stream).await.expect("log in");
        let (tx, rx) = bounded(1);
        STALL_REFRESH.set(true);
        let stop = Arc::new(AtomicBool::new(false));
        stream_session(client, tx, rx, stop, 60, Some(slot), gen, None, false).await
    });
    outcome.expect("a stop is a clean end");
    assert!(!STALL_REFRESH.get(), "the refresh request was never reached");
    loop {
        let event = events
            .recv_timeout(Duration::from_secs(2))
            .expect("the server never saw Ctrl released");
        if event == (CTRL_L, false) {
            break;
        }
    }
}
