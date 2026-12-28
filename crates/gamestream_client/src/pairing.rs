//! Sans-IO pairing state machine driver (moonlight-common-c).
//!
//! [`pair`] feeds [`HttpClient`] requests into `LiNextPairingStep` until the
//! state machine reports [`LI_PS_OK`] or a terminal negative status, then
//! persists the host certificate.
//!
//! # Contract (Limelight.h around `LiNextPairingStep`)
//!
//! - `LiNextPairingStep` populates `*nextRequest` only when it returns
//!   `LI_PS_SEND_REQ`; every request must be freed with
//!   `LiFreeHttpRequestData`.
//! - The previous response body is fed back via `prevBody`/`prevBodyLength`.
//!   A transport error is reported as `NULL`/`0`: the state machine then
//!   either emits an `/unpair` cleanup request (when pairing already
//!   started on the host) or returns `LI_PS_MISSING_RESP` directly.
//! - `timeoutMs == 0` means no timeout (pairing blocks while the user types
//!   the PIN into the host's web UI).
//! - Negative statuses are terminal; the last call returns them (after a
//!   deferred `/unpair` cleanup if one was issued).
//!
//! # Host certificate choice
//!
//! moonlight-common-c keeps the server certificate private (`ctx->serverCertPem`,
//! set from the server-certificate response and handed to the `/pair`
//! challenge request as `unverifiedCertPem`); there is no public getter.
//! This module therefore captures `unverifiedCertPem` from every HTTPS
//! request the state machine emits and persists the **last** one after
//! `LI_PS_OK` — the same value the host itself will see presented back, and
//! the choice Moonlight clients make. It is only trusted once pairing
//! completes, per the header contract.

use std::ffi::{CStr, CString};
use std::ptr;
use std::time::Duration;

use crate::error::{terminal_error, Error, PairError};
use crate::host::HostClient;
use crate::http::{HttpClient, PairRequest};
use crate::identity::ClientIdentity;

/// Outcome of [`pair`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairOutcome {
    /// The host is already paired with this client's certificate; nothing
    /// was sent.
    AlreadyPaired,
    /// Pairing completed and the host certificate was persisted.
    Paired,
}

/// Upper bound on state machine iterations. A successful pairing takes six
/// to eight requests; this only guards against a state machine bug looping
/// forever.
const MAX_STEPS: usize = 32;

/// Sunshine serves HTTPS five ports below plain HTTP (47984 vs 47989).
const HTTPS_PORT_OFFSET: u16 = 5;

/// Generates a fresh pairing PIN.
///
/// A PIN is valid for exactly one pairing attempt; generate a new one for
/// each retry.
pub fn generate_pin() -> Result<String, PairError> {
    // SAFETY: `LiGeneratePairingPin` takes no arguments and returns either
    // NULL or a freshly allocated NUL-terminated string owned by the caller.
    let raw = unsafe { moonlight_sys::LiGeneratePairingPin() };
    if raw.is_null() {
        return Err(PairError::Failed(
            "could not generate a pairing PIN (LiGeneratePairingPin returned NULL)".to_owned(),
        ));
    }
    // SAFETY: `raw` points to a NUL-terminated string owned by this caller
    // until it is passed to `LiFreePairingPin`.
    let pin = unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned();
    // SAFETY: `raw` was returned by `LiGeneratePairingPin` and not yet freed.
    unsafe { moonlight_sys::LiFreePairingPin(raw) };
    Ok(pin)
}

/// Drives the Sans-IO pairing state machine against `host`.
///
/// `host` is a bare host name or IP literal (no port); `http_port` is the
/// plain HTTP port (the HTTPS port is [`HTTPS_PORT_OFFSET`] below it).
/// `pin` must come from [`generate_pin`] and is valid for one attempt only.
/// `device_name` is the name the host shows for this client; the state
/// machine falls back to its default for names it considers invalid.
/// `progress` receives human-readable status lines (never the query string,
/// which contains the PIN hash).
///
/// Returns [`PairOutcome::AlreadyPaired`] without sending anything when the
/// host has a pinned certificate for this client and reports itself paired.
pub fn pair(
    client: &HttpClient,
    identity: &ClientIdentity,
    host: &str,
    http_port: u16,
    pin: &str,
    device_name: &str,
    mut progress: impl FnMut(&str),
) -> Result<PairOutcome, PairError> {
    if already_paired(identity, host, http_port) {
        return Ok(PairOutcome::AlreadyPaired);
    }

    let https_port = http_port
        .checked_sub(HTTPS_PORT_OFFSET)
        .filter(|port| *port != 0)
        .ok_or_else(|| {
            PairError::Failed(format!(
                "HTTP port {http_port} leaves no room for the HTTPS port"
            ))
        })?;

    // The config C strings only need to live during `LiAllocatePairingContext`,
    // which duplicates everything it keeps (Pairing.c strdups pin, cert, key,
    // unique id, and device name).
    let ctx = {
        let pin = CString::new(pin)
            .map_err(|_| PairError::Failed("the PIN contains a NUL byte".to_owned()))?;
        let cert_pem = CString::new(identity.client_cert_pem())
            .map_err(|_| PairError::Failed("the client certificate contains a NUL byte".to_owned()))?;
        let key_pem = CString::new(identity.client_key_pem())
            .map_err(|_| PairError::Failed("the client key contains a NUL byte".to_owned()))?;
        let unique_id = CString::new(identity.unique_id())
            .map_err(|_| PairError::Failed("the client unique id contains a NUL byte".to_owned()))?;
        let device_name = CString::new(device_name)
            .map_err(|_| PairError::Failed("the device name contains a NUL byte".to_owned()))?;

        // `appVersion` stays NULL so the state machine runs its initial
        // `/serverinfo` request (GFE/Sunshine detection) — the standard path
        // for third-party clients.
        let config = moonlight_sys::PAIRING_CONFIG {
            pin: pin.as_ptr(),
            clientCertPem: cert_pem.as_ptr(),
            clientKeyPem: key_pem.as_ptr(),
            uniqueId: unique_id.as_ptr(),
            clientDeviceName: device_name.as_ptr(),
            appVersion: ptr::null(),
            // The library's optional server identity check stays off: with no
            // expected ID, pairing and the pinned certificate are as before.
            expectedServerId: ptr::null(),
            serverAddress: ptr::null(),
            httpsPort: 0,
        };
        // SAFETY: `config` borrows the CStrings above, all alive here; the
        // returned context is freed by `ContextGuard`.
        let ctx = unsafe { moonlight_sys::LiAllocatePairingContext(&config) };
        if ctx.is_null() {
            return Err(PairError::Failed(
                "could not allocate a pairing context (check the PIN, client certificate, and unique id)"
                    .to_owned(),
            ));
        }
        ContextGuard(ctx)
    };

    let mut prev_body: Vec<u8> = Vec::new();
    let mut last_https_cert: Option<Vec<u8>> = None;
    let mut transport_error: Option<Error> = None;

    for _ in 0..MAX_STEPS {
        let (body_ptr, body_len) = if prev_body.is_empty() {
            (ptr::null(), 0)
        } else {
            (prev_body.as_ptr(), prev_body.len())
        };
        let mut raw: moonlight_sys::PHTTP_REQUEST_DATA = ptr::null_mut();
        // SAFETY: `ctx.0` is a live pairing context; `raw` is initialized by
        // the callee (it sets `*nextRequest = NULL` on entry); `prev_body`
        // (when non-empty) is valid for `body_len` bytes and outlives the call.
        let status = unsafe { moonlight_sys::LiNextPairingStep(ctx.0, &mut raw, body_ptr, body_len) };

        if raw.is_null() {
            // Terminal status, or a step that needs no request: finish.
            return finish(status, last_https_cert, transport_error, identity, host);
        }

        let request = {
            // SAFETY: `raw` points to a live `HTTP_REQUEST_DATA` owned by the
            // state machine; `take_request` copies every field before it is
            // freed below.
            let copied = unsafe { take_request(&*raw) };
            // SAFETY: `raw` was allocated by the state machine and not yet freed.
            unsafe { moonlight_sys::LiFreeHttpRequestData(raw) };
            copied?
        };

        if request.use_https {
            if let Some(pem) = &request.unverified_cert_pem {
                last_https_cert = Some(pem.clone());
            }
        }

        // Progress lines must never include the query string: it carries the
        // PIN hash.
        progress(&format!("contacting {host} ({})", request.path));

        let pair_req = PairRequest {
            path: &request.path,
            query: request.query.as_deref(),
            use_https: request.use_https,
            unverified_cert_pem: request.unverified_cert_pem.as_deref(),
            timeout: request.timeout,
            post: request
                .post
                .as_ref()
                .map(|(content_type, body)| (content_type.as_str(), body.as_slice())),
        };
        match client.send_pair_request(host, http_port, https_port, &pair_req) {
            Ok(body) => prev_body = body,
            Err(e) => {
                // Per the header contract, report the transport error as a
                // missing response (NULL/0). Keep the first one so a terminal
                // MISSING_RESP/FAILED can be mapped back to the real cause.
                transport_error.get_or_insert(e);
                prev_body.clear();
            }
        }
    }

    Err(PairError::Failed(format!(
        "pairing did not finish within {MAX_STEPS} steps"
    )))
}

/// Frees the pairing context on scope exit, including on early returns.
struct ContextGuard(moonlight_sys::PPAIRING_CONTEXT);

impl Drop for ContextGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the context was allocated by `LiAllocatePairingContext`
            // and is freed exactly once here; the callee accepts NULL.
            unsafe { moonlight_sys::LiFreePairingContext(self.0) };
        }
    }
}

/// An HTTP request copied out of the state machine's transient
/// `HTTP_REQUEST_DATA`. All fields are owned, so the C copy can be freed
/// immediately after the copy.
#[derive(Debug)]
struct OwnedRequest {
    path: String,
    query: Option<String>,
    use_https: bool,
    unverified_cert_pem: Option<Vec<u8>>,
    timeout: Option<Duration>,
    post: Option<(String, Vec<u8>)>,
}

/// Copies the fields of a `HTTP_REQUEST_DATA` into owned Rust values.
///
/// # Safety
///
/// `raw` must point to a live `HTTP_REQUEST_DATA` allocated by the state
/// machine; all `const char*` fields must be NULL or NUL-terminated, and
/// `postBody` must point to `postBodyLength` readable bytes.
unsafe fn take_request(raw: &moonlight_sys::HTTP_REQUEST_DATA) -> Result<OwnedRequest, PairError> {
    // SAFETY: guaranteed by the caller.
    unsafe {
        if raw.path.is_null() {
            return Err(PairError::Failed(
                "pairing state machine emitted a request with no path".to_owned(),
            ));
        }
        let path = CStr::from_ptr(raw.path).to_string_lossy().into_owned();

        let query = if raw.query.is_null() {
            None
        } else {
            Some(CStr::from_ptr(raw.query).to_string_lossy().into_owned())
        };

        let use_https = raw.useHttps;

        let unverified_cert_pem = if raw.unverifiedCertPem.is_null() {
            None
        } else {
            Some(CStr::from_ptr(raw.unverifiedCertPem).to_bytes().to_vec())
        };

        // 0 means "no timeout" — e.g. while the user types the PIN.
        let timeout = if raw.timeoutMs == 0 {
            None
        } else {
            Some(Duration::from_millis(u64::from(raw.timeoutMs)))
        };

        let post = if raw.postBody.is_null() || raw.postBodyLength == 0 {
            None
        } else {
            // SAFETY: postBody points to postBodyLength readable bytes.
            let body = std::slice::from_raw_parts(raw.postBody, raw.postBodyLength).to_vec();
            let content_type = if raw.contentType.is_null() {
                "application/octet-stream".to_owned()
            } else {
                CStr::from_ptr(raw.contentType).to_string_lossy().into_owned()
            };
            Some((content_type, body))
        };

        Ok(OwnedRequest {
            path,
            query,
            use_https,
            unverified_cert_pem,
            timeout,
            post,
        })
    }
}

/// Maps the state machine's terminal status to a result, persisting the
/// host certificate on success.
fn finish(
    status: i32,
    last_https_cert: Option<Vec<u8>>,
    transport_error: Option<Error>,
    identity: &ClientIdentity,
    host: &str,
) -> Result<PairOutcome, PairError> {
    if status == moonlight_sys::LI_PS_OK as i32 {
        let pem = last_https_cert.ok_or_else(|| {
            PairError::Failed(
                "pairing completed but no server certificate was captured".to_owned(),
            )
        })?;
        identity.save_pinned_cert(host, &pem)?;
        return Ok(PairOutcome::Paired);
    }
    // A missing/failed response is what the state machine reports when the
    // caller passed NULL/0 after a transport error; surface the real cause.
    if let Some(e) = transport_error {
        if matches!(
            status,
            moonlight_sys::LI_PS_MISSING_RESP | moonlight_sys::LI_PS_FAILED
        ) {
            return Err(PairError::Http(e));
        }
    }
    Err(terminal_error(status))
}

/// Returns true when the host already has a pinned certificate for this
/// client and reports itself paired. Any failure (missing cert, unreachable
/// host, parse error) counts as "not paired" and pairing proceeds.
pub fn already_paired(identity: &ClientIdentity, host: &str, http_port: u16) -> bool {
    let Ok(Some(_pinned)) = identity.load_pinned_cert(host) else {
        return false;
    };
    match HostClient::new(identity, host, http_port) {
        Ok(mut host_client) => host_client
            .server_info()
            .map(|info| info.pair_status)
            .unwrap_or_else(|e| {
                log::debug!("pair: server_info failed for {host}: {e}");
                false
            }),
        Err(e) => {
            log::debug!("pair: could not reach {host} for the already-paired check: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{self as support, TestResult};

    #[test]
    fn take_request_copies_all_fields() {
        let path = CString::new("/pair").expect("test string");
        let query = CString::new("uniqueid=abc&uuid=def").expect("test string");
        let cert = CString::new("-----BEGIN CERTIFICATE-----\nxx\n-----END CERTIFICATE-----\n")
            .expect("test string");
        let content_type = CString::new("application/octet-stream").expect("test string");
        let body = [0x01u8, 0x02, 0x03];
        let raw = moonlight_sys::HTTP_REQUEST_DATA {
            path: path.as_ptr(),
            query: query.as_ptr(),
            useHttps: true,
            unverifiedCertPem: cert.as_ptr(),
            timeoutMs: 5000,
            contentType: content_type.as_ptr(),
            postBody: body.as_ptr(),
            postBodyLength: body.len(),
        };
        let req = unsafe { take_request(&raw) }.expect("request should copy");
        assert_eq!(req.path, "/pair");
        assert_eq!(req.query.as_deref(), Some("uniqueid=abc&uuid=def"));
        assert!(req.use_https);
        assert_eq!(req.unverified_cert_pem.as_deref(), Some(&cert.to_bytes()[..]));
        assert_eq!(req.timeout, Some(Duration::from_secs(5)));
        let (ct, bytes) = req.post.expect("post body");
        assert_eq!(ct, "application/octet-stream");
        assert_eq!(bytes, vec![0x01u8, 0x02, 0x03]);
    }

    #[test]
    fn take_request_zero_timeout_means_no_timeout() {
        let path = CString::new("/pair").expect("test string");
        let raw = moonlight_sys::HTTP_REQUEST_DATA {
            path: path.as_ptr(),
            query: ptr::null(),
            useHttps: false,
            unverifiedCertPem: ptr::null(),
            timeoutMs: 0,
            contentType: ptr::null(),
            postBody: ptr::null(),
            postBodyLength: 0,
        };
        let req = unsafe { take_request(&raw) }.expect("request should copy");
        assert_eq!(req.timeout, None);
        assert_eq!(req.query, None);
        assert_eq!(req.unverified_cert_pem, None);
        assert_eq!(req.post, None);
        assert!(!req.use_https);
    }

    #[test]
    fn take_request_rejects_a_null_path() {
        let raw = moonlight_sys::HTTP_REQUEST_DATA {
            path: ptr::null(),
            query: ptr::null(),
            useHttps: false,
            unverifiedCertPem: ptr::null(),
            timeoutMs: 0,
            contentType: ptr::null(),
            postBody: ptr::null(),
            postBodyLength: 0,
        };
        let result = unsafe { take_request(&raw) };
        assert!(matches!(result, Err(PairError::Failed(_))), "{result:?}");
    }

    #[test]
    fn take_request_null_content_type_defaults_to_octet_stream() {
        let path = CString::new("/pair").expect("test string");
        let body = [0xFFu8];
        let raw = moonlight_sys::HTTP_REQUEST_DATA {
            path: path.as_ptr(),
            query: ptr::null(),
            useHttps: false,
            unverifiedCertPem: ptr::null(),
            timeoutMs: 0,
            contentType: ptr::null(),
            postBody: body.as_ptr(),
            postBodyLength: body.len(),
        };
        let req = unsafe { take_request(&raw) }.expect("request should copy");
        let (ct, bytes) = req.post.expect("post body");
        assert_eq!(ct, "application/octet-stream");
        assert_eq!(bytes, vec![0xFFu8]);
    }

    #[test]
    fn driver_sends_serverinfo_and_reports_an_invalid_response() -> TestResult {
        let (_dir, identity) = support::identity()?;
        let client = HttpClient::new(&identity)?;
        // The fixture answers every request with "<ok/>", which has no
        // <status> tag, so the state machine stops with LI_PS_INVALID_RESP
        // right after the initial /serverinfo request.
        let server = support::http_server("200 OK", "", "<ok/>")?;

        let mut progress_lines = Vec::new();
        let result = pair(
            &client,
            &identity,
            "127.0.0.1",
            server.port,
            "1234",
            "Pouncelot",
            |line| progress_lines.push(line.to_owned()),
        );
        assert!(matches!(result, Err(PairError::InvalidResponse)), "{result:?}");

        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0].starts_with("GET /serverinfo?uniqueid="),
            "{requests:?}"
        );
        // Progress lines must never leak the query: it carries identifiers.
        assert!(
            progress_lines.iter().all(|line| !line.contains("uniqueid")),
            "{progress_lines:?}"
        );
        Ok(())
    }
}