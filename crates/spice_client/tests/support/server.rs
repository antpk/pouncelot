//! A throwaway local QEMU with a SPICE server, shared by the SPICE test
//! targets: `crates/spice_client/tests/login.rs` and `cli_interface`'s
//! `spice_e2e_tests` (both pull this file in with a `#[path]` mod).
//!
//! Diskless QEMU — its own boot text is picture enough. Dropping the
//! `Server` kills the child, so no QEMU survives a failed test.

use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// The password QEMU's `secret` object `pw` holds. Allowed because the
/// two targets that share this file use different halves of it.
#[allow(dead_code)]
pub const SECRET: &str = "hunter2";

/// A diskless QEMU with a SPICE server: the plain port, the TLS port, and
/// a temp dir with QEMU's output and, with `tls`, the certificates. Dropping
/// kills the child, so no QEMU survives a failed test.
pub struct Server {
    child: Child,
    pub port: u16,
    pub tls_port: u16,
    pub dir: TempDir,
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
    pub fn start(options: &str, tls: bool) -> Server {
        let listeners = [
            TcpListener::bind("127.0.0.1:0").expect("bind a free port"),
            TcpListener::bind("127.0.0.1:0").expect("bind a free port"),
        ];
        let mut ports = Vec::new();
        for listener in &listeners {
            ports.push(listener.local_addr().expect("local addr").port());
        }
        drop(listeners);
        Self::boot(ports[0], ports[1], options, tls)
    }

    /// Like [`Server::start`], but on a GIVEN plain port — row S8 needs
    /// the same port twice, once for the server that dies and once for
    /// the server that returns. Allowed because the `login` target does
    /// not use it.
    #[allow(dead_code)]
    pub fn start_on(port: u16, options: &str) -> Server {
        Self::boot(port, 0, options, false)
    }

    /// The shared boot: the temp dir, the certificates, QEMU and the wait.
    fn boot(port: u16, tls_port: u16, options: &str, tls: bool) -> Server {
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
        let child = Command::new("qemu-system-x86_64")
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
        // Built before the wait: its Drop kills QEMU when the wait fails.
        let mut server = Server {
            child,
            port,
            tls_port,
            dir,
        };
        wait_ready(&mut server.child, port, &log_path);
        server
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