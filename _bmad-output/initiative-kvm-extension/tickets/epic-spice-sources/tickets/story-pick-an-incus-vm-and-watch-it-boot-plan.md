---
title: 'Pick an Incus VM and watch it boot'
type: feature
ticket: 3
created: '2026-12-22'
status: in-progress
baseline_revision: ''
route: full
route_source: pinned
risk: medium
review: ''
context: [AGENTS.md, _bmad-output/initiative-kvm-extension/tickets/epic-spice-sources/epic-spice-sources.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** E10-REQ-08, 09, 10, INV-1, INV-3, INV-6

**Problem:** Incus VMs offer their screen only through the Incus API, so a SPICE source by address cannot reach them.

**Approach:** A new crate `incus_client` reads this machine's Incus client files, lists VMs and opens a VM's console. The console becomes a private Unix socket: each connection accepted on it is carried over one websocket. The SPICE driver only learns to connect to a Unix socket (`SpiceTarget.endpoint`), so it still knows nothing about Incus. Settings gets a VM picker, and the capture thread opens the console before starting the driver.

## Boundaries & Constraints

**Always:**
- INV-1 — file reads and network calls run on worker threads, never on the event loop.
- INV-3 — the client key, the operation secret and the websocket address with the secret in it never reach logs, errors or the overlay.
- INV-6 — `spice_client` does not depend on `incus_client`.
- The server's certificate must equal the one in `servercerts/<remote>.crt`; only when that file does not exist do normal web certificate checks apply. An empty or damaged file is an error.
- The bridge socket is in a new folder with mode 0700 under `XDG_RUNTIME_DIR` (else the temp folder), deleted when the session ends.
- Only reading calls and `POST …/console` are ever made.

**Never:**
- `force`, starting, stopping or changing a VM, or calling the `incus` command.
- Trusting a new server, OIDC login, `unix://` remotes, containers. Such remotes are listed with the reason they cannot be used.
- Writing anything in `~/.config/incus`.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected | Error handling |
|----|----------|---------------|----------|----------------|
| N1 | Read remotes | `config.yml` with an `incus` TLS remote, `images` (simplestreams), `local` (`unix://`), one with `auth_type: oidc`, one `public: true` | The TLS remote is usable; `local` and the OIDC one are shown with the reason they are not; image and public servers left out | — |
| N2 | No Incus files | Folder or `config.yml` missing | Picker says no Incus servers are set up on this machine | — |
| N3 | `INCUS_CONF` set | | That folder is used | — |
| N4 | List VMs | | Name, project and state of every virtual machine the certificate may see, sorted by name; containers left out | One server failing does not hide the others |
| N5 | Server unreachable, certificate changed, access refused | | A message for each, naming the remote | — |
| F1 | Config | `spice: { incus: { remote, project, instance } }` | Loads and round-trips; `project` defaults to `default` | — |
| F2 | Both routes, or `ca_file`, `port`, `tls_port` or `login: password` with `incus` | | Validation error with the field path | — |
| F3 | Pick in Settings | Click a VM | A source with the VM's name and a stable id | Already added: said so, no copy |
| F4 | Refresh, or panel closed while listing | | New list; a late answer for a closed or older request is dropped | — |
| O1 | Open a running VM | | Picture from the current screen | — |
| O2 | VM stopped, or paused | | "VM is stopped" / "VM is paused", tried again every 2 s, so that its start is caught at the firmware. The text stays while waiting | Never parked |
| O3 | VM starts or restarts | | Reconnects and shows firmware, boot loader, desktop; keys work there, none stuck | — |
| O4 | Console in use | Server answers that the console is already connected | "Console is in use by another viewer", tried again every 10 s. Within 5 s of the end of our own session: every 500 ms, showing "Connecting…", since it is our own old console | Never `force` |
| O5 | Console keeps closing | Two sessions in a row end within 5 s of their first picture, without O4 or O2 between them | "Console keeps closing", parked until the source is selected again. The count starts again after a session of 5 s or a switch | — |
| O6 | Access refused, no such VM | 403, 404 | "Incus refused access", "VM not found"; parked | — |
| O7 | Control websocket closes | | The session ends and is opened again | — |
| O8 | Drop or switch away | A key is held | The SPICE driver goes first; the bridge then passes on what is still in its sockets, closes data and control websockets, and removes the folder: 1 s at most, on its own thread | — |
| O10 | A data websocket is refused after the console opened | | The bridge's error decides the status, not the "connection lost" the SPICE driver sees | As O6 |
| O9 | Slow or silent server | | Each step has a 10 s limit; switching away is immediate | — |

</frozen-after-approval>

## Findings (read-only look at the owner's server and the spike, 2026-12-22)

- Server 7.8, client files `client.crt`, `client.key`, `config.yml`, `servercerts/my-incus-host.crt`. In `config.yml` a remote has `addr`, `protocol`, `auth_type`, `project`, `public`.
- `GET /1.0/instances?recursion=1&all-projects=true` gives `type` (`virtual-machine`), `name`, `project`, `status`, `status_code` (103 running, 102 stopped).
- Opening: `POST /1.0/instances/{name}/console?project=…` with `{"type":"vga","width":0,"height":0}` returns an operation; `metadata.metadata.fds` has the secrets `"0"` and `"control"`. Websocket: `wss://{host}/1.0/operations/{id}/websocket?secret=…`. The control one must stay open for the whole session; each SPICE channel opens one more with secret `"0"`. Working code: `spike-spice/src/bridge.rs`.
- Error texts in `incusd` 7.8: "Instance is not running", "This console is already connected". Also "Instance is frozen". All three come with HTTP 400 or 500, so the text decides; compare without regard to case.
- Checked in the Incus source (`cmd/incusd/instance_console.go`): a second console is refused for as long as the first operation runs, our own included. Taking over needs `force`, so nobody can take the console from us without it. The operation waits 10 s for the websockets.
- **Do not copy from `bridge.rs`:** `split(':')` on the address (breaks IPv6), `.remove(0)` and `.unwrap()` (abort in release), no project in the path, no check of the HTTP status, `eprintln!`, tasks that nobody ends.
- `tungstenite` logs the whole handshake request, secret included, at trace level.
- `reqwest` hides certificate errors in the source chain of its error: walk it to tell `Certificate` from `Unreachable`.
- Library: with a Unix path, `secure-channels` must stay unset; `SPICE_PROXY` from the environment is applied even then, so set an empty proxy.
- `Session::set_unix_path` makes the library use a local socket for every channel; no TLS or password then.

## Tasks & Acceptance

- [x] 1a. Crate `incus_client`, `files.rs`: N1-N3; the address parsed with `url` (IPv6, missing port); certificate file rules.
- [x] 1b. `tests/fake_incus/mod.rs`: TLS with a required client certificate (`rcgen`), list, console, websockets; refuses a second console until the control websocket has closed.
- [x] 1c. `api.rs`, list and pinning: N4, N5; right pin, wrong pin, damaged pin file, no pin file.
- [x] 1d. `api.rs`, open: errors `Unreachable`, `Certificate`, `Refused`, `NotFound`, `Stopped`, `Paused`, `InUse`, `Protocol`; name and project percent-encoded; O2, O4, O6, O9. Hand-written `Debug` where secrets live; server bodies and websocket addresses never go into an error. In `main`, `tungstenite` and `tokio_tungstenite` are held at `Info` whatever `RUST_LOG` says. Test at trace level that no secret or key appears.
- [x] 2. `bridge.rs`: folder made at once with mode 0700, path under 100 bytes; one websocket per connection; first error kept in a shared slot; O7, O8 with a slow websocket (all bytes written before the close arrive), O10. Its runtime ends with `shutdown_background()`.
- [ ] 3. `spice_client`: `endpoint: Tcp { .. } | Unix(PathBuf)`; for `Unix` no secure channels, password or CA, empty proxy, path must be UTF-8 and under 100 bytes, and an `ErrorConnect` without text is `ConnectionLost`, not `EncryptionRequired`. QEMU test (ignored): the fake server in front of a real QEMU `-spice unix=on`.
- [x] 4a. Config (F1, F2), source key for an Incus route, statuses `VmStopped`, `VmPaused`, `ConsoleInUse`, `ConsoleKeepsClosing`, `VmNotFound`, `IncusRefused` in `network_status.rs` and `overlay.rs`.
- [x] 4b. `cli_interface/src/incus_wait.rs`, pure decisions with the time as an argument: what a failed opening means (wait 2 s as stopped or paused; wait 10 s as in use, or 500 ms as "Connecting…" within 5 s of the end of our own session on that VM; or end the session with a status), and the count for O5.
- [x] 4c. `cli_interface/src/incus_feed.rs`, a capture provider: a worker thread opens the bridge, waits and asks again as 4b says, then starts the `SpiceProvider` on the bridge's socket. Until then the provider has no frame, so the capture loop, its switch and its shutdown work as for any quiet source. Dropping it cancels the wait at once, drops the SPICE provider before the bridge, and closes a console that opens too late. Tests with a fake opener: switch away from a silent server and back within 300 ms; stopped for a while, still asked every 2 s.
- [x] 4d. `main.rs`: the provider is used for an Incus route, its waiting status is published from the idle branch, a bridge error decides the end of the session before the SPICE driver's. Tests: O1-O10 through the capture path with the fake server.
- [x] 5. Settings picker (F3, F4), listing on a worker, and the read-only editor block for such a source.
- [ ] 6. End to end (ignored): fake server and QEMU through the capture path; QEMU killed and started again for O3 with a key held.

**Acceptance:** all tests pass. The owner's own server is used for reading only until the owner agrees to a console test.

## Change Log

- 2026-12-22: Helium and Opus plan reviews folded in; the rule for a second console checked in the Incus source.
- 2026-12-23: waiting for a VM moved from the capture loop's backoff (`RetryEvery`) into the provider, so the capture loop stays nearly unchanged; 4b-4c rewritten as 4b-4d.
- 2026-12-23, after the reviews: a console in use counts as our own while one of ours is being asked for, is open, or ended less than 5 s ago (12 s when the opening failed half way), instead of only 5 s after a session. A bridge error decides the end only when no picture ever came and the SPICE driver has no reason to stop for good. Console connections use TCP keepalive (about 15 s). Quitting waits up to 1 s for a console to end.
