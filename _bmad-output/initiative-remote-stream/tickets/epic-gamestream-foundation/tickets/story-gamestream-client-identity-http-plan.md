---
title: 'gamestream_client Identity and HTTP'
type: feature
ticket: 3
created: '2026-12-16'
status: in-progress
baseline_revision: '539aa6cabb52b956ec35b7de3b1fc7cd51320ac3'
route: 'full'
route_source: 'auto'
risk: 'medium'
review: quick
review_source: pinned
lenses_ran: []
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

- [ ] Task 1: `git submodule update --init --recursive`; add crate skeleton + workspace member
- [ ] Task 2: `error.rs` — thiserror enum covering identity, HTTP, TLS/pin, server status
- [ ] Task 3: `identity.rs` — load-or-create + pinned cert store + tests (tempdir)
- [ ] Task 4: `http.rs` — ureq agent + PinnedTlsConnector + PinningVerifier + tests
- [ ] Task 5: `host.rs` — ServerInfo/App parsing + server_info/app_list + fixture tests
- [ ] Task 6: local rustls TLS server fixture proving wrong-cert rejection and pin acceptance
- [ ] Task 7: `make native-check` + `make native-test` green; review pass

## Acceptance Checklist (from story ACs)

- [ ] Identity generated once, reloaded on restart; files created with correct permissions (0600 key)
- [ ] /serverinfo + /applist parsed from XML fixtures (paired/unpaired, multiple apps, currentgame running)
- [ ] Wrong server cert rejected (local TLS fixture); right cert accepted
- [ ] Identity round-trip persists
- [ ] No `.unwrap()` in production code; `log` not `println!`; one file per module
- [ ] `make native-check` and `make native-test` pass