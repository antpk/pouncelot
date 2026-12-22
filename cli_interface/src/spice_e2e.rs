//! End-to-end SPICE tests against a throwaway local QEMU (story 10,
//! task 4): rows S1, S3b, S5, S8, S10 and switching away while
//! connecting — through the real capture path: `create_capture_for_feed`
//! → `VideoCapture` → `capture_and_split_planes`, the same calls the
//! capture thread makes.
//!
//! The QEMU is the one `spice_client/tests/login.rs` uses
//! (`support/server.rs`, pulled in with a `#[path]` mod); the config is
//! written as YAML and parsed through device_manager's loader with
//! `spice_start`'s `spice_config`, and the feed starts with its `start` —
//! the same path the app takes. Every test boots a local QEMU or a
//! silent listener, so every one is `#[ignore]`d; each has a 20 s
//! deadline. No test saves or loads a password — the store is the user's
//! own; S4 (wrong password) stays covered by `login.rs` and the error
//! table.

#[cfg(test)]
#[path = "../../spice_client/tests/support/server.rs"]
mod server;

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    use core_pipeline::{CaptureOutcome, VideoCapture};
    use windowing::NetworkFeedStatus;

    use crate::driver_feed::{DriverFeedAction, REASON_CONNECTION_LOST};
    use crate::spice_start::tests::{spice_config, start, wait_end_of_stream};

    use super::server::Server;

    /// How long a test waits for a frame before failing.
    const FRAME_DEADLINE: Duration = Duration::from_secs(20);
    /// Poll interval of the frame loop.
    const FRAME_POLL: Duration = Duration::from_millis(20);

    /// Poll the same call the capture loop makes until a frame arrives:
    /// width, height, the luma and the chroma planes. At most 20 s.
    fn wait_frame(capture: &mut VideoCapture, what: &str) -> (u32, u32, Vec<u8>, Vec<u8>) {
        let deadline = Instant::now() + FRAME_DEADLINE;
        loop {
            match core_pipeline::capture_and_split_planes(capture) {
                Ok(CaptureOutcome::Frame(width, height, y_plane, uv_plane)) => {
                    return (width, height, y_plane, uv_plane);
                }
                Ok(CaptureOutcome::NoFrameYet) => {}
                Ok(CaptureOutcome::EndOfStream) => {
                    panic!("the session ended before a frame arrived: {what}");
                }
                Err(e) => panic!("capture failed: {e}"),
            }
            assert!(
                Instant::now() < deadline,
                "no frame within 20 s: {what}"
            );
            std::thread::sleep(FRAME_POLL);
        }
    }

    /// Row S1: a plain server without a password streams a real picture:
    /// the frame's luma plane is not one single value, the display
    /// channel is open and no error was recorded.
    #[test]
    #[ignore = "starts a local QEMU"]
    fn s1_a_plain_server_streams_a_picture() {
        let server = Server::start("disable-ticketing=on", false);
        let config = spice_config(&format!(
            "    spice:\n      host: 127.0.0.1\n      port: {}\n      login: none\n",
            server.port
        ));
        let mut started = start(&config);
        let handle = started
            .driver_error
            .expect("the handle was taken at start");
        // SPICE frames are RGBA. The first one may still be blank: wait for
        // one whose pixels differ.
        let deadline = Instant::now() + FRAME_DEADLINE;
        loop {
            let (width, height, rgba, _) = wait_frame(&mut started.capture, "S1");
            assert_eq!(rgba.len(), (width * height * 4) as usize, "{width}x{height}");
            if rgba.chunks_exact(4).any(|pixel| pixel != &rgba[..4]) {
                break;
            }
            assert!(Instant::now() < deadline, "only blank pictures arrived");
        }
        assert!(handle.is_connected(), "the display channel must be open");
        assert_eq!(
            handle.last_error_text(),
            None,
            "a live session recorded an error"
        );
    }

    /// Row S1 over TLS: the TLS port with the server's own CA file
    /// streams a frame.
    #[test]
    #[ignore = "starts a local QEMU"]
    fn s1_tls_the_tls_port_streams() {
        let server = Server::start("disable-ticketing=on", true);
        let ca = server.dir.path().join("ca-cert.pem");
        let config = spice_config(&format!(
            "    spice:\n      host: 127.0.0.1\n      tls_port: {}\n      ca_file: {}\n      login: none\n",
            server.tls_port,
            ca.display()
        ));
        let mut started = start(&config);
        wait_frame(&mut started.capture, "S1 over TLS");
    }

    /// Row S5: an untrusted certificate parks with the certificate
    /// status — another CA, and the right CA under a name the
    /// certificate does not carry (it is for 127.0.0.1 only).
    #[test]
    #[ignore = "starts a local QEMU"]
    fn s5_an_untrusted_certificate_parks() {
        let server = Server::start("disable-ticketing=on", true);
        let other_ca = server.dir.path().join("other-ca.pem");

        // The server's second, unrelated CA is not trusted.
        let config = spice_config(&format!(
            "    spice:\n      host: 127.0.0.1\n      tls_port: {}\n      ca_file: {}\n      login: none\n",
            server.tls_port,
            other_ca.display()
        ));
        let mut started = start(&config);
        wait_end_of_stream(&mut started.capture, "S5 with another CA");
        let action = started
            .driver_error
            .as_ref()
            .expect("the handle was taken at start")
            .session_end_action();
        assert_eq!(
            action,
            DriverFeedAction::Park(NetworkFeedStatus::CertificateNotTrusted),
            "another CA must park: {action:?}"
        );

        // The right CA, but the host is "localhost": the certificate is
        // for 127.0.0.1 only, so the name does not match it.
        let ca = server.dir.path().join("ca-cert.pem");
        let config = spice_config(&format!(
            "    spice:\n      host: localhost\n      tls_port: {}\n      ca_file: {}\n      login: none\n",
            server.tls_port,
            ca.display()
        ));
        let mut started = start(&config);
        wait_end_of_stream(&mut started.capture, "S5 with the wrong name");
        let action = started
            .driver_error
            .as_ref()
            .expect("the handle was taken at start")
            .session_end_action();
        assert_eq!(
            action,
            DriverFeedAction::Park(NetworkFeedStatus::CertificateNotTrusted),
            "a name the certificate does not carry must park: {action:?}"
        );
    }

    /// Row S3b: a server that wants a password, met with a `none` login
    /// and no stored password, parks with the password status. The store
    /// is never touched — a `none` login never reads it.
    #[test]
    #[ignore = "starts a local QEMU"]
    fn s3b_a_password_server_parks_without_one() {
        let server = Server::start("password-secret=pw", false);
        let config = spice_config(&format!(
            "    spice:\n      host: 127.0.0.1\n      port: {}\n      login: none\n",
            server.port
        ));
        let mut started = start(&config);
        wait_end_of_stream(
            &mut started.capture,
            "S3b against a server that wants a password",
        );
        let action = started
            .driver_error
            .as_ref()
            .expect("the handle was taken at start")
            .session_end_action();
        assert_eq!(
            action,
            DriverFeedAction::Park(NetworkFeedStatus::PasswordNeeded),
            "a demanded password must park: {action:?}"
        );
    }

    /// Row S10: a server that forces TLS channels, met with only the
    /// plain port, parks with the encryption status. QEMU refuses a
    /// tls-channel without a TLS port, so the server has one — the
    /// config carries only the plain port, like `login.rs`'s
    /// `encryption_required` test.
    #[test]
    #[ignore = "starts a local QEMU"]
    fn s10_a_server_that_demands_encryption_parks() {
        let server = Server::start("tls-channel=display,disable-ticketing=on", true);
        let config = spice_config(&format!(
            "    spice:\n      host: 127.0.0.1\n      port: {}\n      login: none\n",
            server.port
        ));
        let mut started = start(&config);
        wait_end_of_stream(
            &mut started.capture,
            "S10 against a server that demands encryption",
        );
        let action = started
            .driver_error
            .as_ref()
            .expect("the handle was taken at start")
            .session_end_action();
        assert_eq!(
            action,
            DriverFeedAction::Park(NetworkFeedStatus::EncryptionRequired),
            "a demanded encryption must park: {action:?}"
        );
    }

    /// Row S8: a server that dies and returns. A frame arrives, the
    /// server is killed (dropping it kills the child), the session ends
    /// with a lost connection — a retry, never a park — and a new server
    /// on the same port streams again.
    #[test]
    #[ignore = "starts a local QEMU"]
    fn s8_a_server_that_dies_and_returns() {
        let server = Server::start("disable-ticketing=on", false);
        let port = server.port;
        let config = spice_config(&format!(
            "    spice:\n      host: 127.0.0.1\n      port: {port}\n      login: none\n"
        ));
        let mut started = start(&config);
        wait_frame(&mut started.capture, "S8 before the kill");

        // The kill: dropping the server kills QEMU and waits for it.
        drop(server);
        wait_end_of_stream(&mut started.capture, "S8 after the kill");
        let action = started
            .driver_error
            .as_ref()
            .expect("the handle was taken at start")
            .session_end_action();
        assert_eq!(
            action,
            DriverFeedAction::Retry(NetworkFeedStatus::StreamFailed {
                reason: REASON_CONNECTION_LOST.to_string()
            }),
            "a server that died is a connection lost: {action:?}"
        );

        // A new server on the same port: the same start() streams again.
        let _server = Server::start_on(port, "disable-ticketing=on");
        let mut started = start(&config);
        wait_frame(&mut started.capture, "S8 after the restart");
    }

    /// Row S11: QEMU drops its first viewer when a second one connects.
    /// Three such losses soon after a picture park the source.
    #[test]
    #[ignore = "starts a local QEMU"]
    fn s11_another_viewer_takes_the_screen_three_times() {
        let server = Server::start("disable-ticketing=on", false);
        let config = spice_config(&format!(
            "    spice:\n      host: 127.0.0.1\n      port: {}\n      login: none\n",
            server.port
        ));
        let mut session = crate::spice_session::SpiceSession::default();
        for loss in 1..=3 {
            let mut ours = start(&config);
            wait_frame(&mut ours.capture, "S11, our session");
            session.frame(Instant::now());
            let mut other = start(&config);
            wait_frame(&mut other.capture, "S11, the other viewer");
            wait_end_of_stream(&mut ours.capture, "S11, our session after the other one");
            let end = ours.driver_error.expect("the handle was taken at start").session_end_action();
            let action = session.ended(Instant::now(), end);
            assert_eq!(action.parks(), loss == 3, "loss {loss}: {action:?}");
            if loss == 3 {
                assert_eq!(action, DriverFeedAction::Park(NetworkFeedStatus::ScreenBusy));
            }
        }
    }

    /// Switching away while connecting: a TCP listener that accepts and
    /// never answers (the kernel completes the connections into the
    /// backlog; nothing ever reads or replies), so the session hangs in
    /// the SPICE handshake. Dropping the capture returns at once — the
    /// provider's drop only queues the teardown on the spice-glib
    /// thread (INV-1).
    #[test]
    #[ignore = "e2e: a session against a silent local listener"]
    fn switch_away_dropping_a_connecting_capture_returns_at_once() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        let config = spice_config(&format!(
            "    spice:\n      host: 127.0.0.1\n      port: {port}\n      login: none\n"
        ));
        let started = start(&config);
        // Let the session reach the handshake, so the drop happens
        // against a live, unanswered connection.
        std::thread::sleep(Duration::from_millis(300));
        let handle = started.driver_error.as_ref().expect("the handle was taken at start");
        assert_eq!(handle.last_error_text(), None, "the session must still be connecting");
        let begin = Instant::now();
        drop(started.capture);
        let elapsed = begin.elapsed();
        assert!(
            elapsed < Duration::from_secs(1),
            "dropping a connecting capture took {elapsed:?}"
        );
        drop(listener);
    }
}