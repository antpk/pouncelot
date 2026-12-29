//! Tests for the socket pairs. They run on Windows only, because the module
//! is; the thread runs them on a Windows computer with scripts/test-windows.sh.

use super::{check, exchange_numbers, make_pairs};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// A pair on 127.0.0.1 made the plain way, for tests that need streams whose
/// far ends belong to the test.
fn connected_pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    (client, server)
}

/// S1: five pairs within two seconds; bytes written on one end arrive on the
/// other and the other way; the ten local ports are all different.
#[test]
fn s1_pairs_carry_bytes_and_ports_are_distinct() {
    let mut pairs = match make_pairs(5, Duration::from_secs(2)) {
        Ok(pairs) => pairs,
        Err(e) => panic!("five pairs within two seconds: {e}"),
    };
    assert_eq!(pairs.len(), 5);
    let mut ports = std::collections::HashSet::new();
    for pair in &mut pairs {
        for s in [&pair.ours, &pair.theirs] {
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            assert!(ports.insert(s.local_addr().unwrap().port()));
        }
        pair.ours.write_all(b"one way").unwrap();
        let mut got = [0u8; 7];
        pair.theirs.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"one way");
        pair.theirs.write_all(b"the other").unwrap();
        let mut got = [0u8; 9];
        pair.ours.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"the other");
    }
    assert_eq!(ports.len(), 10);
}

/// S3 wrong partner: two separate connections; checking one end of the first
/// against one end of the second is refused, and the far ends see the
/// connections close with zero bytes received.
#[test]
fn s3_wrong_partner_is_refused() {
    let (a1, mut far1) = connected_pair();
    let (a2, mut far2) = connected_pair();
    let err = match check(a1, a2, Duration::from_millis(300)) {
        Ok(_) => panic!("a wrong partner must be refused"),
        Err(e) => e,
    };
    assert_eq!(err.kind(), ErrorKind::PermissionDenied);
    let mut buf = [0u8; 16];
    assert_eq!(far1.read(&mut buf).unwrap(), 0);
    assert_eq!(far2.read(&mut buf).unwrap(), 0);
}

/// S3 silent partner: the far ends never send, so the exchange stops with
/// TimedOut at the limit, not at once and not much later.
#[test]
fn s3_silent_partner_times_out() {
    let (client1, _silent1) = connected_pair();
    let (client2, _silent2) = connected_pair();
    let mut a = client1;
    let mut b = client2;
    let start = Instant::now();
    let err = exchange_numbers(&mut a, &mut b, Duration::from_millis(300)).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TimedOut);
    let took = start.elapsed();
    assert!(took >= Duration::from_millis(250), "gave up after {took:?}");
    assert!(took < Duration::from_millis(1300), "took {took:?}");
}

/// S3 wrong number: somebody between the two sockets passes everything on,
/// but changes one bit of the number `spoil` counts. Each number is compared.
#[test]
fn s3_a_wrong_number_is_refused_in_both_directions() {
    let exchange = |spoil: Option<usize>| {
        let (mut a, mut far_a) = connected_pair();
        let (mut b, mut far_b) = connected_pair();
        let between = std::thread::spawn(move || {
            for turn in 0..2 {
                let (from, to) = match turn {
                    0 => (&mut far_a, &mut far_b),
                    _ => (&mut far_b, &mut far_a),
                };
                let mut number = [0u8; 16];
                if from.read_exact(&mut number).is_err() {
                    return;
                }
                if spoil == Some(turn) {
                    number[15] ^= 1;
                }
                to.write_all(&number).unwrap();
            }
        });
        let result = exchange_numbers(&mut a, &mut b, Duration::from_secs(5));
        drop((a, b));
        between.join().unwrap();
        result.map_err(|e| e.kind())
    };
    assert_eq!(exchange(None), Ok(()), "the control");
    assert_eq!(exchange(Some(0)), Err(ErrorKind::PermissionDenied));
    assert_eq!(exchange(Some(1)), Err(ErrorKind::PermissionDenied));
}

/// The sockets come from `call_each_other` in non-blocking mode; the exchange
/// must still wait for the numbers instead of giving up at once.
#[test]
fn the_exchange_waits_on_sockets_that_do_not_block() {
    let (mut a, _silent1) = connected_pair();
    let (mut b, _silent2) = connected_pair();
    a.set_nonblocking(true).unwrap();
    b.set_nonblocking(true).unwrap();
    let err = exchange_numbers(&mut a, &mut b, Duration::from_millis(300)).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TimedOut);
}

/// S3 slow partner: a far end that sends one byte every 100 ms does not
/// stretch the limit: 16 bytes would take 1.5 s, the limit is 300 ms.
#[test]
fn s3_slow_partner_ends_with_an_error() {
    let (a, _silent) = connected_pair();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let b = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (mut slow, _) = listener.accept().unwrap();
    std::thread::spawn(move || {
        for _ in 0..32 {
            if slow.write_all(&[0xA5]).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let mut a = a;
    let mut b = b;
    let start = Instant::now();
    let err = exchange_numbers(&mut a, &mut b, Duration::from_millis(300)).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TimedOut);
    assert!(start.elapsed() < Duration::from_millis(1300));
}

/// The random-number exchange works when the two ends really are each other's.
#[test]
fn exchange_numbers_succeeds_on_a_real_pair() {
    let (mut a, mut b) = connected_pair();
    exchange_numbers(&mut a, &mut b, Duration::from_millis(300)).unwrap();
}

/// S4: no time at all means an error at once, not a panic.
#[test]
fn s4_zero_limit_fails_at_once() {
    let start = Instant::now();
    let err = match make_pairs(5, Duration::ZERO) {
        Ok(_) => panic!("a zero limit must fail at once"),
        Err(e) => e,
    };
    assert_ne!(err.kind(), ErrorKind::WouldBlock);
    assert!(start.elapsed() < Duration::from_secs(2));
}

/// S6: neither end of a pair is inheritable by child programs.
#[test]
fn s6_ends_are_not_inheritable() {
    let pairs = match make_pairs(1, Duration::from_secs(2)) {
        Ok(pairs) => pairs,
        Err(e) => panic!("one pair: {e}"),
    };
    for s in [&pairs[0].ours, &pairs[0].theirs] {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};
        let mut flags = 0u32;
        // SAFETY: the socket is alive here; GetHandleInformation only reads
        // the handle and writes the flags.
        let ok = unsafe { GetHandleInformation(s.as_raw_socket() as _, &mut flags) };
        assert_ne!(ok, 0);
        assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
    }
}
