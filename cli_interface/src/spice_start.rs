//! Start-path tests for SPICE sources (story 10, tasks 2b-2 and
//! 2b-3): rows S2, S3a, S6 and S7 — against local TCP listeners or
//! with no server at all, through the real capture path:
//! `create_capture_for_feed` → `VideoCapture` →
//! `capture_and_split_planes` — the same calls the capture thread
//! makes. The last test also drives a real session loss through the
//! 2b-3 state machine.
//!
//! The config is written as YAML and parsed through device_manager's
//! loader (like vnc_e2e), so the tests also cover the parse-and-validate
//! path the app takes at startup. Each test has a 10 s deadline: the
//! drivers fail fast against local listeners, so anything past a couple
//! of seconds is a hang.

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use core_pipeline::CaptureOutcome;
    use remote_input::InputRegistry;

    use crate::driver_feed::{
        DriverErrorHandle, DriverFeedAction, REASON_PROTOCOL,
    };
    use windowing::NetworkFeedStatus;

    /// How long a test waits for the session's end before failing.
    const DEADLINE: Duration = Duration::from_secs(10);
    /// Poll interval of the end-of-stream loop.
    const POLL: Duration = Duration::from_millis(20);

    /// A config with one `spice:` source, parsed from YAML through
    /// device_manager's loader — the same path the app takes at startup,
    /// so the tests also cover parse-and-validate. `yaml_spice` is the
    /// indented `spice:` block, e.g.
    /// `"    spice:\n      host: 127.0.0.1\n      port: 5930\n"`.
    pub(crate) fn spice_config(yaml_spice: &str) -> device_manager::AppConfig {
        let yaml = format!("devices:\n  - name: Fake SPICE\n{yaml_spice}\n");
        let config_file = tempfile::NamedTempFile::new().expect("temp config file");
        std::fs::write(config_file.path(), &yaml).expect("write temp config");
        let config = device_manager::load_config(
            config_file.path().to_str().expect("temp config path is utf-8"),
        )
        .expect("the YAML config must load and validate");
        assert_eq!(config.devices.len(), 1, "the YAML holds exactly one device");
        config
    }

    /// What starting a feed through the real capture path produced: the
    /// capture, the error handle and the three gate flags the capture
    /// loop reads.
    pub(crate) struct Started {
        pub(crate) capture: core_pipeline::VideoCapture,
        pub(crate) driver_error: Option<DriverErrorHandle>,
        pub(crate) park_reconnect: bool,
        pub(crate) session_live: bool,
        /// The registry `start` created — a test reads the slot's
        /// generation from it (story 10.5 task 5b).
        pub(crate) registry: InputRegistry,
    }

    /// Start feed 0 of `config` through `create_capture_for_feed` — the
    /// same call the capture thread makes. A None proxy is the
    /// poison-free "no window" case: publishing is a no-op.
    pub(crate) fn start(config: &device_manager::AppConfig) -> Started {
        let proxy = Arc::new(Mutex::new(None));
        let (status_tx, _status_rx) = crossbeam::channel::unbounded();
        let mut network_feed = None;
        let mut driver_error = None;
        let app_overrides = HashMap::new();
        let mut park_reconnect = false;
        let mut session_live = false;
        let input_registry = InputRegistry::new();
        let crate::ClaimedCapture { capture, claim } = crate::create_capture_for_feed(
            config,
            0,
            &mut network_feed,
            &input_registry,
            &mut driver_error,
            &status_tx,
            &proxy,
            &app_overrides,
            &mut park_reconnect,
            &mut session_live,
            #[cfg(feature = "telemetry")]
            Arc::new(Mutex::new(core_pipeline::telemetry::LatencyLogger::new())),
        )
        .expect("the feed switch itself must succeed");
        assert!(claim.is_none(), "a network feed never takes a device claim");
        assert!(
            network_feed.is_none(),
            "a SPICE feed must not start a GameStream session"
        );
        Started {
            capture,
            driver_error,
            park_reconnect,
            session_live,
            registry: input_registry,
        }
    }

    /// Poll the same call the capture loop makes until the session ends:
    /// the driver reports a failure asynchronously, so the stream ends
    /// with `EndOfStream` — within the deadline.
    pub(crate) fn wait_end_of_stream(
        capture: &mut core_pipeline::VideoCapture,
        what: &str,
    ) {
        let deadline = Instant::now() + DEADLINE;
        loop {
            match core_pipeline::capture_and_split_planes(capture) {
                Ok(CaptureOutcome::EndOfStream) => return,
                Ok(CaptureOutcome::Frame(..)) | Ok(CaptureOutcome::NoFrameYet) => {}
                Err(e) => panic!("capture failed: {e}"),
            }
            assert!(
                Instant::now() < deadline,
                "the session never ended: {what}"
            );
            std::thread::sleep(POLL);
        }
    }

    /// Row S2: a closed local port ends the stream, and the handle's
    /// action is a retry — the host may come back.
    #[test]
    fn s2_closed_port_ends_the_stream_with_a_retry() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        let config = spice_config(&format!(
            "    spice:\n      host: 127.0.0.1\n      port: {port}\n      login: none\n"
        ));
        let mut started = start(&config);
        // The provider starts asynchronously: the failure arrives as
        // EndOfStream, and the handle was taken at start (plan Change
        // Log C1).
        assert!(
            started.driver_error.is_some(),
            "the error handle must be taken at start"
        );
        wait_end_of_stream(&mut started.capture, "a closed port must end the session");
        let action = started
            .driver_error
            .expect("the handle was taken at start")
            .session_end_action();
        assert_eq!(
            action,
            DriverFeedAction::Retry(NetworkFeedStatus::HostUnreachable),
            "a closed port is a host that may come back: {action:?}"
        );
    }

    /// Row S7: a listener that is not a SPICE server — it answers every
    /// connection with an HTTP error and closes — ends the session with
    /// a retry. A Park would be wrong: the glitch may pass.
    #[test]
    fn s7_a_non_spice_listener_retries() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        // Answer every connection with an HTTP error, then close it.
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = match stream {
                    Ok(stream) => stream,
                    Err(_) => return,
                };
                let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
                let _ = stream.flush();
            }
        });
        let config = spice_config(&format!(
            "    spice:\n      host: 127.0.0.1\n      port: {port}\n      login: none\n"
        ));
        let mut started = start(&config);
        wait_end_of_stream(&mut started.capture, "a non-SPICE listener must end the session");
        let action = started
            .driver_error
            .expect("the handle was taken at start")
            .session_end_action();
        match action {
            DriverFeedAction::Retry(NetworkFeedStatus::StreamFailed { reason }) => {
                assert_eq!(reason, REASON_PROTOCOL)
            }
            other => panic!("a non-SPICE listener must retry, not park: {other:?}"),
        }
    }

    /// Row S3a: a `password` login on a source with no id — no password
    /// can ever be stored under it — parks with the clear status and
    /// installs no live session. The capture is the idle fallback.
    #[test]
    fn s3a_password_login_without_an_id_parks() {
        let config = spice_config(
            "    spice:\n      host: 127.0.0.1\n      port: 5930\n      login: password\n",
        );
        let mut started = start(&config);
        assert!(
            started.park_reconnect,
            "a missing password parks the auto-reconnect right away"
        );
        assert!(
            !started.session_live,
            "a failed start installs no live session"
        );
        assert!(
            started.driver_error.is_none(),
            "a credential failure starts no provider: no handle"
        );
        // The idle fallback stays silent: no frames, no end of stream.
        let deadline = Instant::now() + Duration::from_millis(200);
        while Instant::now() < deadline {
            match core_pipeline::capture_and_split_planes(&mut started.capture) {
                Ok(CaptureOutcome::NoFrameYet) => {}
                Ok(other) => panic!("an idle capture must not produce {other:?}"),
                Err(e) => panic!("capture failed: {e}"),
            }
            std::thread::sleep(POLL);
        }
    }

    /// Row S6: a `ca_file` that does not exist — the target check fails
    /// before any connection — parks with the certificate status.
    #[test]
    fn s6_missing_ca_file_parks_with_the_certificate_status() {
        let dir = tempfile::tempdir().expect("temp dir");
        let ca_file = dir.path().join("missing-ca.pem");
        assert!(!ca_file.exists(), "the CA file must not exist");
        let config = spice_config(&format!(
            "    spice:\n      host: 127.0.0.1\n      tls_port: 5940\n      ca_file: {}\n      login: none\n",
            ca_file.display()
        ));
        let mut started = start(&config);
        wait_end_of_stream(&mut started.capture, "a missing CA file must end the session");
        let action = started
            .driver_error
            .expect("the handle was taken at start")
            .session_end_action();
        assert_eq!(
            action,
            DriverFeedAction::Park(NetworkFeedStatus::CertificateNotTrusted),
            "a missing CA file never becomes trusted by retrying: {action:?}"
        );
    }

    /// Story 10.5 task 5b (row I2): starting a SPICE feed with KVM on
    /// claims the source's input slot — the slot's connection number moves
    /// on; with KVM off or no kvm block the session stays view-only and
    /// the number does not. The port is closed, so the session fails
    /// asynchronously — the claim itself happens synchronously at start.
    #[test]
    fn the_kvm_block_decides_whether_start_claims_the_input_slot() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        // (what, device-level `kvm:` block, is the slot claimed?)
        let cases = [
            ("kvm on", "    kvm:\n      enabled: true\n", true),
            ("kvm off", "    kvm:\n      enabled: false\n", false),
            ("no kvm block", "", false),
        ];
        for (what, kvm_yaml, claims) in cases {
            let config = spice_config(&format!(
                "    spice:\n      host: 127.0.0.1\n      port: {port}\n      login: none\n{kvm_yaml}"
            ));
            // Both sides of a source compute the key through
            // `input_slot_key` — the test uses the same function.
            let key = config.devices[0]
                .input_slot_key()
                .expect("a SPICE source always has a slot key");
            let mut started = start(&config);
            wait_end_of_stream(&mut started.capture, "a closed port must end the session");
            let gen = started.registry.slot_for(&key).current_gen();
            assert_eq!(
                gen,
                u64::from(claims),
                "{what}: the slot's generation is {gen} — claim expected: {claims}"
            );
        }
    }

    /// A listener that accepts and closes at once, three times through the
    /// real capture path: a server that only just starts up is retried, and
    /// never parked as "another viewer" (S11).
    #[test]
    fn a_server_that_closes_at_once_never_parks() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        // Accept every connection and close it right away.
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stream.is_err() {
                    return;
                }
            }
        });
        let config = spice_config(&format!(
            "    spice:\n      host: 127.0.0.1\n      port: {port}\n      login: none\n"
        ));
        let mut spice_session = crate::spice_session::SpiceSession::default();
        for attempt in 1..=3 {
            let mut started = start(&config);
            wait_end_of_stream(
                &mut started.capture,
                "a listener that closes must end the session",
            );
            let action = started
                .driver_error
                .expect("the handle was taken at start")
                .session_end_action();
            match &action {
                DriverFeedAction::Retry(NetworkFeedStatus::StreamFailed { reason }) => {
                    assert_eq!(reason, REASON_PROTOCOL)
                }
                other => panic!("a frameless loss must retry, not park: {other:?}"),
            }
            // The state machine passes a frameless loss through
            // unchanged — it never counts and never parks (S11).
            assert_eq!(
                spice_session.ended(Instant::now(), action.clone()),
                action,
                "loss {attempt} before a first frame must pass through unchanged"
            );
        }
    }
}