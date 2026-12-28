//! Typed access to a GameStream host's `/serverinfo` and `/applist`.

use std::str::FromStr;
use std::time::Duration;

use serde::Deserialize;

use crate::error::Error;
use crate::http::HttpClient;
use crate::identity::ClientIdentity;

/// GameStream's default base (plain HTTP) port.
pub const DEFAULT_HTTP_PORT: u16 = 47989;

/// The default HTTPS port sits this far below the base port (47984).
const HTTPS_PORT_OFFSET: u16 = 5;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// A parsed `/serverinfo` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub hostname: String,
    pub appversion: String,
    pub gfe_version: Option<String>,
    pub uniqueid: Option<String>,
    pub https_port: Option<u16>,
    pub external_port: Option<u16>,
    /// Whether the host reports this client as paired. Over plain HTTP this
    /// is unauthenticated, and Sunshine always reports `false` there.
    pub pair_status: bool,
    /// Id of the running app; `0` means none.
    pub currentgame: Option<u32>,
    pub state: Option<String>,
    /// `ServerCodecModeSupport` bitmask.
    pub codec_mode_support: Option<u32>,
    pub max_luma_pixels_hevc: Option<u64>,
}

/// One entry of a `/applist` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub id: u32,
    pub title: String,
    pub hdr_supported: bool,
}

#[derive(Deserialize)]
struct RawStatus {
    #[serde(rename = "@status_code")]
    code: Option<String>,
    #[serde(rename = "@status_message")]
    message: Option<String>,
}

#[derive(Deserialize)]
struct RawServerInfo {
    hostname: Option<String>,
    appversion: Option<String>,
    #[serde(rename = "GfeVersion")]
    gfe_version: Option<String>,
    uniqueid: Option<String>,
    #[serde(rename = "HttpsPort")]
    https_port: Option<String>,
    #[serde(rename = "ExternalPort")]
    external_port: Option<String>,
    #[serde(rename = "PairStatus")]
    pair_status: Option<String>,
    currentgame: Option<String>,
    state: Option<String>,
    #[serde(rename = "ServerCodecModeSupport")]
    codec_mode_support: Option<String>,
    #[serde(rename = "MaxLumaPixelsHEVC")]
    max_luma_pixels_hevc: Option<String>,
}

#[derive(Deserialize)]
struct RawAppList {
    #[serde(rename = "App", default)]
    apps: Vec<RawApp>,
}

#[derive(Deserialize)]
struct RawApp {
    #[serde(rename = "ID")]
    id: Option<String>,
    #[serde(rename = "AppTitle")]
    title: Option<String>,
    #[serde(rename = "IsHdrSupported")]
    hdr_supported: Option<String>,
}

/// Fail unless the document's root element carries `status_code="200"`.
/// Runs before any field is read, so an error response never yields partial data.
fn check_status(xml: &str) -> Result<(), Error> {
    let status: RawStatus = quick_xml::de::from_str(xml)?;
    let code: i64 = parse_required("status_code", status.code)?;
    if code != 200 {
        return Err(Error::ServerStatus {
            code,
            message: status.message,
        });
    }
    Ok(())
}

fn parse_optional<T>(field: &'static str, value: Option<String>) -> Result<Option<T>, Error>
where
    T: FromStr,
    T::Err: std::fmt::Display,
{
    match value.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(text) => text.parse().map(Some).map_err(|e| Error::InvalidValue {
            field,
            reason: format!("{text:?}: {e}"),
        }),
    }
}

fn parse_required<T>(field: &'static str, value: Option<String>) -> Result<T, Error>
where
    T: FromStr,
    T::Err: std::fmt::Display,
{
    parse_optional(field, value)?.ok_or(Error::MissingField { field })
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.is_empty())
}

impl ServerInfo {
    /// Parse a `/serverinfo` response body, checking its `status_code` first.
    pub fn parse(xml: &str) -> Result<Self, Error> {
        check_status(xml)?;
        let raw: RawServerInfo = quick_xml::de::from_str(xml)?;
        Ok(Self {
            hostname: parse_required("hostname", raw.hostname)?,
            appversion: parse_required("appversion", raw.appversion)?,
            gfe_version: non_empty(raw.gfe_version),
            uniqueid: non_empty(raw.uniqueid),
            https_port: parse_optional("HttpsPort", raw.https_port)?,
            external_port: parse_optional("ExternalPort", raw.external_port)?,
            pair_status: parse_required::<u8>("PairStatus", raw.pair_status)? == 1,
            currentgame: parse_optional("currentgame", raw.currentgame)?,
            state: non_empty(raw.state),
            codec_mode_support: parse_optional("ServerCodecModeSupport", raw.codec_mode_support)?,
            max_luma_pixels_hevc: parse_optional("MaxLumaPixelsHEVC", raw.max_luma_pixels_hevc)?,
        })
    }
}

impl App {
    /// Parse a `/applist` response body, checking its `status_code` first.
    /// Apps are returned in document order.
    pub fn parse_list(xml: &str) -> Result<Vec<Self>, Error> {
        check_status(xml)?;
        let raw: RawAppList = quick_xml::de::from_str(xml)?;
        raw.apps
            .into_iter()
            .map(|app| {
                Ok(Self {
                    id: parse_required("ID", app.id)?,
                    title: non_empty(app.title).ok_or(Error::MissingField { field: "AppTitle" })?,
                    hdr_supported: parse_optional::<u8>("IsHdrSupported", app.hdr_supported)?
                        == Some(1),
                })
            })
            .collect()
    }
}

/// Blocking client for one GameStream host.
///
/// All methods block; never call them from the winit event-loop thread.
#[derive(Debug)]
pub struct HostClient<'a> {
    identity: &'a ClientIdentity,
    http: HttpClient,
    host: String,
    base_port: u16,
    default_https_port: u16,
    /// HTTPS port that last completed a pinned request.
    https_port: Option<u16>,
    timeout: Duration,
}

impl<'a> HostClient<'a> {
    /// Create a client for `host` (name or IP literal, no port) whose plain
    /// HTTP port is `base_port` (normally [`DEFAULT_HTTP_PORT`]).
    pub fn new(identity: &'a ClientIdentity, host: &str, base_port: u16) -> Result<Self, Error> {
        let default_https_port = base_port
            .checked_sub(HTTPS_PORT_OFFSET)
            .filter(|port| *port != 0)
            .ok_or_else(|| Error::InvalidValue {
                field: "base_port",
                reason: format!("{base_port} leaves no room for the HTTPS port"),
            })?;
        Ok(Self {
            identity,
            http: HttpClient::new(identity)?,
            host: host.to_owned(),
            base_port,
            default_https_port,
            https_port: None,
            timeout: DEFAULT_TIMEOUT,
        })
    }

    /// Replace the per-request timeout (default 5 s).
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Fetch `/serverinfo`: over pinned HTTPS if the host has a pinned
    /// certificate, otherwise over plain HTTP.
    ///
    /// For a pinned host a failed HTTPS request is returned as the error; the
    /// plain-HTTP answer is never substituted for it.
    pub fn server_info(&mut self) -> Result<ServerInfo, Error> {
        match self.identity.load_pinned_cert(&self.host)? {
            // The body's HttpsPort does not replace the port that just
            // worked: behind a port forward the two differ.
            Some(pin) => ServerInfo::parse(&self.get_pinned(&pin, "/serverinfo")?),
            None => self.plain_server_info(),
        }
    }

    /// Fetch `/applist`. HTTPS only: fails with [`Error::NotPaired`] if the
    /// host has no pinned certificate.
    pub fn app_list(&mut self) -> Result<Vec<App>, Error> {
        let pin = self
            .identity
            .load_pinned_cert(&self.host)?
            .ok_or_else(|| Error::NotPaired {
                host: self.host.clone(),
            })?;
        App::parse_list(&self.get_pinned(&pin, "/applist")?)
    }

    fn plain_server_info(&self) -> Result<ServerInfo, Error> {
        let body = self
            .http
            .get_http(&self.host, self.base_port, "/serverinfo", Some(self.timeout))?;
        ServerInfo::parse(&body)
    }

    fn get_pinned(&mut self, pin: &[u8], path: &str) -> Result<String, Error> {
        let port = match self.https_port {
            Some(port) => port,
            None => self.discover_https_port(),
        };
        let result = self
            .http
            .get_https(&self.host, port, pin, path, Some(self.timeout));
        // Remember a port that worked; rediscover after one that did not.
        self.https_port = result.is_ok().then_some(port);
        result
    }

    /// The `HttpsPort` advertised over plain HTTP, or base − 5. The answer is
    /// unauthenticated and only picks where to connect: whatever listens
    /// there still has to present the pinned certificate.
    fn discover_https_port(&self) -> u16 {
        match self.plain_server_info() {
            Ok(info) => info
                .https_port
                .filter(|port| *port != 0)
                .unwrap_or(self.default_https_port),
            Err(e) => {
                log::debug!("HttpsPort discovery failed, using default: {e}");
                self.default_https_port
            }
        }
    }

    /// Launch an app on the host. Returns the RTSP session URL from the
    /// response's `sessionUrl0` field.
    ///
    /// Fails with [`crate::error::SessionError::NotPaired`] if the host has
    /// no pinned certificate, or [`crate::error::SessionError::LaunchFailed`]
    /// if the server reports a non-200 status.
    pub fn launch(
        &mut self,
        app_id: u32,
        width: u32,
        height: u32,
        fps: u32,
        rikey: &[u8; 16],
        rikeyid: i32,
    ) -> Result<String, crate::error::SessionError> {
        let query = build_launch_query(
            app_id,
            width,
            height,
            fps,
            rikey,
            rikeyid,
        );
        let path = format!("/launch?{query}");
        self.get_pinned_session(&path)
    }

    /// Resume a previously launched app. Returns the RTSP session URL.
    ///
    /// Same error semantics as [`Self::launch`].
    pub fn resume(
        &mut self,
        app_id: u32,
        width: u32,
        height: u32,
        fps: u32,
        rikey: &[u8; 16],
        rikeyid: i32,
    ) -> Result<String, crate::error::SessionError> {
        let query = build_launch_query(
            app_id,
            width,
            height,
            fps,
            rikey,
            rikeyid,
        );
        let path = format!("/resume?{query}");
        self.get_pinned_session(&path)
    }

    /// Cancel a running or pending app. Fails if the server reports non-200.
    pub fn cancel(&mut self, app_id: u32) -> Result<(), crate::error::SessionError> {
        // HttpClient::url appends uniqueid and a fresh uuid to every request.
        let query = format!("appid={app_id}");
        let path = format!("/cancel?{query}");
        self.get_pinned_session_void(&path)
    }

    /// Fetch a pinned HTTPS path, check status 200, and parse `sessionUrl0`.
    fn get_pinned_session(&mut self, path: &str) -> Result<String, crate::error::SessionError> {
        let pin = self
            .identity
            .load_pinned_cert(&self.host)
            .map_err(|e| crate::error::SessionError::ConnectionFailed(e.to_string()))?
            .ok_or_else(|| crate::error::SessionError::NotPaired {
                host: self.host.clone(),
            })?;
        let body = self
            .get_pinned(&pin, path)
            .map_err(|e| crate::error::SessionError::ConnectionFailed(e.to_string()))?;
        parse_session_url(&body)
    }

    /// Fetch a pinned HTTPS path and check status 200, discarding the body.
    fn get_pinned_session_void(&mut self, path: &str) -> Result<(), crate::error::SessionError> {
        let pin = self
            .identity
            .load_pinned_cert(&self.host)
            .map_err(|e| crate::error::SessionError::ConnectionFailed(e.to_string()))?
            .ok_or_else(|| crate::error::SessionError::NotPaired {
                host: self.host.clone(),
            })?;
        let body = self
            .get_pinned(&pin, path)
            .map_err(|e| crate::error::SessionError::ConnectionFailed(e.to_string()))?;
        // Check status_code == 200.
        let status: RawStatus =
            quick_xml::de::from_str(&body).map_err(crate::error::SessionError::Xml)?;
        let code = status.code.and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
        if code != 200 {
            return Err(crate::error::SessionError::CancelFailed {
                code,
                message: status.message,
            });
        }
        Ok(())
    }
}

/// Build the query string for `/launch` and `/resume` requests.
///
/// Includes all required parameters plus the output of
/// `LiGetLaunchUrlQueryParameters()`.
fn build_launch_query(
    app_id: u32,
    width: u32,
    height: u32,
    fps: u32,
    rikey: &[u8; 16],
    rikeyid: i32,
) -> String {
    let rikey_hex = crate::identity::hex_encode(rikey);
    // surroundAudioInfo: (0x3 << 16) | 2 for stereo (0x3 = channel layout, 2 = stereo).
    let surround_audio_info = (0x3u32 << 16) | 2;

    // SAFETY: LiGetLaunchUrlQueryParameters returns a static string.
    let extra = unsafe {
        let ptr = moonlight_sys::LiGetLaunchUrlQueryParameters();
        if ptr.is_null() {
            String::new()
        } else {
            std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    };

    format!(
        "appid={app_id}&mode={width}x{height}x{fps}\
         &additionalStates=1&sops=0&rikey={rikey_hex}&rikeyid={rikeyid}\
         &localAudioPlayMode=0&surroundAudioInfo={surround_audio_info}\
         &remoteControllersBitmap=0&gcmap=0{extra}"
    )
}

/// Parse the `sessionUrl0` field from a `/launch` or `/resume` response.
fn parse_session_url(xml: &str) -> Result<String, crate::error::SessionError> {
    // Check status_code first.
    let status: RawStatus =
        quick_xml::de::from_str(xml).map_err(crate::error::SessionError::Xml)?;
    let code = status.code.and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
    if code != 200 {
        return Err(crate::error::SessionError::LaunchFailed {
            code,
            message: status.message,
        });
    }

    // Extract sessionUrl0.
    #[derive(Deserialize)]
    struct RawSessionUrl {
        #[serde(rename = "sessionUrl0")]
        session_url: Option<String>,
    }
    let raw: RawSessionUrl =
        quick_xml::de::from_str(xml).map_err(crate::error::SessionError::Xml)?;
    raw.session_url
        .ok_or(crate::error::SessionError::MissingSessionUrl)
}

/// Reachability and pairing state of a host, as the settings panel shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostStatus {
    /// Reachable, and the host accepts this client's pinned certificate.
    Paired,
    /// Reachable, but this client is not paired (no pin, or the host no
    /// longer lists it as paired).
    NotPaired,
    /// The host could not be asked (offline, wrong port, pinned certificate
    /// mismatch, ...). Carries the reason for display.
    Unreachable(String),
}

/// Result of [`probe_host`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostProbe {
    pub status: HostStatus,
    /// App titles in host order. Empty unless `status` is
    /// [`HostStatus::Paired`] and `/applist` answered.
    pub apps: Vec<String>,
}

/// Ask `host` whether this client is paired and, if so, for its app titles.
///
/// Never fails: every error becomes [`HostStatus::Unreachable`] (or an empty
/// app list). Blocks on the network for up to a few `timeout`s — call it from
/// a worker thread only.
pub fn probe_host(
    identity: &ClientIdentity,
    host: &str,
    base_port: u16,
    timeout: Duration,
) -> HostProbe {
    let unreachable = |reason: String| HostProbe {
        status: HostStatus::Unreachable(reason),
        apps: Vec::new(),
    };
    let mut client = match HostClient::new(identity, host, base_port) {
        Ok(client) => client.with_timeout(timeout),
        Err(e) => return unreachable(e.to_string()),
    };
    let info = match client.server_info() {
        Ok(info) => info,
        Err(e) => return unreachable(e.to_string()),
    };
    if !info.pair_status {
        return HostProbe {
            status: HostStatus::NotPaired,
            apps: Vec::new(),
        };
    }
    let apps = match client.app_list() {
        Ok(apps) => apps.into_iter().map(|app| app.title).collect(),
        Err(e) => {
            log::debug!("probe_host: app list of {host} failed: {e}");
            Vec::new()
        }
    };
    HostProbe {
        status: HostStatus::Paired,
        apps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{self as support, TestCert, TestResult};
    use rustls::version::TLS13;

    const UNPAIRED: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200">
  <hostname>sunshine-box</hostname>
  <appversion>7.1.431.-1</appversion>
  <GfeVersion>3.23.0.74</GfeVersion>
  <uniqueid>0F1E2D3C-AAAA-BBBB-CCCC-123456789ABC</uniqueid>
  <HttpsPort>47984</HttpsPort>
  <ExternalPort>47989</ExternalPort>
  <MaxLumaPixelsHEVC>1869449984</MaxLumaPixelsHEVC>
  <mac>00:00:00:00:00:00</mac>
  <LocalIP>127.0.0.1</LocalIP>
  <ServerCodecModeSupport>3843</ServerCodecModeSupport>
  <PairStatus>0</PairStatus>
  <currentgame>0</currentgame>
  <state>SUNSHINE_SERVER_FREE</state>
</root>"#;

    fn paired() -> String {
        UNPAIRED.replace("<PairStatus>0", "<PairStatus>1")
    }

    fn running() -> String {
        paired()
            .replace("<currentgame>0", "<currentgame>881448767")
            .replace("SERVER_FREE", "SERVER_BUSY")
    }

    const APPS: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200">
  <App><IsHdrSupported>1</IsHdrSupported><AppTitle>Desktop</AppTitle><ID>881448767</ID></App>
  <App><IsHdrSupported>0</IsHdrSupported><AppTitle>Steam Big Picture</AppTitle><ID>1093255277</ID></App>
  <App><AppTitle>Ratchet &amp; Clank &#8212; Rift</AppTitle><ID>3</ID></App>
</root>"#;

    const UNAUTHORIZED: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="401" status_message="The client is not authorized. Certificate verification failed."/>"#;

    #[test]
    fn parses_serverinfo_fixtures() -> TestResult {
        // The paired fixture in full; unpaired and running differ from it only
        // in the fields their struct-update sets.
        let paired_info = ServerInfo {
            hostname: "sunshine-box".into(),
            appversion: "7.1.431.-1".into(),
            gfe_version: Some("3.23.0.74".into()),
            uniqueid: Some("0F1E2D3C-AAAA-BBBB-CCCC-123456789ABC".into()),
            https_port: Some(47984),
            external_port: Some(47989),
            pair_status: true,
            currentgame: Some(0),
            state: Some("SUNSHINE_SERVER_FREE".into()),
            codec_mode_support: Some(3843),
            max_luma_pixels_hevc: Some(1_869_449_984),
        };
        // (fixture name, fixture XML, full expected struct)
        let rows: [(&str, String, ServerInfo); 3] = [
            ("paired", paired(), paired_info.clone()),
            ("unpaired", UNPAIRED.to_string(), ServerInfo { pair_status: false, ..paired_info.clone() }),
            ("running", running(), ServerInfo { currentgame: Some(881_448_767), state: Some("SUNSHINE_SERVER_BUSY".into()), ..paired_info }),
        ];
        for (name, xml, expected) in &rows {
            assert_eq!(ServerInfo::parse(xml)?, *expected, "{name}");
        }
        Ok(())
    }

    #[test]
    fn missing_optional_fields_are_none() -> TestResult {
        let info = ServerInfo::parse(
            r#"<root status_code="200"><hostname>h</hostname><appversion>7</appversion><PairStatus>0</PairStatus><GfeVersion/></root>"#,
        )?;
        assert_eq!(info.gfe_version, None);
        assert_eq!(info.uniqueid, None);
        assert_eq!(info.https_port, None);
        assert_eq!(info.external_port, None);
        assert_eq!(info.currentgame, None);
        assert_eq!(info.state, None);
        assert_eq!(info.codec_mode_support, None);
        assert_eq!(info.max_luma_pixels_hevc, None);
        Ok(())
    }

    #[test]
    fn missing_required_and_invalid_fields_are_errors() {
        let missing = UNPAIRED.replace("<hostname>sunshine-box</hostname>", "");
        assert!(matches!(
            ServerInfo::parse(&missing),
            Err(Error::MissingField { field: "hostname" })
        ));
        let invalid = UNPAIRED.replace("<HttpsPort>47984", "<HttpsPort>70000");
        assert!(matches!(
            ServerInfo::parse(&invalid),
            Err(Error::InvalidValue {
                field: "HttpsPort",
                ..
            })
        ));
        assert!(matches!(
            ServerInfo::parse(r#"<root></root>"#),
            Err(Error::MissingField {
                field: "status_code"
            })
        ));
        assert!(matches!(
            ServerInfo::parse(r#"<root status_code="200"><hostname>"#),
            Err(Error::Xml(_))
        ));
    }

    #[test]
    fn parses_multiple_apps_in_document_order() -> TestResult {
        let app = |id, title: &str, hdr_supported| App {
            id,
            title: title.into(),
            hdr_supported,
        };
        assert_eq!(
            App::parse_list(APPS)?,
            [
                app(881_448_767, "Desktop", true),
                app(1_093_255_277, "Steam Big Picture", false),
                app(3, "Ratchet & Clank \u{2014} Rift", false),
            ]
        );
        Ok(())
    }

    #[test]
    fn empty_applist_is_an_empty_vec() -> TestResult {
        assert!(App::parse_list(r#"<root status_code="200"></root>"#)?.is_empty());
        assert!(App::parse_list(r#"<root status_code="200"/>"#)?.is_empty());
        Ok(())
    }

    #[test]
    fn error_status_is_structured() {
        match ServerInfo::parse(UNAUTHORIZED) {
            Err(Error::ServerStatus { code, message }) => {
                assert_eq!(code, 401);
                assert_eq!(
                    message.as_deref(),
                    Some("The client is not authorized. Certificate verification failed.")
                );
            }
            other => panic!("expected ServerStatus, got {other:?}"),
        }
        assert!(matches!(
            App::parse_list(UNAUTHORIZED),
            Err(Error::ServerStatus { code: 401, .. })
        ));
        // Status wins even when the body would otherwise parse.
        let with_fields = paired().replace(r#"status_code="200""#, r#"status_code="4294967295""#);
        assert!(matches!(
            ServerInfo::parse(&with_fields),
            Err(Error::ServerStatus {
                code: 4_294_967_295,
                ..
            })
        ));
    }

    fn advertising(port: u16) -> String {
        paired().replace(
            "<HttpsPort>47984</HttpsPort>",
            &format!("<HttpsPort>{port}</HttpsPort>"),
        )
    }

    #[test]
    fn unpinned_server_info_uses_plain_http() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let plain = support::http_server("200 OK", "", UNPAIRED)?;
        let info = HostClient::new(&identity, "127.0.0.1", plain.port)?.server_info()?;
        assert!(!info.pair_status);
        assert_eq!(plain.requests().len(), 1);
        Ok(())
    }

    #[test]
    fn pinned_host_uses_https_on_the_advertised_port() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let cert = TestCert::generate()?;
        identity.save_pinned_cert("127.0.0.1", cert.pem.as_bytes())?;
        let tls = support::tls_server(&cert, &identity, &TLS13, &running())?;
        let plain = support::http_server("200 OK", "", &advertising(tls.port))?;

        let mut client = HostClient::new(&identity, "127.0.0.1", plain.port)?;
        let info = client.server_info()?;
        // The body came from the TLS server; plain HTTP only supplied the port.
        assert_eq!(info.currentgame, Some(881_448_767));
        assert_eq!(tls.requests().len(), 1);
        assert_eq!(plain.requests().len(), 1);

        // That body advertises 47984, as a host behind a port forward would.
        // The port that just worked must be the one used again.
        assert_eq!(info.https_port, Some(47984));
        client.server_info()?;
        assert_eq!(tls.requests().len(), 2);
        assert_eq!(plain.requests().len(), 1);
        Ok(())
    }

    #[test]
    fn a_working_https_port_is_reused() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let cert = TestCert::generate()?;
        identity.save_pinned_cert("127.0.0.1", cert.pem.as_bytes())?;
        let tls = support::tls_server(&cert, &identity, &TLS13, APPS)?;
        let plain = support::http_server("200 OK", "", &advertising(tls.port))?;

        let mut client = HostClient::new(&identity, "127.0.0.1", plain.port)?;
        assert_eq!(client.app_list()?.len(), 3);
        assert_eq!(client.app_list()?.len(), 3);
        assert_eq!(tls.requests().len(), 2);
        assert_eq!(plain.requests().len(), 1);
        Ok(())
    }

    #[test]
    fn https_port_defaults_to_base_minus_five() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let client = HostClient::new(&identity, "127.0.0.1", DEFAULT_HTTP_PORT)?;
        assert_eq!(client.default_https_port, 47984);

        let plain = support::http_server(
            "200 OK",
            "",
            &UNPAIRED.replace("<HttpsPort>47984</HttpsPort>", ""),
        )?;
        let client = HostClient::new(&identity, "127.0.0.1", plain.port)?;
        assert_eq!(client.discover_https_port(), plain.port - 5);

        assert!(matches!(
            HostClient::new(&identity, "127.0.0.1", 5),
            Err(Error::InvalidValue {
                field: "base_port",
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn pin_mismatch_never_falls_back_to_plain_http() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let served = TestCert::generate()?;
        identity.save_pinned_cert("127.0.0.1", TestCert::generate()?.pem.as_bytes())?;
        let tls = support::tls_server(&served, &identity, &TLS13, &paired())?;
        // Plain HTTP would happily answer with a valid serverinfo.
        let plain = support::http_server("200 OK", "", &advertising(tls.port))?;

        let mut client = HostClient::new(&identity, "127.0.0.1", plain.port)?;
        let info = client.server_info();
        assert!(matches!(info, Err(Error::PinMismatch { .. })), "{info:?}");
        let apps = client.app_list();
        assert!(matches!(apps, Err(Error::PinMismatch { .. })), "{apps:?}");
        assert!(tls.requests().is_empty());
        Ok(())
    }

    #[test]
    fn app_list_requires_a_pin() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let plain = support::http_server("200 OK", "", APPS)?;
        let result = HostClient::new(&identity, "127.0.0.1", plain.port)?.app_list();
        assert!(matches!(result, Err(Error::NotPaired { .. })), "{result:?}");
        assert!(plain.requests().is_empty());
        Ok(())
    }

    // ---- launch / resume query building and sessionUrl0 parsing ----

    fn params_of(query: &str) -> std::collections::HashMap<String, String> {
        query
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap_or((p, ""));
                (k.to_string(), v.to_string())
            })
            .collect()
    }

    #[test]
    fn launch_query_contains_all_required_params() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let rikey = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef,
                     0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32, 0x10];
        let query = build_launch_query(1234, 1920, 1080, 60, &rikey, 7);
        let params = params_of(&query);

        // uniqueid/uuid are appended once by HttpClient::url, not here.
        assert!(!params.contains_key("uniqueid"));
        assert!(!params.contains_key("uuid"));
        assert_eq!(params.get("appid").map(String::as_str), Some("1234"));
        assert_eq!(params.get("mode").map(String::as_str), Some("1920x1080x60"));
        assert_eq!(params.get("additionalStates").map(String::as_str), Some("1"));
        assert_eq!(params.get("sops").map(String::as_str), Some("0"));
        // 32 lowercase hex chars.
        assert_eq!(
            params.get("rikey").map(String::as_str),
            Some("0123456789abcdeffedcba9876543210")
        );
        assert_eq!(params.get("rikeyid").map(String::as_str), Some("7"));
        assert_eq!(params.get("localAudioPlayMode").map(String::as_str), Some("0"));
        // (0x3 << 16) | 2 = 0x30002 = 196610.
        assert_eq!(params.get("surroundAudioInfo").map(String::as_str), Some("196610"));
        assert_eq!(params.get("remoteControllersBitmap").map(String::as_str), Some("0"));
        assert_eq!(params.get("gcmap").map(String::as_str), Some("0"));
        Ok(())
    }

    #[test]
    fn parse_session_url_table() {
        // (name, XML fixture, expected outcome)
        let rows: [(&str, &str, Result<&str, &str>); 3] = [
            ("extracts url", r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200"><sessionUrl0>rtsp://127.0.0.1:47989/fY3xQ/</sessionUrl0></root>"#,
             Ok("rtsp://127.0.0.1:47989/fY3xQ/")),
            ("missing field is an error", r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200"><somethingelse/></root>"#, Err("MissingSessionUrl")),
            ("non-200 is an error", r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="404" status_message="not found"/>"#, Err("LaunchFailed(404)")),
        ];
        for (name, xml, expected) in rows {
            match (parse_session_url(xml), expected) {
                (Ok(url), Ok(want)) => assert_eq!(url, want, "{name}"),
                (Err(crate::error::SessionError::MissingSessionUrl), Err("MissingSessionUrl")) => {}
                (Err(crate::error::SessionError::LaunchFailed { code: 404, .. }), Err("LaunchFailed(404)")) => {}
                (got, want) => panic!("{name}: expected {want:?}, got {got:?}"),
            }
        }
    }
    #[test]
    fn probe_unpaired_host_is_not_paired_without_apps() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let plain = support::http_server("200 OK", "", UNPAIRED)?;
        let probe = probe_host(&identity, "127.0.0.1", plain.port, Duration::from_secs(2));
        assert_eq!(probe.status, HostStatus::NotPaired);
        assert!(probe.apps.is_empty());
        Ok(())
    }

    #[test]
    fn probe_paired_host_fills_the_app_list() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let cert = TestCert::generate()?;
        identity.save_pinned_cert("127.0.0.1", cert.pem.as_bytes())?;
        let tls = support::tls_server_routed(
            &cert,
            &identity,
            &TLS13,
            vec![
                ("/applist".to_string(), APPS.to_string()),
                ("/serverinfo".to_string(), paired()),
            ],
        )?;
        let plain = support::http_server("200 OK", "", &advertising(tls.port))?;
        let probe = probe_host(&identity, "127.0.0.1", plain.port, Duration::from_secs(2));
        assert_eq!(probe.status, HostStatus::Paired);
        assert_eq!(
            probe.apps,
            ["Desktop", "Steam Big Picture", "Ratchet & Clank \u{2014} Rift"]
        );
        Ok(())
    }

    #[test]
    fn probe_paired_host_with_broken_applist_keeps_paired() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let cert = TestCert::generate()?;
        identity.save_pinned_cert("127.0.0.1", cert.pem.as_bytes())?;
        let tls = support::tls_server_routed(
            &cert,
            &identity,
            &TLS13,
            vec![("/serverinfo".to_string(), paired())],
        )?;
        let plain = support::http_server("200 OK", "", &advertising(tls.port))?;
        let probe = probe_host(&identity, "127.0.0.1", plain.port, Duration::from_secs(2));
        assert_eq!(probe.status, HostStatus::Paired);
        assert!(probe.apps.is_empty());
        Ok(())
    }

    #[test]
    fn probe_offline_host_is_unreachable() -> TestResult {
        let (_dir, identity) = support::identity()?;
        // A port nothing listens on: bind, note the port, drop the listener.
        let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let probe = probe_host(&identity, "127.0.0.1", port, Duration::from_millis(500));
        assert!(matches!(probe.status, HostStatus::Unreachable(_)), "{probe:?}");
        assert!(probe.apps.is_empty());
        Ok(())
    }

    #[test]
    fn probe_pin_mismatch_is_unreachable_not_paired() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let served = TestCert::generate()?;
        identity.save_pinned_cert("127.0.0.1", TestCert::generate()?.pem.as_bytes())?;
        let tls = support::tls_server(&served, &identity, &TLS13, &paired())?;
        let plain = support::http_server("200 OK", "", &advertising(tls.port))?;
        let probe = probe_host(&identity, "127.0.0.1", plain.port, Duration::from_secs(2));
        assert!(matches!(probe.status, HostStatus::Unreachable(_)), "{probe:?}");
        Ok(())
    }
}
