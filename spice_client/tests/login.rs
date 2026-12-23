//! Login, encryption and two-session tests for the SPICE source (plan task
//! 4c: rows L1-L4, T1-T3, T5, D2).
//!
//! Each test boots a diskless QEMU — its own boot text is picture enough —
//! and talks SPICE to it through [`SpiceProvider`]. The QEMU itself lives
//! in `support/server.rs`, shared with `cli_interface`'s `spice_e2e`. Run
//! with: `cargo test -p spice_client --test login -- --ignored`
#![cfg(not(target_os = "macos"))]

#[path = "support/server.rs"]
mod server;

use core_pipeline::{RgbaOutcome, VideoCaptureProvider};
use device_manager::Password;
use server::{Server, SECRET};
use spice_client::{Endpoint, SpiceError, SpiceProvider, SpiceTarget};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Connect with `target` and wait for the outcome: `Ok` when a frame
/// arrives, `Err` with the end reason when the session ends first. At most
/// 20 s.
fn outcome(target: SpiceTarget) -> Result<(), SpiceError> {
    let mut provider = SpiceProvider::connect(target);
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        match provider.next_frame_rgba() {
            RgbaOutcome::Frame(..) => return Ok(()),
            RgbaOutcome::Failed(reason) => {
                return Err(SpiceError::Protocol(reason));
            }
            RgbaOutcome::NoFrame | RgbaOutcome::Unavailable => {
                if provider.is_end_of_stream() {
                    return Err(provider
                        .last_error()
                        .expect("the session ended without an error"));
                }
            }
        }
    }
    Err(SpiceError::Protocol("no frame within 20 s".to_string()))
}

/// A target for `server` with the given overrides.
fn target(
    server: &Server,
    tls_port: Option<u16>,
    password: Option<&str>,
    ca_file: Option<PathBuf>,
    host: &str,
) -> SpiceTarget {
    SpiceTarget {
        host: host.to_string(),
        endpoint: Endpoint::Tcp {
            port: Some(server.port),
            tls_port,
        },
        password: password.map(Password::new),
        ca_file,
        max_fps: 30,
    }
}

/// L1-L4: the password rules — a right password connects, a wrong one is
/// refused without ever showing the password, and a missing or empty one
/// is asked for.
#[test]
#[ignore = "needs QEMU"]
fn passwords() {
    // A server with a password: the secret object `pw` holds SECRET.
    let server = Server::start("password-secret=pw", false);

    // L2: the right password connects.
    let right = outcome(target(&server, None, Some(SECRET), None, "127.0.0.1"));
    assert!(right.is_ok(), "the right password was refused");

    // L3: a wrong password is refused, and neither the Debug nor the
    // Display output ever carries it. The password is unusual on purpose,
    // so a hit can only be a leak.
    let wrong = "zZ9!qXw2#pL7$vN4";
    let refused = outcome(target(&server, None, Some(wrong), None, "127.0.0.1"))
        .expect_err("a wrong password must not connect");
    assert!(
        matches!(refused, SpiceError::LoginRefused { .. }),
        "expected LoginRefused, got {refused:?}"
    );
    let shown = format!("{refused:?}");
    assert!(!shown.contains(wrong), "the Debug output carries the password: {shown}");
    let shown = refused.to_string();
    assert!(!shown.contains(wrong), "the Display output carries the password: {shown}");

    // L4: no password, and an empty one, are both asked for.
    for password in [None, Some("")] {
        let asked = outcome(target(&server, None, password, None, "127.0.0.1"))
            .expect_err("a server with a password must not connect without one");
        assert!(
            matches!(asked, SpiceError::PasswordRequired { .. }),
            "expected PasswordRequired, got {asked:?}"
        );
    }

    // L1: a server without ticketing connects with no password, and with
    // one it does not need.
    let open = Server::start("disable-ticketing=on", false);
    for password in [None, Some(SECRET)] {
        let connected = outcome(target(&open, None, password, None, "127.0.0.1"));
        assert!(
            connected.is_ok(),
            "a ticket-less server refused the password {password:?}"
        );
    }
}

/// T1-T3: the TLS rules — the right CA file connects, another CA or none
/// is not trusted, and a certificate for 127.0.0.1 only is not trusted
/// under the name "localhost".
#[test]
#[ignore = "needs QEMU"]
fn tls() {
    let server = Server::start("disable-ticketing=on", true);
    let ca = server.dir.path().join("ca-cert.pem");
    let other_ca = server.dir.path().join("other-ca.pem");
    assert!(ca.exists(), "the CA certificate is missing");
    assert!(other_ca.exists(), "the other CA is missing");

    // T1: the TLS port with the right CA file connects.
    let connected = outcome(target(&server, Some(server.tls_port), None, Some(ca.clone()), "127.0.0.1"));
    assert!(connected.is_ok(), "the right CA file was refused");

    // T2: another CA is not trusted, and neither is none at all.
    for ca_file in [Some(other_ca), None] {
        let untrusted =
            outcome(target(&server, Some(server.tls_port), None, ca_file, "127.0.0.1"))
                .expect_err("an untrusted certificate must not connect");
        assert!(
            matches!(untrusted, SpiceError::UntrustedCertificate { .. }),
            "expected UntrustedCertificate, got {untrusted:?}"
        );
    }

    // T3: the certificate is for 127.0.0.1 only, so the name "localhost"
    // does not match it, whatever the right CA file says.
    let named = outcome(target(
        &server,
        Some(server.tls_port),
        None,
        Some(ca.clone()),
        "localhost",
    ))
    .expect_err("a certificate for another name must not connect");
    assert!(
        matches!(named, SpiceError::UntrustedCertificate { .. }),
        "expected UntrustedCertificate, got {named:?}"
    );

    // The TLS port pointing at the plain port: the plain port does not
    // speak TLS. UntrustedCertificate or Protocol, both are the row's
    // meaning; say which one came out.
    let plain =
        outcome(target(&server, Some(server.port), None, Some(ca), "127.0.0.1"))
            .expect_err("the plain port must not pass as a TLS port");
    match plain {
        SpiceError::UntrustedCertificate { .. } => {
            println!("the plain port as a TLS port: UntrustedCertificate")
        }
        SpiceError::Protocol(_) => println!("the plain port as a TLS port: Protocol"),
        other => panic!("expected UntrustedCertificate or Protocol, got {other:?}"),
    }
}

/// T5: a server that demands encryption on its channels, met with only
/// the plain port, is answered with EncryptionRequired.
#[test]
#[ignore = "needs QEMU"]
fn encryption_required() {
    // QEMU refuses a tls-channel without a TLS port, so both servers have
    // one; the targets below carry only the plain port. The display server
    // also drops ticketing: with a password demanded, the main channel
    // fails its login before the display channel's TLS demand can fire.
    for options in ["tls-channel=main", "tls-channel=display,disable-ticketing=on"] {
        let server = Server::start(options, true);
        let demanded = outcome(SpiceTarget {
            host: "127.0.0.1".to_string(),
            endpoint: Endpoint::Tcp {
                port: Some(server.port),
                tls_port: None,
            },
            password: None,
            ca_file: None,
            max_fps: 30,
        })
        .expect_err("a server that demands encryption must not connect in the plain");
        assert!(
            matches!(demanded, SpiceError::EncryptionRequired { .. }),
            "{options}: expected EncryptionRequired, got {demanded:?}"
        );
    }
}

/// D2: two providers in one process at the same time, each with its own
/// frame; dropping one leaves the other connected.
#[test]
#[ignore = "needs QEMU"]
fn two_sessions_at_once() {
    let first = Server::start("disable-ticketing=on", false);
    let second = Server::start("disable-ticketing=on", false);

    let one = SpiceProvider::connect(target(&first, None, None, None, "127.0.0.1"));
    let two = SpiceProvider::connect(target(&second, None, None, None, "127.0.0.1"));

    // Both get a frame within 20 s.
    let deadline = Instant::now() + Duration::from_secs(20);
    let (mut one, mut two) = (one, two);
    let mut seen = [false; 2];
    while Instant::now() < deadline && !(seen[0] && seen[1]) {
        for (index, provider) in [(0, &mut one), (1, &mut two)] {
            if seen[index] {
                continue;
            }
            match provider.next_frame_rgba() {
                RgbaOutcome::Frame(..) => seen[index] = true,
                RgbaOutcome::Failed(reason) => {
                    panic!("the session failed: {reason}");
                }
                RgbaOutcome::NoFrame | RgbaOutcome::Unavailable => {
                    assert!(
                        !provider.is_end_of_stream(),
                        "session {index} ended: {:?}",
                        provider.last_error()
                    );
                }
            }
        }
    }
    assert!(seen[0] && seen[1], "the two sessions did not both deliver a frame");

    // Dropping one leaves the other connected for 500 ms.
    drop(one);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        !two.is_end_of_stream(),
        "the other session ended when one was dropped: {:?}",
        two.last_error()
    );
}