---
title: 'gamestream_client Identity and HTTP'
type: feature
ticket: 3
created: '2026-12-16'
status: built
baseline_revision: '93ebcbf5d70f435657b165cfef90825ea9772d0a'
route: 'full'
route_source: 'auto'
risk: 'medium'
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/initiative-remote-stream/architecture-remote-stream.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Traces:** R1

**Problem:** Later stories (pairing, session, launch) need a safe Rust layer over GameStream HTTP: a persistent client identity (cert/key + uniqueid) generated once and reloaded, a blocking HTTP client with mTLS and strict per-request server-certificate pinning (no accept-any fallback), and typed parsing of `/serverinfo` + `/applist`. None of this exists yet; `moonlight_sys` (story 1) provides only raw FFI.

**Approach:** New workspace member `gamestream_client` with one file per module: `lib.rs`, `error.rs` (thiserror enum), `identity.rs` (load-or-create keypair via `LiGenerateClientKeyPair`, 16-hex uniqueid, 0600 key file, per-host pinned cert store), `http.rs` (ureq blocking + rustls custom `ServerCertVerifier` that byte-compares the server cert against the pinned PEM; mTLS client cert from identity; `uniqueid`/`uuid` query params appended Moonlight-style), `host.rs` (`ServerInfo` + `App` parsed from XML with quick-xml, checking root `status_code`; `server_info` prefers HTTPS when a pinned cert exists, `app_list` is HTTPS-only). Tests use XML fixtures, tempdirs, and a local rustls TLS server fixture with rcgen-generated certs — never real hosts, never the real config dir.

## Boundaries & Constraints

**Always:**
- R1: identity generated once via `LiGenerateClientKeyPair(NULL)`, random 16-hex uniqueid, persisted under caller-supplied base dir (production `$XDG_CONFIG_HOME/project-x/gamestream/`, fallback `~/.config`); key file mode 0600; per-host pins at `hosts/<sanitized host>.crt`.
- Pinning is mandatory: accept only a server cert byte-equal to the pinned PEM (hostname ignored); no accept-any-cert path anywhere, including tests.
- HTTPS port: prefer `HttpsPort` from /serverinfo, default base − 5 (47984); plain HTTP base port default 47989.
- AGENTS.md: deps in member `Cargo.toml` only; one file per module in `gamestream_client/src/*.rs`; no `.unwrap()` in production code; `log` not `println!` in library crates; `license = "GPL-3.0-or-later"`.
- API is blocking, owned by the caller — never call from the winit event-loop thread (documented in lib.rs).

**Never:**
- No pairing (story 1.4), no launch/session (later stories).
- No edits to `~/.config/project-x/`, config.yaml, the AppImage, or anything on my-desktop.
- No CH9329/`input_forwarder` changes.
- Tests must not contact real hosts or touch the real config dir (tempdir only).

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| R1-1 | HAPPY_PATH identity create | empty tempdir base | `client.crt`, `client.key` (mode 0600), `uniqueid` (16 hex chars) written; reload returns identical identity | FFI failure or file I/O error → `Error::Identity` |
| R1-2 | HAPPY_PATH identity reload | identity exists | files re-parsed, same cert/key/uniqueid returned; nothing rewritten | corrupt file → structured error, no panic |
| R1-3 | EDGE_CASE pinned cert round-trip | save pin for host, reload | `hosts/<sanitized>.crt` PEM returned verbatim; host with `/` or `:` sanitized to safe filename | sanitize collision-free (non-alnum → `_`) |
| R1-4 | HAPPY_PATH /serverinfo parse | paired fixture XML | `ServerInfo { hostname, appversion, gfe_version, uniqueid, https_port, external_port, pair_status, currentgame, state, codec_mode_support, max_luma_pixels_hevc }` | missing optional fields → `None` |
| R1-5 | HAPPY_PATH /applist parse | fixture with multiple apps | `Vec<App { id, title, hdr_supported }>` in document order | empty list → empty vec |
| R1-6 | EDGE_CASE /serverinfo status_code | fixture with `status_code != 200` | structured `Error::ServerStatus { code, message }` | no partial ServerInfo |
| R1-7 | SECURE strict pinning | local rustls server with cert A, client pins cert B | handshake rejected; request fails with pin-mismatch error | never falls back to plain HTTP or accept-any |
| R1-8 | SECURE pin match | local rustls server with pinned cert | request succeeds, response parsed | — |
| R1-9 | EDGE_CASE query params | any request | `uniqueid=<id>&uuid=<random>` appended to existing query | invalid host/URI → `Error::Http` |
| R1-10 | SMOKE_TEST workspace | `make native-check`, `make native-test` | crate checks; all gamestream_client tests pass against fixtures + local TLS fixture | failing test fails the build |

</intent-contract>

## Code Map

- New: `gamestream_client/Cargo.toml`, `gamestream_client/src/{lib,error,identity,http,host}.rs`
- Modified: root `Cargo.toml` (workspace members += `gamestream_client`)
- Depends on: `moonlight_sys` (workspace path dep), `ureq` 3 (default-features off), `rustls` 0.23 (ring provider), `rustls-pki-types`, `quick-xml`, `thiserror`, `log`, `rand`; dev-deps: `rcgen`, `tempfile`, `rustls-pemfile`

## Tasks & Implementation Plan

- [x] Task 1: `git submodule update --init --recursive`; add crate skeleton + workspace member
- [x] Task 2: `error.rs` — thiserror enum covering identity, HTTP, TLS/pin, server status
- [x] Task 3: `identity.rs` — load-or-create + pinned cert store + tests (tempdir)
- [x] Task 4: `http.rs` — ureq agent + PinnedTlsConnector + PinningVerifier + tests
- [x] Task 5: `host.rs` — ServerInfo/App parsing + server_info/app_list + fixture tests
- [x] Task 6: local rustls TLS server fixture proving wrong-cert rejection and pin acceptance
- [x] Task 7: `make native-check` + `make native-test` green; review pass

## Acceptance Checklist (from story ACs)

- [x] Identity generated once, reloaded on restart; files created with correct permissions (0600 key)
- [x] /serverinfo + /applist parsed from XML fixtures (paired/unpaired, multiple apps, currentgame running)
- [x] Wrong server cert rejected (local TLS fixture); right cert accepted
- [x] Identity round-trip persists
- [x] No `.unwrap()` in production code; `log` not `println!`; one file per module
- [x] `make native-check` and `make native-test` pass

## Implementation Notes

- HTTP stack is reqwest 0.13 (blocking, `rustls-no-provider`, `tls_backend_preconfigured`), not ureq 3: ureq has no hook for a custom `ServerCertVerifier`. The invocation directed this and the architecture allows either. PEM parsing uses `rustls-pki-types`, so `rustls-pemfile` is not a dependency.
- R1-3 asks for both "non-alnum -> `_`" and a collision-free name, which a plain replacement cannot do. Each non-alphanumeric byte becomes `_` + two hex digits (`fd00::1` -> `fd00_3a_3a1.crt`); letters are lowercased.
- Every request builds its own client and TLS config (no pooling or resumption, which would skip the pin check). Redirects and environment proxies are disabled.
- For a pinned host with no known-good HTTPS port, plain `/serverinfo` is read only to discover `HttpsPort`; its body is never returned for that host.
- `Cargo.lock`: socket2 held at 0.6.3 and mio at 1.2.0 so the existing `libc` 0.2.186 pin did not move.
- Note left on entry 4: pairing requests already carry `uniqueid`/`uuid`, so pairing needs a send path that does not append them.

## Review Triage Log

### 2026-12-17 — Review pass
- verdicts: 8 findings — high 0, medium 1, low 5, false 2, maybe-false 0
- findings:
  - `[medium]` `[patch]` `server_info` replaced the HTTPS port that just worked with the advertised one — confirmed; behind a port forward the next request would fail. Deleted the overwrite and extended `pinned_host_uses_https_on_the_advertised_port` with a second request.
  - `[low]` `[reject]` Failure between the key and cert writes leaves a half-present keypair — real, but needs a crash or ENOSPC between two adjacent writes on first run; it fails loudly, and rollback or pair staging adds complexity.
  - `[low]` `[reject]` Missing `uniqueid` is regenerated beside an existing keypair — real only after manual deletion or a partial restore; Sunshine identifies clients by certificate, and the fix adds cross-file state checks.
  - `[low]` `[reject]` Mismatched cert and key pass `load_or_create` — needs a mixed restore or concurrent first runs; it still surfaces as structured `Error::Tls` on the first pinned request, and earlier detection adds validation code.
  - `[low]` `[reject]` Host names near the DNS length limit exceed NAME_MAX after escaping — unlikely for a LAN Sunshine host, and the fix needs a hashing or truncation scheme.
  - `[low]` `[reject]` One app with an empty `AppTitle` fails the whole list — Sunshine apps are named; skipping entries adds a partial-result policy.
  - `[false]` `[reject]` reqwest instead of the contract's ureq — no bad outcome: the invocation directed reqwest, the architecture allows it, and ureq cannot meet the mandatory pinning requirement. Recorded in Implementation Notes.
  - `[false]` `[reject]` Sanitized names differ from the literal "non-alnum -> `_`" — the same matrix row requires collision-free names, which the literal rule fails; nothing depends on the literal file name. Recorded in Implementation Notes.

## Auto Run Result

Status: built

**Summary:** New workspace crate `gamestream_client`: persistent client identity with per-host certificate pins, blocking mTLS HTTP client with strict pinning, and typed `/serverinfo` + `/applist` access.

**Files changed:**
- `gamestream_client/Cargo.toml` - crate manifest
- `gamestream_client/src/lib.rs` - module wiring, threading contract
- `gamestream_client/src/error.rs` - structured errors
- `gamestream_client/src/identity.rs` - load-or-create identity, pin store
- `gamestream_client/src/http.rs` - pinned-verifier HTTP/HTTPS client
- `gamestream_client/src/host.rs` - XML parsing and `HostClient`
- `gamestream_client/src/test_support.rs` - loopback HTTP and rustls test servers (test-only)
- `Cargo.toml`, `Cargo.lock` - workspace member and new dependencies
- `tickets.toml` - note for entry 4 (pairing)

**Review:** quick lens, 8 findings. 1 patch applied (medium), 0 deferred, 7 rejected (reasons in Review Triage Log).

**Follow-up review recommended:** false (patched: high 0, medium 1, low 0).

**Verification:** `make native-check` exit 0, no warnings. `make native-test` exit 0: 601 passed, 0 failed, 5 ignored; all 33 `gamestream_client` tests ran and passed.

**Residual risks:** Not exercised against a real Sunshine host (story 1.4 does that). Container build (`make check`) and `make appimage` were not run.
