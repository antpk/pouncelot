//! Talks to one Incus server over its API and lists its virtual
//! machines (epic-spice-sources, story 1c, task 1c-1; plan rows N4,
//! N5). A [`Server`] is built from a [`files::Remote`] and the
//! client's TLS files; [`Server::list_vms`] asks for the instance
//! list; [`list_all`] lists the machines of every server set up on
//! this computer (task 1c-2). Every failure is an [`ApiError`] with a
//! fixed text: no server answer, address or library text ever reaches
//! an error or a log, except the short reason of a failed change
//! ([`ChangeError::Failed`]), which is for the screen only. Only reading
//! calls and `POST …/console` are made here, and one kind of change:
//! [`Server::change_state`], with the actions of [`StateAction`].

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rustls::ClientConfig;
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::WebSocketStream;
use url::Url;

use crate::files::{read_remotes, Access, FilesError, Remote};
use crate::tls;

/// The largest body read from a server, in bytes; more is a protocol
/// error, so no server can make this crate hold all of memory.
const MAX_BODY: usize = 8 * 1024 * 1024;

/// The limit for one whole request, plan row O9.
const REQUEST_LIMIT: Duration = Duration::from_secs(10);

/// Why one call to one server failed. The texts are fixed; none
/// carries the server's answer, an address or a library's text.
#[derive(Clone, Debug, thiserror::Error, PartialEq)]
pub enum ApiError {
    /// The TLS files of the server cannot be used.
    #[error(transparent)]
    Files(#[from] tls::TlsFilesError),
    /// The server did not answer.
    #[error("the server cannot be reached")]
    Unreachable,
    /// The server's certificate is not the pinned one.
    #[error("the server has a different certificate than expected")]
    Certificate,
    /// The server refused access (HTTP 401 or 403).
    #[error("the server refused access")]
    Refused,
    /// No such instance, or a path this crate refuses to send.
    #[error("the instance was not found")]
    NotFound,
    /// The virtual machine is stopped (plan row O2).
    #[error("the virtual machine is stopped")]
    Stopped,
    /// The virtual machine is paused (plan row O2).
    #[error("the virtual machine is paused")]
    Paused,
    /// Another viewer holds the console (plan row O4).
    #[error("the console is in use by another viewer")]
    InUse,
    /// The server sent something this crate cannot read.
    #[error("the server sent an answer that cannot be read")]
    Protocol,
    /// No local socket could be given to the source (plan rows O7, O8).
    #[error("could not be given a local socket")]
    LocalSocket,
}

/// Every change of an instance's state this crate can ask for. The list is
/// closed on purpose: no caller can name another action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateAction {
    /// Start a stopped machine.
    Start,
    /// Let a paused machine go on.
    Unfreeze,
}

/// How a change that was asked for ended well.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Changed {
    /// The machine has been started or resumed, by this request or already.
    Done,
    /// The machine was no longer in the state the action is for: nothing
    /// was sent.
    NotSent,
}

impl StateAction {
    /// The whole body of the request.
    fn body(self) -> &'static str {
        match self {
            StateAction::Start => r#"{"action":"start"}"#,
            StateAction::Unfreeze => r#"{"action":"unfreeze"}"#,
        }
    }

    /// Whether a machine with this `status_code` still calls for the
    /// action. A resume is sent only to a frozen (110) machine; a start only
    /// to a stopped (102) one, or one in error (112), where Incus says why
    /// it cannot start.
    fn wanted_in(self, status_code: u64) -> bool {
        match self {
            StateAction::Start => matches!(status_code, 102 | 112),
            StateAction::Unfreeze => status_code == 110,
        }
    }
}

/// How long a change of state may take before this crate stops waiting for it.
const CHANGE_LIMIT: Duration = Duration::from_secs(90);

/// How long one request for the change's operation waits on the server;
/// below [`REQUEST_LIMIT`].
const CHANGE_WAIT_SECS: &str = "5";

/// The shortest time between two such requests, for a server that answers
/// at once.
const CHANGE_POLL: Duration = Duration::from_millis(500);

/// The longest reason of a failed change, in characters.
const MAX_REASON: usize = 120;

/// Why a virtual machine was not started or resumed.
#[derive(Clone, Debug, thiserror::Error, PartialEq)]
pub enum ChangeError {
    /// This login may not change the machine's state (HTTP 401 or 403).
    #[error("the server refused access")]
    Refused,
    /// No such instance.
    #[error("the instance was not found")]
    NotFound,
    /// The server tried and failed. The reason is the server's, made short
    /// and without paths: for the screen, not for a log.
    #[error("the request failed")]
    Failed(String),
    /// The server gave no answer, before or during the change.
    #[error("the server cannot be reached")]
    ServerGone,
    /// The change was not over within the time limit.
    #[error("the request did not finish in time")]
    TimedOut,
}

impl From<ApiError> for ChangeError {
    fn from(error: ApiError) -> ChangeError {
        match error {
            ApiError::Refused => ChangeError::Refused,
            ApiError::NotFound => ChangeError::NotFound,
            ApiError::Unreachable => ChangeError::ServerGone,
            other => ChangeError::Failed(other.to_string()),
        }
    }
}

/// The body of a console request: a VGA console, sized by the server.
const CONSOLE_BODY: &str = r#"{"type":"vga","width":0,"height":0}"#;

/// One opened console: the operation id and the two websocket
/// secrets. The hand-written `Debug` prints one word, never a secret.
struct Opened {
    operation: String,
    data_secret: String,
    control_secret: String,
}

impl std::fmt::Debug for Opened {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Opened")
    }
}

/// One open websocket of a console: TLS over TCP, speaking the
/// websocket protocol (story 1d, task 1d-2b).
pub type Socket = WebSocketStream<TlsStream<TcpStream>>;

/// One open console: the operation it belongs to, the data secret for
/// further channels, and the control websocket that keeps it alive.
/// The hand-written `Debug` prints one word, never a secret.
pub struct Console {
    server: Server,
    operation: String,
    data_secret: String,
    control: Option<Socket>,
}

impl std::fmt::Debug for Console {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Console")
    }
}

impl Console {
    /// Opens one more websocket, the data channel, with the data
    /// secret (plan row O10).
    pub async fn open_channel(&self) -> Result<Socket, ApiError> {
        self.server.websocket(&self.operation, &self.data_secret).await
    }

    /// Takes the control websocket out; `None` when it is already
    /// gone. Dropping the socket ends the console on the server.
    pub fn take_control(&mut self) -> Option<Socket> {
        self.control.take()
    }
}

/// One virtual machine from the instance list (plan row N4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vm {
    pub name: String,
    pub project: String,
    pub state: VmState,
}

/// The state of a virtual machine, from the Incus status code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmState {
    Running,
    Stopped,
    Paused,
    Other,
}

impl VmState {
    /// The state for an Incus `status_code`; anything else is `Other`.
    fn from_status_code(status_code: u64) -> VmState {
        match status_code {
            103 => VmState::Running,
            102 => VmState::Stopped,
            110 => VmState::Paused,
            _ => VmState::Other,
        }
    }
}

/// One Incus server, ready for reading calls and opening consoles.
#[derive(Clone)]
pub struct Server {
    base: Url,
    http: reqwest::Client,
    tls: Arc<ClientConfig>,
    limit: Duration,
}

impl Server {
    /// The server at the remote's address. `dir` is the Incus client's
    /// config folder, holding the TLS files [`tls::client_config`]
    /// reads. A remote that cannot be used gives [`ApiError::Protocol`];
    /// broken TLS files give [`ApiError::Files`].
    pub fn new(dir: &Path, remote: &Remote) -> Result<Server, ApiError> {
        let base = match &remote.access {
            Access::Usable { url } => url.clone(),
            Access::Unusable(_) => return Err(ApiError::Protocol),
        };
        let config = tls::client_config(dir, &remote.name).map_err(ApiError::Files)?;
        // No proxy and no redirects: a request goes to the pinned
        // server only, never anywhere else (plan INV-3).
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(config.clone())
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| ApiError::Protocol)?;
        Ok(Server {
            base,
            http,
            tls: Arc::new(config),
            limit: REQUEST_LIMIT,
        })
    }

    /// Sets the limit for one whole request; hidden, for tests only.
    #[doc(hidden)]
    pub fn with_limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }

    /// The virtual machines the server lists for this certificate,
    /// sorted by name then project; containers are left out (N4).
    pub async fn list_vms(&self) -> Result<Vec<Vm>, ApiError> {
        let (status, body) = self
            .request(
                reqwest::Method::GET,
                &["1.0", "instances"],
                &[("recursion", "1"), ("all-projects", "true")],
                None,
                &[],
            )
            .await?;
        match status {
            200 => {}
            401 | 403 => return Err(ApiError::Refused),
            404 => return Err(ApiError::NotFound),
            _ => return Err(ApiError::Protocol),
        }
        // The parse error is dropped on purpose: it can quote the body.
        let answer: serde_json::Value =
            serde_json::from_slice(&body).map_err(|_| ApiError::Protocol)?;
        let entries = answer
            .get("metadata")
            .and_then(serde_json::Value::as_array)
            .ok_or(ApiError::Protocol)?;
        let mut vms = Vec::new();
        for entry in entries {
            if entry.get("type").and_then(serde_json::Value::as_str) != Some("virtual-machine") {
                continue;
            }
            let name = entry
                .get("name")
                .and_then(serde_json::Value::as_str)
                .ok_or(ApiError::Protocol)?;
            // A missing or empty project means the default one.
            let project = entry
                .get("project")
                .and_then(serde_json::Value::as_str)
                .filter(|project| !project.is_empty())
                .unwrap_or("default");
            let status_code = entry
                .get("status_code")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            vms.push(Vm {
                name: name.to_owned(),
                project: project.to_owned(),
                state: VmState::from_status_code(status_code),
            });
        }
        vms.sort_by(|a, b| (&a.name, &a.project).cmp(&(&b.name, &b.project)));
        Ok(vms)
    }

    /// Starts or resumes one virtual machine: one `PUT …/state` with the
    /// action, never repeated, then waits for the server to say how it
    /// went. The machine's state is read first, and nothing is sent when it
    /// no longer calls for the action. A machine that runs or is being
    /// started or resumed already is a success.
    pub async fn change_state(
        &self,
        project: &str,
        instance: &str,
        action: StateAction,
    ) -> Result<Changed, ChangeError> {
        self.change_state_within(project, instance, action, CHANGE_LIMIT).await
    }

    /// The machine's `status_code`, by one read.
    async fn status_code(&self, project: &str, instance: &str) -> Result<u64, ChangeError> {
        let segments = ["1.0", "instances", instance];
        let query = [("project", project)];
        let (status, body) =
            self.request(reqwest::Method::GET, &segments, &query, None, &[]).await?;
        // A read has no "done already" answer: an error is an error.
        let answer = change_answer(status, &body)?.ok_or(ApiError::Protocol)?;
        answer
            .get("metadata")
            .and_then(|metadata| metadata.get("status_code"))
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| ApiError::Protocol.into())
    }

    /// Whether the machine is paused; reads and changes nothing.
    pub async fn is_paused(&self, project: &str, instance: &str) -> Result<bool, ChangeError> {
        Ok(self.status_code(project, instance).await? == 110)
    }

    /// [`Server::change_state`] with another time limit; hidden, for tests
    /// only.
    #[doc(hidden)]
    pub async fn change_state_within(
        &self,
        project: &str,
        instance: &str,
        action: StateAction,
        limit: Duration,
    ) -> Result<Changed, ChangeError> {
        let deadline = tokio::time::Instant::now() + limit;
        let code = tokio::time::timeout_at(deadline, self.status_code(project, instance))
            .await
            .map_err(|_| ChangeError::TimedOut)??;
        if !action.wanted_in(code) {
            return Ok(Changed::NotSent);
        }
        let (status, body) = self
            .request(
                reqwest::Method::PUT,
                &["1.0", "instances", instance, "state"],
                &[("project", project)],
                Some(action.body().to_owned()),
                &[("content-type", "application/json")],
            )
            .await?;
        let answer = change_answer(status, &body)?;
        // An error answer for a machine that runs already.
        let Some(answer) = answer else { return Ok(Changed::Done) };
        let operation = answer
            .get("metadata")
            .and_then(|metadata| metadata.get("id"))
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or(ApiError::Protocol)?
            .to_owned();
        loop {
            let asked = tokio::time::Instant::now();
            if asked >= deadline {
                return Err(ChangeError::TimedOut);
            }
            let segments = ["1.0", "operations", operation.as_str(), "wait"];
            let query = [("project", project), ("timeout", CHANGE_WAIT_SECS)];
            let request = self.request(reqwest::Method::GET, &segments, &query, None, &[]);
            let (status, body) = tokio::time::timeout_at(deadline, request)
                .await
                .map_err(|_| ChangeError::TimedOut)??;
            // The operation is gone: the server was restarted meanwhile.
            if status == 404 {
                return Err(ChangeError::ServerGone);
            }
            let Some(answer) = change_answer(status, &body)? else { return Ok(Changed::Done) };
            let metadata = answer.get("metadata").ok_or(ApiError::Protocol)?;
            let code = metadata.get("status_code").and_then(serde_json::Value::as_u64);
            match code.ok_or(ApiError::Protocol)? {
                200 => return Ok(Changed::Done),
                // Below 200 the operation still runs.
                100..=199 => {}
                _ => {
                    let reason = metadata.get("err").and_then(serde_json::Value::as_str);
                    return failed(reason.unwrap_or_default()).map(|()| Changed::Done);
                }
            }
            tokio::time::sleep_until((asked + CHANGE_POLL).min(deadline)).await;
        }
    }

    /// Asks the server for the screen of one virtual machine (plan
    /// rows O2, O4, O6); the secrets stay inside [`Opened`].
    async fn request_console(&self, project: &str, instance: &str) -> Result<Opened, ApiError> {
        let (status, body) = self
            .request(
                reqwest::Method::POST,
                &["1.0", "instances", instance, "console"],
                &[("project", project)],
                Some(CONSOLE_BODY.to_owned()),
                &[("content-type", "application/json")],
            )
            .await?;
        if !(200..=299).contains(&status) {
            return Err(console_error(status, &body));
        }
        // The parse error is dropped on purpose: it can quote the body.
        let answer: serde_json::Value =
            serde_json::from_slice(&body).map_err(|_| ApiError::Protocol)?;
        let operation = answer
            .get("metadata")
            .and_then(|metadata| metadata.get("id"))
            .and_then(serde_json::Value::as_str)
            .ok_or(ApiError::Protocol)?;
        let fds = answer
            .get("metadata")
            .and_then(|metadata| metadata.get("metadata"))
            .and_then(|metadata| metadata.get("fds"))
            .ok_or(ApiError::Protocol)?;
        let data_secret = fds
            .get("0")
            .and_then(serde_json::Value::as_str)
            .ok_or(ApiError::Protocol)?;
        let control_secret = fds
            .get("control")
            .and_then(serde_json::Value::as_str)
            .ok_or(ApiError::Protocol)?;
        if operation.is_empty() || data_secret.is_empty() || control_secret.is_empty() {
            return Err(ApiError::Protocol);
        }
        Ok(Opened {
            operation: operation.to_owned(),
            data_secret: data_secret.to_owned(),
            control_secret: control_secret.to_owned(),
        })
    }

    /// Opens a console and its control websocket at once (plan rows
    /// O4, O6); when the control websocket fails, its error is
    /// returned and the console is dropped.
    pub async fn open_console(&self, project: &str, instance: &str) -> Result<Console, ApiError> {
        let opened = self.request_console(project, instance).await?;
        let control = self.websocket(&opened.operation, &opened.control_secret).await?;
        Ok(Console {
            server: self.clone(),
            operation: opened.operation,
            data_secret: opened.data_secret,
            control: Some(control),
        })
    }

    /// One API call: `method` on `base`, with the path from
    /// `segments` and the query from `query`, optionally carrying
    /// `body` and `headers`. Gives the status and the whole body. The
    /// whole call, body included, is bounded by `limit`; a body above
    /// [`MAX_BODY`] is refused (plan row O9).
    async fn request(
        &self,
        method: reqwest::Method,
        segments: &[&str],
        query: &[(&str, &str)],
        body: Option<String>,
        headers: &[(&str, &str)],
    ) -> Result<(u16, Vec<u8>), ApiError> {
        let url = self.url_for(segments, query)?;
        let mut request = self.http.request(method, url).timeout(self.limit);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if let Some(body) = body {
            request = request.body(body);
        }
        let mut response = request.send().await.map_err(|err| transport_error(&err))?;
        let status = response.status().as_u16();
        let mut bytes = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    if bytes.len() + chunk.len() > MAX_BODY {
                        return Err(ApiError::Protocol);
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(err) => return Err(transport_error(&err)),
            }
        }
        Ok((status, bytes))
    }

    /// Builds the URL of one API path: `base`, with the path from
    /// `segments` and the query from `query`. The url crate would drop
    /// "." and ".." and keep an empty segment; this crate refuses them
    /// instead (plan row O6).
    fn url_for(&self, segments: &[&str], query: &[(&str, &str)]) -> Result<Url, ApiError> {
        for segment in segments {
            if segment.is_empty() || *segment == "." || *segment == ".." {
                return Err(ApiError::NotFound);
            }
        }
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::Protocol)?
            .clear()
            .extend(segments.iter().copied());
        {
            let mut pairs = url.query_pairs_mut();
            pairs.clear();
            for (name, value) in query {
                pairs.append_pair(name, value);
            }
        }
        Ok(url)
    }

    /// Opens one websocket of a console operation with its secret
    /// (plan rows O4, O6, O9): TCP, then TLS, then the handshake,
    /// each bounded by `limit`. The address and the library's error
    /// never reach the result.
    async fn websocket(&self, operation: &str, secret: &str) -> Result<Socket, ApiError> {
        let mut url = self.url_for(
            &["1.0", "operations", operation, "websocket"],
            &[("secret", secret)],
        )?;
        url.set_scheme("wss").map_err(|_| ApiError::Protocol)?;
        let host = match url.host() {
            Some(url::Host::Domain(name)) => name.to_owned(),
            Some(url::Host::Ipv4(addr)) => addr.to_string(),
            Some(url::Host::Ipv6(addr)) => addr.to_string(),
            None => return Err(ApiError::Protocol),
        };
        let port = url.port_or_known_default().ok_or(ApiError::Protocol)?;
        let tcp = tokio::time::timeout(self.limit, TcpStream::connect((host.as_str(), port)))
            .await
            .map_err(|_| ApiError::Unreachable)?
            .map_err(|err| transport_error(&err))?;
        tcp.set_nodelay(true)
            .map_err(|err| transport_error(&err))?;
        notice_a_lost_peer(&tcp);
        let connector = tokio_rustls::TlsConnector::from(Arc::clone(&self.tls));
        let server_name =
            rustls::pki_types::ServerName::try_from(host).map_err(|_| ApiError::Protocol)?;
        let tls = tokio::time::timeout(self.limit, connector.connect(server_name, tcp))
            .await
            .map_err(|_| ApiError::Unreachable)?
            .map_err(|err| transport_error(&err))?;
        let (socket, _response) = tokio::time::timeout(
            self.limit,
            tokio_tungstenite::client_async(url.as_str(), tls),
        )
        .await
        .map_err(|_| ApiError::Unreachable)?
        .map_err(websocket_error)?;
        Ok(socket)
    }
}

/// Has the system end the connection about 15 s after the server vanished
/// without a word; otherwise the last picture would stand there for good.
/// A system that refuses only notices later.
fn notice_a_lost_peer(tcp: &TcpStream) {
    let socket = socket2::SockRef::from(tcp);
    let keepalive = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(6))
        .with_interval(Duration::from_secs(3));
    #[cfg(unix)]
    let keepalive = keepalive.with_retries(3);
    if let Err(err) = socket.set_tcp_keepalive(&keepalive) {
        log::debug!("no keepalive for an Incus connection: {}", err.kind());
    }
    // Keepalive rests while sent bytes wait for an answer; this covers them.
    #[cfg(target_os = "linux")]
    if let Err(err) = socket.set_tcp_user_timeout(Some(Duration::from_secs(15))) {
        log::debug!("no send timeout for an Incus connection: {}", err.kind());
    }
}

/// Maps a failed websocket handshake to the fixed error: a refused or
/// missing answer, or a transport problem (plan rows O6, O9). The
/// library's error is never kept or logged.
fn websocket_error(err: tokio_tungstenite::tungstenite::Error) -> ApiError {
    match err {
        tokio_tungstenite::tungstenite::Error::Http(response) => match response.status().as_u16() {
            401 | 403 => ApiError::Refused,
            // A 404 here means the console is gone, not the VM.
            _ => ApiError::Protocol,
        },
        tokio_tungstenite::tungstenite::Error::Io(io_err) => transport_error(&io_err),
        _ => ApiError::Protocol,
    }
}

/// Maps a failed console answer to its fixed error (plan rows O2, O4,
/// O6): the lower-cased `error` text decides, and the server's text
/// itself never reaches the error.
fn console_error(status: u16, body: &[u8]) -> ApiError {
    match status {
        401 | 403 => return ApiError::Refused,
        404 => return ApiError::NotFound,
        _ => {}
    }
    // The parse error is dropped on purpose: it can quote the body.
    let text = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|answer| {
            answer
                .get("error")
                .and_then(serde_json::Value::as_str)
                .map(str::to_lowercase)
        });
    match text.as_deref() {
        Some(text) if text.contains("not running") => ApiError::Stopped,
        Some(text) if text.contains("frozen") => ApiError::Paused,
        Some(text) if text.contains("already connected") => ApiError::InUse,
        _ => ApiError::Protocol,
    }
}

/// Reads one answer of a change: the parsed body of a success, `None` for
/// an error that says the machine runs already, else the error.
fn change_answer(status: u16, body: &[u8]) -> Result<Option<serde_json::Value>, ChangeError> {
    match status {
        401 | 403 => return Err(ChangeError::Refused),
        404 => return Err(ChangeError::NotFound),
        _ => {}
    }
    // The parse error is dropped on purpose: it can quote the body.
    let answer = serde_json::from_slice::<serde_json::Value>(body).ok();
    if (200..=299).contains(&status) {
        return Ok(Some(answer.ok_or(ApiError::Protocol)?));
    }
    let reason = answer
        .as_ref()
        .and_then(|answer| answer.get("error"))
        .and_then(serde_json::Value::as_str);
    match reason {
        Some(reason) => failed(reason).map(|()| None),
        None => Err(ApiError::Protocol.into()),
    }
}

/// What the server's reason for a failure means: success when the
/// machine runs or another start of it runs already.
fn failed(reason: &str) -> Result<(), ChangeError> {
    let lower = reason.to_lowercase();
    if lower.contains("already running") || lower.contains(r#"busy running a "start""#) {
        return Ok(());
    }
    Err(ChangeError::Failed(short_reason(reason)))
}

/// The server's reason as one short line for the screen: paths and control
/// characters are left out.
fn short_reason(reason: &str) -> String {
    let line = reason.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
    // Quoted text can hold spaces, so a quoted path goes as a whole.
    let mut unquoted = String::new();
    for (index, part) in line.split('"').enumerate() {
        if index > 0 {
            unquoted.push('"');
        }
        if index % 2 == 1 && part.contains(['/', '\\']) {
            unquoted.push('…');
        } else {
            unquoted.push_str(part);
        }
    }
    let words: Vec<&str> = unquoted
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .map(|word| if word.contains(['/', '\\']) { "…" } else { word })
        .collect();
    let text = words.join(" ");
    if text.is_empty() {
        return "the server gave no reason".to_owned();
    }
    match text.char_indices().nth(MAX_REASON) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

/// Lists the virtual machines of every Incus server set up on this
/// computer (task 1c-2). Each remote comes back with its list; `None`
/// marks a remote that cannot be used, and one server failing never
/// hides the others. An ordinary function, for a worker thread.
// The nested result is the shape the plan asks for; a type alias would
// hide it from callers.
#[allow(clippy::type_complexity)]
pub fn list_all(
    dir: &Path,
) -> Result<Vec<(Remote, Option<Result<Vec<Vm>, ApiError>>)>, FilesError> {
    let remotes = read_remotes(dir)?;
    // One current-thread runtime for every server; one that cannot be
    // built makes each usable remote Unreachable.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok();
    let usable = |remote: &Remote| matches!(remote.access, Access::Usable { .. });
    let Some(runtime) = runtime else {
        let failed = |remote: Remote| {
            let answer = usable(&remote).then_some(Err(ApiError::Unreachable));
            (remote, answer)
        };
        return Ok(remotes.into_iter().map(failed).collect());
    };
    // All at once: a server that does not answer holds up no other.
    let answers = runtime.block_on(futures_util::future::join_all(remotes.iter().map(
        |remote| async move {
            if !usable(remote) {
                return None;
            }
            Some(match Server::new(dir, remote) {
                Ok(server) => server.list_vms().await,
                Err(error) => Err(error),
            })
        },
    )));
    Ok(remotes.into_iter().zip(answers).collect())
}

/// [`Server::change_state`] as an ordinary function, for a worker thread.
pub fn change_vm(
    dir: &Path,
    remote: &Remote,
    project: &str,
    instance: &str,
    action: StateAction,
) -> Result<Changed, ChangeError> {
    let server = Server::new(dir, remote)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| ChangeError::ServerGone)?;
    runtime.block_on(server.change_state(project, instance, action))
}

/// [`Server::is_paused`] for a caller without a runtime.
pub fn vm_is_paused(
    dir: &Path,
    remote: &Remote,
    project: &str,
    instance: &str,
) -> Result<bool, ChangeError> {
    let server = Server::new(dir, remote)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| ChangeError::ServerGone)?;
    runtime.block_on(server.is_paused(project, instance))
}

/// Maps a transport failure to the fixed error: a certificate problem
/// anywhere in the chain is [`ApiError::Certificate`], a refused
/// handshake is [`ApiError::Refused`], anything else is
/// [`ApiError::Unreachable`]. The error itself is never logged.
fn transport_error(err: &(dyn std::error::Error + 'static)) -> ApiError {
    let mut invalid_certificate = false;
    let mut alert_received = false;
    let mut link = Some(err);
    while let Some(current) = link {
        note_tls_error(current, &mut invalid_certificate, &mut alert_received);
        note_io_error(current, &mut invalid_certificate, &mut alert_received);
        link = current.source();
    }
    if invalid_certificate {
        ApiError::Certificate
    } else if alert_received {
        ApiError::Refused
    } else {
        ApiError::Unreachable
    }
}

/// Notes a `rustls::Error` in the chain when it is one of the two
/// kinds this crate tells apart.
fn note_tls_error(
    err: &(dyn std::error::Error + 'static),
    invalid_certificate: &mut bool,
    alert_received: &mut bool,
) {
    match err.downcast_ref::<rustls::Error>() {
        Some(rustls::Error::InvalidCertificate(_)) => *invalid_certificate = true,
        Some(rustls::Error::AlertReceived(_)) => *alert_received = true,
        _ => {}
    }
}

/// Looks inside an `io::Error` link: the real error hides in its ref,
/// and its source() skips that inner error; a ref can hold another
/// `io::Error`, so this keeps going in.
fn note_io_error(
    err: &(dyn std::error::Error + 'static),
    invalid_certificate: &mut bool,
    alert_received: &mut bool,
) {
    let mut inner: &(dyn std::error::Error + 'static) = match err.downcast_ref::<std::io::Error>() {
        Some(io_err) => io_err,
        None => return,
    };
    while let Some(io_err) = inner.downcast_ref::<std::io::Error>() {
        let Some(next) = io_err.get_ref() else {
            return;
        };
        note_tls_error(next, invalid_certificate, alert_received);
        inner = next;
    }
}