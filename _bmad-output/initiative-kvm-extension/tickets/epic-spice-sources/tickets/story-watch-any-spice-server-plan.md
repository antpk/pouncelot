---
title: 'Watch any SPICE server'
type: feature
ticket: 2
created: '2026-12-22'
status: ready
baseline_revision: ''
route: full
route_source: pinned
risk: medium
review: ''
context: [AGENTS.md, _bmad-output/initiative-kvm-extension/tickets/epic-spice-sources/epic-spice-sources.md, _bmad-output/initiative-kvm-extension/tickets/epic-vnc-sources/tickets/story-watch-a-vnc-machine-plan.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** E10-REQ-01, 02, 03, 04, 07, INV-1, INV-3, INV-4, INV-6

**Problem:** The SPICE driver (10.4) cannot be reached from the app.

**Approach:** A `spice:` source block and `SourceKind::Spice`, opened, reconnected and reported on exactly as VNC sources are (story 9.2). The capture thread's VNC-only session state becomes state for "driver sources", so the lessons in 9.2 rows A, D and P are shared, not copied. Settings and the welcome page get a SPICE choice, with an editor that reuses the VNC password section. View only: input is 10.5.

## Boundaries & Constraints

**Always:**
- INV-1 — the store, file and network calls stay off the event-loop thread.
- INV-3 — no password in `config.yaml`, logs, errors or the overlay. The block refuses unknown keys, so `password:` cannot slip in.
- INV-4 — configs with only cards, GameStream or VNC load and behave as before. VNC behaviour does not change: its existing tests pass with at most mechanical edits.
- Every kind decision stays an exhaustive `match` on `SourceKind`.
- With a TLS port set, the connection is encrypted or it fails. The editor says which it is.

**Never:**
- Keyboard or mouse input: a SPICE source is see-only until 10.5.
- An `incus:` route (10.3), `.vv` files, sound, clipboard.
- A way to accept an untrusted certificate with a click. The user points to the CA file.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected | Error handling |
|----|----------|---------------|----------|----------------|
| F1 | Config | `spice: { host, port, tls_port, ca_file, login: none or password }` | Loads; round trip keeps it | Unknown key: error naming the source |
| F2 | Bad config | No host; neither port nor TLS port; a port of 0; `ca_file` without `tls_port`; `spice` next to another kind | Validation error with the field path | — |
| F3 | Add in Settings | Add source > SPICE, host, port (5900 offered) | Source in the list and in `config.yaml` | Blank host refused |
| F4 | Add on the welcome page | Kind SPICE | As VNC there, default port 5900 | — |
| F5 | Edit | Port, TLS port, CA file, login, password | Saved; a change of endpoint, TLS, CA file or login restarts the feed | — |
| F6 | Remove | Source with a password | Password removed on save, as VNC | — |
| S1 | Select | Server reachable | "Connecting…", then the picture, then "Streaming" once | — |
| S2 | Unreachable | | "Host unreachable"; retries with backoff; switching away works at once | — |
| S3 | No password saved, or none set and the server wants one | | `PasswordNeeded`, parked; saving the password retries | — |
| S4 | Wrong password | | "Login refused — check the password", parked | — |
| S5 | Untrusted certificate | Other CA, none for a private CA, wrong name | "Certificate not trusted — check the CA file", parked | Log says what failed |
| S6 | CA file missing or unreadable | | "Certificate not trusted — check the CA file", parked; the editor shows the path problem | Log names the path |
| S7 | Not a SPICE server | | "Stream failed: the host sent an invalid protocol response", retried | — |
| S8 | Server stops and starts | | Reconnects by itself; backoff resets after the first picture | — |
| S10 | Server demands encryption | Only the plain port is set | "Server requires encryption — set the TLS port", parked | — |
| S9 | Screen changes size | | Picture follows | — |
| A1 | AppImage | Clean container | Starts and shows the test server; licence files present | — |
| A2 | Host plugins | AppImage on a host with its own GIO modules and GStreamer plugins | They are not loaded into the process | — |

</frozen-after-approval>

## Code Map

Line numbers from `feat/spice-sources`; grep, they move.

- `pouncelot-config/src/lib.rs` — `SourceKind` `:228`, `ConfigDevice.vnc` `:313`, `kind()` `:385`, `vnc_source_key` `:403`, `VncConfig` `:1234`, validation `:1479` and `:1517`.
- `device_manager/src/config.rs:138-203`, `registry.rs:63`.
- `cli_interface/src/main.rs` — `create_capture_for_feed` `:296`, `try_start_vnc` `:683`, `reconnect_vnc_feed` `:977`, thread state `:1327-1350`, apply `:1605-1650`, switch gate `:1670-1735`, password retry `:1739`, reconnect gate `:1891-1955`, first frame `:1982`, end of stream `:2143-2201`, audio `:2699`, `:2778`.
- `cli_interface/src/vnc_feed.rs` — the decisions; most take `is_vnc` and are right for any driver source.
- `windowing/src` — `live_apply.rs` (`:128`, `:157`, `:278`, `:512`, `:635`, `:653`), `source_editor.rs` (`:344`, `:363`, `:425`), `settings_panel.rs` (`:103`, `:165`, `:1074`, `:1337`, `:1673`, `:1705`, `:1733`, `:1765`, `:1910`), `vnc_editor.rs` (`render_password_section`), `sources_list.rs`, `kvm_manager.rs` (`:459`, `:553`), `feed_menu.rs` (`:42`, `:125`, `:179`, `:248`, `:273`, `:582`), `welcome.rs`.
- `spice_client` — `SpiceTarget`, `SpiceProvider`, `SpiceErrorHandle`, `SpiceError`.

## Tasks & Acceptance

- [ ] 1. **Config** (`pouncelot-config`, `device_manager`) and every `match` the compiler reports: SPICE acts as VNC does (network source, no local audio, full-colour path) with a see-only KVM target. `network_source_key()` replaces `vnc_source_key()` and covers both. F1, F2 and `same_endpoint`, with tests.
- [ ] 2. **Capture thread** (`main.rs`, `vnc_feed.rs` renamed to `driver_feed.rs`): one enum for the driver error handle (VNC or SPICE), `driver_session_live` and `driver_streaming_published` instead of the `vnc_*` pair, one start and one reconnect function that branch on kind only to build the provider. S1-S8 decisions with tests; new statuses `CertificateNotTrusted` and `EncryptionRequired`. The renames are one commit without behaviour change, SPICE the next.
- [ ] 3. **Settings and welcome page**: chooser tab, `spice_editor.rs`, shared password section, SPICE in the welcome page's kind choice. F3-F6. The editor shows "Not encrypted" or "Encrypted (TLS)". Its CA path check runs on a worker, never on the event loop.
- [ ] 4. **End to end** (`cli_interface/src/spice_e2e.rs`, `#[ignore]`, QEMU and the guest in `spice_client/tests/guest`): S1, S3-S5, S8 through the real capture path.
- [ ] 5. **AppImage**: at the very start of `main`, before any thread, when `APPDIR` is set, point `GIO_MODULE_DIR`, `GST_PLUGIN_SYSTEM_PATH_1_0` and `GST_PLUGIN_PATH_1_0` at a folder in the AppImage that has none, and `GST_REGISTRY_1_0` at a file in the Pouncelot cache folder (new `cache_dir()` in `app_paths.rs`, `XDG_CACHE_HOME` respected), so the user's own GStreamer registry is never rewritten. A2 with a test on the pure function that picks the values. A1 by the orchestrator.

**Acceptance:** all tests pass; `make ci-local` passes in the new image; the AppImage shows a QEMU SPICE server from a clean container.

## Change Log
