//! Login, encryption and two-session tests for the SPICE source (plan task
//! 4c: rows L1-L4, T1-T3, T5, D2).
//!
//! Each test boots a diskless QEMU — its own boot text is picture enough —
//! and talks SPICE to it through [`SpiceProvider`]. Run with:
//! `cargo test -p spice_client --test login -- --ignored`

use core_pipeline::{RgbaOutcome, VideoCaptureProvider};
use device_manager::Password;
use spice_client::{SpiceError, SpiceProvider, SpiceTarget};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// The password QEMU's `secret` object `pw` holds.
const SECRET: &str = "hunter2";

/// A diskless QEMU with a SPICE server: the plain port, the TLS port, and
/// a temp dir with QEMU's output and, with `tls`, the certificates. Dropping
/// kills the child, so no QEMU survives a failed test.
struct Server {
    child: Child,
    port: u16,
    tls_port: u16,
    dir: TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    /// Boot a diskless QEMU. `options` replaces the part of the `-spice`
    /// argument after `addr=127.0.0.1`; with `tls`, the server also listens
    /// on a TLS port with certificates made in its temp dir.
    fn start(options: &str, tls: bool) -> Server {
        let listeners = [
            TcpListener::bind("127.0.0.1:0").expect("bind a free port"),
            TcpListener::bind("127.0.0.1:0").expect("bind a free port"),
        ];
        let mut ports = Vec::new();
        for listener in &listeners {
            ports.push(listener.local_addr().expect("local addr").port());
        }
        drop(listeners);
        let (port, tls_port) = (ports[0], ports[1]);

        let dir = TempDir::new().expect("temp dir for the server");
        let log_path = dir.path().join("qemu.log");
        if tls {
            make_certs(dir.path());
        }
        // The -spice argument, in the spec's order: the ports, then the
        // address, then the options.
        let ports = if tls {
            format!(
                "port={port},tls-port={tls_port},x509-dir={}",
                dir.path().display()
            )
        } else {
            format!("port={port}")
        };
        let spice = format!("{ports},addr=127.0.0.1,{options}");
        let log = std::fs::File::create(&log_path).expect("create the QEMU output file");
        let mut child = Command::new("qemu-system-x86_64")
            .args([
                "-display",
                "none",
                "-m",
                "128",
                "-vga",
                "qxl",
                "-nodefaults",
                "-monitor",
                "none",
                "-object",
                "secret,id=pw,data=hunter2",
                "-spice",
                spice.as_str(),
            ])
            .stdout(Stdio::from(log.try_clone().expect("clone the QEMU log")))
            .stderr(Stdio::from(log))
            .spawn()
            .expect("start qemu-system-x86_64 — is QEMU installed?");
        wait_ready(&mut child, port, &log_path);
        Server {
            child,
            port,
            tls_port,
            dir,
        }
    }
}

/// Wait up to 10 s for the SPICE port to accept a connection; fail early
/// with QEMU's output when it ends before that.
fn wait_ready(child: &mut Child, port: u16, log_path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().expect("check QEMU") {
            let output = std::fs::read_to_string(log_path).unwrap_or_default();
            panic!("QEMU ended early with {status}:\n{output}");
        }
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the SPICE port never opened within 10 s"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Make the certificates QEMU's `x509-dir` wants — exactly `ca-cert.pem`,
/// `server-cert.pem` and `server-key.pem` — plus a second, unrelated CA.
/// The server certificate is for 127.0.0.1 only, so a certificate checked
/// against another name fails (row T3).
fn make_certs(dir: &Path) {
    let run = |args: &[&str]| {
        let status = Command::new("openssl")
            .args(args)
            .current_dir(dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run openssl — is it installed?");
        assert!(status.success(), "openssl {args:?} failed");
    };
    // A self-signed certificate authority.
    run(&[
        "req", "-x509", "-newkey", "rsa:2048",
        "-keyout", "ca-key.pem", "-out", "ca-cert.pem",
        "-days", "1", "-nodes", "-subj", "/CN=pouncelot-test-ca",
        "-addext", "basicConstraints=critical,CA:TRUE",
    ]);
    // The server key and a certificate request for it.
    run(&[
        "req", "-new", "-newkey", "rsa:2048",
        "-keyout", "server-key.pem", "-out", "server.csr",
        "-days", "1", "-nodes", "-subj", "/CN=127.0.0.1",
    ]);
    std::fs::write(
        dir.join("server.ext"),
        "subjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n",
    )
    .expect("write server.ext");
    // The request, signed by the CA, with the name extension.
    run(&[
        "x509", "-req", "-in", "server.csr",
        "-CA", "ca-cert.pem", "-CAkey", "ca-key.pem", "-CAcreateserial",
        "-out", "server-cert.pem", "-days", "1", "-extfile", "server.ext",
    ]);
    // A second, unrelated authority.
    run(&[
        "req", "-x509", "-newkey", "rsa:2048",
        "-keyout", "other-ca-key.pem", "-out", "other-ca.pem",
        "-days", "1", "-nodes", "-subj", "/CN=pouncelot-other-ca",
    ]);
}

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
        port: Some(server.port),
        tls_port,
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
            port: Some(server.port),
            tls_port: None,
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