//! The instance list through the fake Incus server (stories 1b and
//! 1c): the raw request, and [`incus_client::api::Server`] over it.

mod fake_incus;

use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::pem::PemObject;

use fake_incus::{FakeIncus, FakeVm};
use incus_client::api::{list_all, ApiError, Server, Vm, VmState};
use incus_client::files::{read_remotes, Access, Remote};
use incus_client::tls::client_config;

/// A client that trusts the fake server's certificate but sends no
/// client certificate.
fn client_without_a_certificate(fake: &FakeIncus) -> reqwest::blocking::Client {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let pem = std::fs::read(fake.dir.path().join("servercerts").join("fake.crt"))
        .expect("read the fake server certificate");
    let mut roots = rustls::RootCertStore::empty();
    let certs: Vec<_> =
        rustls::pki_types::CertificateDer::pem_slice_iter(&pem)
            .collect::<Result<_, _>>()
            .expect("certificate parses");
    roots.add_parsable_certificates(certs);
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    reqwest::blocking::Client::builder()
        .tls_backend_preconfigured(config)
        .no_proxy()
        .build()
        .expect("client")
}

fn vm(name: &str, status_code: u16) -> FakeVm {
    FakeVm {
        name: name.to_owned(),
        project: "default".to_owned(),
        kind: "virtual-machine".to_owned(),
        status_code,
    }
}

fn list_url(fake: &FakeIncus) -> String {
    format!("https://127.0.0.1:{}/1.0/instances?recursion=1&all-projects=true", fake.port)
}

#[test]
fn the_fake_remote_is_usable_and_lists_the_vms() {
    let fake = FakeIncus::start();
    fake.set_vms(vec![vm("web", 103), vm("db", 102)]);
    let remotes = read_remotes(fake.dir.path()).expect("read remotes");
    assert_eq!(remotes.len(), 1);
    assert_eq!(remotes[0].name, "fake");
    let url = match &remotes[0].access {
        Access::Usable { url } => url.clone(),
        _ => panic!("the fake remote should be usable"),
    };
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    assert_eq!(url.port(), Some(fake.port));
    let config = client_config(fake.dir.path(), "fake").expect("client config");
    let client = reqwest::blocking::Client::builder()
        .tls_backend_preconfigured(config)
        .no_proxy()
        .build()
        .expect("client");
    let response = client.get(list_url(&fake)).send().expect("request");
    assert_eq!(response.status(), 200);
    let text = response.text().expect("body text");
    let body: serde_json::Value = serde_json::from_str(&text).expect("json body");
    assert_eq!(body["type"], "sync");
    assert_eq!(body["status"], "Success");
    let names: Vec<&str> = body["metadata"]
        .as_array()
        .expect("metadata list")
        .iter()
        .map(|vm| vm["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, ["web", "db"]);
    assert_eq!(
        fake.requests(),
        vec![("GET".to_owned(), "/1.0/instances?recursion=1&all-projects=true".to_owned())]
    );
}

#[test]
fn a_client_without_a_certificate_gets_an_error() {
    let fake = FakeIncus::start();
    let client = client_without_a_certificate(&fake);
    let result = client.get(list_url(&fake)).send();
    assert!(result.is_err());
    // The handshake never got far enough for a request to be recorded.
    assert!(fake.requests().is_empty());
}

/// Starts a fake server on its own thread: its runtime cannot block
/// while the test thread is already driving one.
fn start_fake() -> FakeIncus {
    std::thread::scope(|scope| {
        scope
            .spawn(FakeIncus::start)
            .join()
            .expect("the fake server starts")
    })
}

/// A [`Server`] for the fake server, built from the config folder the
/// fake server wrote, like the app builds one from `read_remotes`.
fn server_for(fake: &FakeIncus) -> Server {
    let remote = Remote {
        name: "fake".to_owned(),
        project: "default".to_owned(),
        access: Access::Usable {
            url: url::Url::parse(&format!("https://127.0.0.1:{}", fake.port))
                .expect("address parses"),
        },
    };
    Server::new(fake.dir.path(), &remote).expect("server builds")
}

fn fake_vm(name: &str, project: &str, kind: &str, status_code: u16) -> FakeVm {
    FakeVm {
        name: name.to_owned(),
        project: project.to_owned(),
        kind: kind.to_owned(),
        status_code,
    }
}

#[tokio::test]
async fn the_list_sorts_by_name_and_project_and_leaves_containers_out() {
    let fake = start_fake();
    fake.set_vms(vec![
        fake_vm("zeta", "second", "virtual-machine", 102),
        fake_vm("alpha", "second", "virtual-machine", 103),
        fake_vm("beta", "default", "virtual-machine", 110),
        fake_vm("docker", "default", "container", 103),
        fake_vm("odd", "", "virtual-machine", 900),
    ]);
    let vms = server_for(&fake).list_vms().await.expect("the list");
    let shown: Vec<(&str, &str, VmState)> = vms
        .iter()
        .map(|vm| (vm.name.as_str(), vm.project.as_str(), vm.state))
        .collect();
    assert_eq!(
        shown,
        [
            ("alpha", "second", VmState::Running),
            ("beta", "default", VmState::Paused),
            ("odd", "default", VmState::Other),
            ("zeta", "second", VmState::Stopped),
        ]
    );
    assert_eq!(
        fake.requests(),
        vec![(
            "GET".to_owned(),
            "/1.0/instances?recursion=1&all-projects=true".to_owned()
        )]
    );
}

#[tokio::test]
async fn http_status_becomes_the_right_error() {
    let fake = start_fake();
    let cases = [
        (401u16, ApiError::Refused),
        (403, ApiError::Refused),
        (404, ApiError::NotFound),
        (500, ApiError::Protocol),
        (200, ApiError::Protocol), // a 200 whose body is not JSON
    ];
    for (status, expected) in cases {
        fake.set_reply(Some((status, "not json at all".to_owned())));
        let err = server_for(&fake)
            .list_vms()
            .await
            .expect_err("a failing answer");
        assert_eq!(err, expected, "status {status}");
    }
}

#[tokio::test]
async fn a_silent_server_times_out_as_unreachable() {
    let fake = start_fake();
    fake.set_silent(true);
    let server = server_for(&fake).with_limit(Duration::from_millis(200));
    let started = Instant::now();
    let err = server.list_vms().await.expect_err("a silent server");
    assert_eq!(err, ApiError::Unreachable);
    assert!(started.elapsed() < Duration::from_secs(2), "took {:?}", started.elapsed());
}

#[tokio::test]
async fn nothing_listening_is_unreachable() {
    let fake = start_fake();
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("address").port()
    }; // dropped: nothing listens on that port now
    let remote = Remote {
        name: "fake".to_owned(),
        project: "default".to_owned(),
        access: Access::Usable {
            url: url::Url::parse(&format!("https://127.0.0.1:{port}")).expect("address parses"),
        },
    };
    let server = Server::new(fake.dir.path(), &remote).expect("server builds");
    let err = server.list_vms().await.expect_err("a dead port");
    assert_eq!(err, ApiError::Unreachable);
}

#[tokio::test]
async fn a_changed_server_certificate_is_the_certificate_error() {
    let fake = start_fake();
    let other = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()])
        .expect("another certificate");
    std::fs::write(
        fake.dir.path().join("servercerts").join("fake.crt"),
        other.cert.pem(),
    )
    .expect("write the new pin");
    let err = server_for(&fake)
        .list_vms()
        .await
        .expect_err("a changed certificate");
    assert_eq!(err, ApiError::Certificate);
}

#[tokio::test]
async fn server_text_never_reaches_an_error() {
    let fake = start_fake();
    let cases = [
        (403u16, ApiError::Refused),
        (500, ApiError::Protocol),
        (200, ApiError::Protocol),
    ];
    for (status, expected) in cases {
        fake.set_reply(Some((
            status,
            r#"{"error":"SECRET-TEXT, SECRET-TEXT"}"#.to_owned(),
        )));
        let err = server_for(&fake)
            .list_vms()
            .await
            .expect_err("a server answer");
        assert_eq!(err, expected, "status {status}");
        for text in [err.to_string(), format!("{err:?}")] {
            assert!(!text.contains("SECRET-TEXT"), "the error leaks server text: {text}");
        }
    }
}

#[test]
fn list_all_reports_every_remote_with_its_own_outcome() {
    let fake = FakeIncus::start();
    fake.set_vms(vec![vm("web", 103)]);
    // A port nothing listens on: bound and dropped at once.
    let dead_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("address").port()
    };
    // Two more remotes; the names sort after "fake", so the order is fixed.
    let config = fake.dir.path().join("config.yml");
    let mut text = std::fs::read_to_string(&config).expect("read the config");
    text.push_str(&format!(
        "  zeta-dead:\n    addr: https://127.0.0.1:{dead_port}\n    protocol: incus\n    auth_type: tls\n  zeta-oidc:\n    addr: https://127.0.0.1:{port}\n    protocol: incus\n    auth_type: oidc\n",
        port = fake.port
    ));
    std::fs::write(&config, text).expect("write the config");
    // The pin keeps the dead remote's client config off the system's certificates.
    std::fs::write(
        fake.dir.path().join("servercerts").join("zeta-dead.crt"),
        std::fs::read(fake.dir.path().join("servercerts").join("fake.crt")).expect("read the pin"),
    )
    .expect("write the pin");
    let listed = list_all(fake.dir.path()).expect("the list");
    assert_eq!(listed.len(), 3);
    assert_eq!(listed[0].0.name, "fake");
    assert_eq!(
        listed[0].1,
        Some(Ok(vec![Vm {
            name: "web".to_owned(),
            project: "default".to_owned(),
            state: VmState::Running,
        }]))
    );
    assert_eq!(listed[1].0.name, "zeta-dead");
    assert_eq!(listed[1].1, Some(Err(ApiError::Unreachable)));
    assert_eq!(listed[2].0.name, "zeta-oidc");
    assert_eq!(listed[2].1, None);
}

#[test]
fn list_all_of_an_empty_folder_is_empty() {
    let dir = tempfile::tempdir().expect("temp dir");
    let listed = list_all(dir.path()).expect("the list");
    assert!(listed.is_empty());
}
