//! Incus API -> local socket bridge: every accepted connection becomes one
//! SPICE channel websocket.
use anyhow::{anyhow, Context, Result};
use futures_util::{SinkExt, StreamExt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use std::{fs::File, io::BufReader, sync::Arc};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

#[derive(Debug)]
struct Pinned(CertificateDer<'static>, Arc<rustls::crypto::CryptoProvider>);
impl ServerCertVerifier for Pinned {
    fn verify_server_cert(&self, e: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        if *e == self.0 { Ok(ServerCertVerified::assertion()) } else { Err(rustls::Error::General("server certificate is not the pinned one".into())) }
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.1.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.1.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { self.1.signature_verification_algorithms.supported_schemes() }
}

fn tls(remote: &str) -> Result<ClientConfig> {
    let dir = format!("{}/.config/incus", std::env::var("HOME")?);
    let certs = |p: String| -> Result<Vec<CertificateDer<'static>>> {
        Ok(rustls_pemfile::certs(&mut BufReader::new(File::open(&p).context(p)?)).collect::<Result<_, _>>()?)
    };
    let server = certs(format!("{dir}/servercerts/{remote}.crt"))?.remove(0);
    let key = rustls_pemfile::private_key(&mut BufReader::new(File::open(format!("{dir}/client.key"))?))?.ok_or_else(|| anyhow!("no key"))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions()?
        .dangerous().with_custom_certificate_verifier(Arc::new(Pinned(server, provider)))
        .with_client_auth_cert(certs(format!("{dir}/client.crt"))?, key)?)
}

#[derive(Clone)]
pub struct Incus { host: String, tls: Arc<ClientConfig>, op: String, secret: String, control: String }

impl Incus {
    pub async fn open(host: &str, remote: &str, vm: &str) -> Result<Self> {
        let cfg = tls(remote)?;
        let http = reqwest::Client::builder().tls_backend_preconfigured(cfg.clone()).no_proxy().build()?;
        let r: serde_json::Value = serde_json::from_slice(&http.post(format!("https://{host}/1.0/instances/{vm}/console"))
            .body(r#"{"type":"vga","width":0,"height":0}"#).send().await?.bytes().await?)?;
        let m = &r["metadata"];
        let f = |k: &str| m["metadata"]["fds"][k].as_str().map(str::to_owned).ok_or_else(|| anyhow!("no fd {k}: {} {}", r["error"], r["error_code"]));
        Ok(Self { host: host.into(), tls: Arc::new(cfg), op: m["id"].as_str().unwrap_or_default().into(), secret: f("0")?, control: f("control")? })
    }
    async fn ws(&self, secret: &str) -> Result<tokio_tungstenite::WebSocketStream<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>> {
        let tcp = tokio::net::TcpStream::connect(&self.host).await?;
        tcp.set_nodelay(true)?;
        let name = ServerName::try_from(self.host.split(':').next().unwrap().to_owned())?;
        let s = tokio_rustls::TlsConnector::from(self.tls.clone()).connect(name, tcp).await?;
        let req = format!("wss://{}/1.0/operations/{}/websocket?secret={}", self.host, self.op, secret).into_client_request()?;
        Ok(tokio_tungstenite::client_async(req, s).await?.0)
    }
    /// Must stay open for as long as the console is in use.
    pub async fn hold_control(&self) -> Result<()> {
        let mut c = self.ws(&self.control).await?;
        tokio::spawn(async move { while let Some(Ok(_)) = c.next().await {} eprintln!("[bridge] control closed"); });
        Ok(())
    }
    pub async fn pump<S: AsyncRead + AsyncWrite + Send + 'static>(self, sock: S) {
        let ws = match self.ws(&self.secret).await { Ok(w) => w, Err(e) => { eprintln!("[bridge] channel failed: {e:#}"); return } };
        eprintln!("[bridge] channel open");
        let (mut tx, mut rx) = ws.split();
        let (mut r, mut w) = tokio::io::split(sock);
        let up = async { let mut b = vec![0u8; 65536]; loop { match r.read(&mut b).await { Ok(n) if n > 0 => if tx.send(Message::binary(b[..n].to_vec())).await.is_err() { break }, _ => break } } };
        let down = async { while let Some(Ok(m)) = rx.next().await { match m { Message::Binary(d) => if w.write_all(&d).await.is_err() { break }, Message::Close(_) => break, _ => {} } } };
        tokio::select! { _ = up => {}, _ = down => {} }
        eprintln!("[bridge] channel closed");
    }
}
