//! The instance list through the fake Incus server (story 1b).

mod fake_incus;

use std::sync::Arc;

use rustls::pki_types::pem::PemObject;

use fake_incus::{FakeIncus, FakeVm};
use incus_client::files::{read_remotes, Access};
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
