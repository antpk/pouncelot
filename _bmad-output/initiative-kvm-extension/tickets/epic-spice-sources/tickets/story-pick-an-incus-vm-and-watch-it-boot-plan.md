---
title: 'Pick an Incus VM and watch it boot'
type: feature
ticket: 3
created: '2026-12-22'
status: ready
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
- The server's certificate must equal the one in `servercerts/<remote>.crt`; without that file, normal web certificate checks apply.
- The bridge socket is in a new folder with mode 0700 under `XDG_RUNTIME_DIR` (else the temp folder), deleted when the session ends.
- Only reading calls and `POST …/console` are ever made.

**Never:**
- `force`, starting, stopping or changing a VM, or calling the `incus` command.
- Trusting a new server, OIDC login, `unix://` remotes, containers. Such remotes are listed with the reason they cannot be used.
- Writing anything in `~/.config/incus`.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected | Error handling |
|----|----------|---------------|----------|----------------|
| N1 | Read remotes | `config.yml` with an `incus` TLS remote, `images` (simplestreams), `local` (`unix://`) | One usable remote; `local` shown as not supported; image servers left out | — |
| N2 | No Incus files | Folder or `config.yml` missing | Picker says no Incus servers are set up on this machine | — |
| N3 | `INCUS_CONF` set | | That folder is used | — |
| N4 | List VMs | | Name, project and state of every virtual machine the certificate may see, sorted by name; containers left out | One server failing does not hide the others |
| N5 | Server unreachable, certificate changed, access refused | | A message for each, naming the remote | — |
| F1 | Config | `spice: { incus: { remote, project, instance } }` | Loads and round-trips; `project` defaults to `default` | — |
| F2 | Both routes, or `ca_file`, `port` or `login` with `incus` | | Validation error with the field path | — |
| F3 | Pick in Settings | Click a VM | A source with the VM's name and a stable id | Already added: said so, no copy |
| F4 | Refresh, or panel closed while listing | | New list; a late answer for a closed or older request is dropped | — |
| O1 | Open a running VM | | Picture from the current screen | — |
| O2 | VM stopped | | "VM is stopped", tried again every 2 s, so that its start is caught at the firmware | Never parked |
| O3 | VM starts or restarts | | Reconnects and shows firmware, boot loader, desktop; keys work there, none stuck | — |
| O4 | Console in use | Server answers that the console is already connected | "Console is in use by another viewer", tried again every 10 s | Never `force` |
| O5 | Another viewer takes over | The session ends within 5 s of its first picture, twice in a row | As O4, instead of a fight for the console | — |
| O6 | Access refused, no such VM | 403, 404 | "Incus refused access", "VM not found"; parked | — |
| O7 | Control websocket closes | | The session ends and is opened again | — |
| O8 | Drop or switch away | | All websockets closed, socket folder gone, no thread left | — |
| O9 | Slow or silent server | | Each step has a 10 s limit; switching away is immediate | — |

</frozen-after-approval>

## Findings (read-only look at the owner's server and the spike, 2026-12-22)

- Server 7.8, client files `client.crt`, `client.key`, `config.yml`, `servercerts/my-incus-host.crt`. In `config.yml` a remote has `addr`, `protocol`, `auth_type`, `project`, `public`.
- `GET /1.0/instances?recursion=1&all-projects=true` gives `type` (`virtual-machine`), `name`, `project`, `status`, `status_code` (103 running, 102 stopped).
- Opening: `POST /1.0/instances/{name}/console?project=…` with `{"type":"vga","width":0,"height":0}` returns an operation; `metadata.metadata.fds` has the secrets `"0"` and `"control"`. Websocket: `wss://{host}/1.0/operations/{id}/websocket?secret=…`. The control one must stay open for the whole session; each SPICE channel opens one more with secret `"0"`. Working code: `spike-spice/src/bridge.rs`.
- Error texts in `incusd` 7.8: "Instance is not running", "This console is already connected". Match on them without regard to case, and on the HTTP code first.
- `Session::set_unix_path` makes the library use a local socket for every channel; no TLS or password then.

## Tasks & Acceptance

- [ ] 1. `incus_client` crate: `files.rs` (N1-N3, F2 key material), `api.rs` (list, open; errors as an enum: `Unreachable`, `Certificate`, `Refused`, `NotFound`, `Stopped`, `InUse`, `Protocol`), rustls with ring, `tokio-tungstenite`. A fake Incus server for tests (TLS, client certificate required, list, console, websockets) in `tests/fake_incus/mod.rs`. N4, N5, O2, O4, O6, O9, and a test that no error or log holds a secret.
- [ ] 2. `bridge.rs`: private socket, one websocket per accepted connection, control websocket held; `Drop` ends everything (O7, O8). Test with the fake server in front of an echo socket.
- [ ] 3. `spice_client`: `endpoint: Tcp { .. } | Unix(PathBuf)`. QEMU test (ignored): the fake Incus server in front of a real QEMU `-spice unix=on` console; picture, key press, close.
- [ ] 4. Config (F1, F2), `network_source_key` for an Incus route, and the capture thread: open the console on a worker, then the driver; O1-O6 decisions with tests, new statuses `VmStopped`, `ConsoleInUse`, `VmNotFound`.
- [ ] 5. Settings picker (F3, F4), listing on a worker, and the read-only editor block for such a source.
- [ ] 6. End to end (ignored): fake server and QEMU through the capture path; QEMU killed and started again for O3 with a key held.

**Acceptance:** all tests pass. The owner's own server is used for reading only until the owner agrees to a console test.

## Change Log
