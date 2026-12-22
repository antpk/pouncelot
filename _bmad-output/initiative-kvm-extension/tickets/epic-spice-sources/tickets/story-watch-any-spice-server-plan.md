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
| F2 | Bad config | No host; neither port nor TLS port; a port of 0; `ca_file` without `tls_port`, or not an absolute path; `spice` next to another kind | Validation error with the field path. Both ports are optional and neither gets a default on load | — |
| F3 | Add in Settings | Add source > SPICE, host, port (5900 offered) | Source in the list and in `config.yaml` | Blank host refused |
| F4 | Add on the welcome page | Kind SPICE | As VNC there, default port 5900 | — |
| F5 | Edit | Port and TLS port, each with a checkbox; CA file, login, password | Saved; a change of endpoint, TLS, CA file or login restarts the feed. The last enabled port cannot be switched off; switching TLS off clears the CA file, so the editor never makes a config that cannot be saved | — |
| F7 | TLS port only | | Used for the connection, the availability probe, the feed list and the log. With both set, the TLS port is the one used everywhere | — |
| F6 | Remove | Source with a password | Password removed on save, as VNC | — |
| S1 | Select | Server reachable | "Connecting…", then the picture, then "Streaming" once | — |
| S2 | Unreachable | | "Host unreachable"; retries with backoff; switching away works at once | — |
| S3a | Login `password`, none saved | | `PasswordNeeded`, parked; saving the password retries | — |
| S3b | Login `none`, server wants a password | | `PasswordNeeded`, parked; connects once login is `password` and a password is saved, in either order | — |
| S4 | Wrong password | | "Login refused — check the password", parked | — |
| S5 | Untrusted certificate | Other CA, none for a private CA, wrong name | "Certificate not trusted — check the CA file", parked | Log says what failed |
| S6 | CA file missing or unreadable | | "Certificate not trusted — check the CA file", parked; the editor shows the path problem | Log names the path |
| S7 | Not a SPICE server | | "Stream failed: the host sent an invalid protocol response", retried | — |
| S8 | Server stops and starts | | "Connection lost", reconnects by itself. The backoff resets after 10 s of live session, not at the first picture (VNC keeps its own rule) | — |
| S9 | Screen changes size | | Picture follows | — |
| S10 | Server demands encryption | Only the plain port is set | "Server requires encryption — set the TLS port", parked | — |
| S11 | Another viewer takes the screen | Session lost within 10 s of its first picture, 3 times in a row | Parked: "Connection keeps closing — another viewer may be using this screen". A SPICE server drops its first client when a second connects, so retrying for ever would make two viewers fight | — |
| S12 | Screen too large, or a pixel format we cannot show | | Parked, each with its own text | — |
| S13 | No picture | Connected 10 s, no frame | "Connected — the machine is not showing a picture"; the session is kept | — |
| S14 | Select a parked source again | S3-S6, S10-S12 | Tried again: a CA file may have been replaced at the same path | — |
| K1 | KVM on a SPICE source | With or without an enabled `kvm` block | See-only target, no serial port opened; the editor says "View only for now" instead of the checkbox; not in the KVM overview; the block is kept on save | — |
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
- **Places the compiler does not report**, because they use `matches!` or a catch-all: `main.rs` end of stream (`:2140`; the generic arm at `:2208` ends the capture thread), liveness (`:1609`, `:1685`, `:1753`, `:1895`), Streaming (`:1992`); `feed_menu.rs:251` and `:271`; `settings_panel.rs:1733` (passwords of discarded new sources); `vnc_editor.rs:728` (storage choice with login `none`).
- The secret store is keyed by the source's random id, so a VNC and a SPICE source on one address cannot collide there. `vnc_source_key()` names input slots only: leave it alone until 10.5.
- Existing tests use `spice:` as the *unknown* kind (`pouncelot-config/src/lib.rs:2418`, `device_manager/src/config.rs:657`): switch them to `rdp:`, and update every "supports by_id, gamestream or vnc" message.
- `spice_client` — `SpiceTarget`, `SpiceProvider`, `SpiceErrorHandle`, `SpiceError`.

## Fixed names and mappings

- `SpiceConfig { host: String, port: Option<u16>, tls_port: Option<u16>, ca_file: Option<PathBuf>, login: SpiceLoginKind }`, unknown keys refused; `SpiceLoginKind { None, Password }`, not VNC's, which has Apple. Blank strings are refused like missing ones.
- `FeedKind::Spice { host, port }`, where `port` is `tls_port.or(port)`; ports in the editor go from 1 to 65535 (VNC's add dialog starts at 6 by mistake: do not copy that).
- `spice_client` goes into `cli_interface/Cargo.toml`, never the root file's dependencies.
- New statuses need `windowing/src/network_status.rs` (`display`) and `overlay.rs` (`network_status_color`, `spinner_visible`).
- `PasswordNeeded` and opening the settings from it come from `fix-network-source-ui`, which must be merged first.

| `SpiceError` | Action | Status |
|---|---|---|
| `CannotReachHost` | retry | Host unreachable |
| `ConnectionLost`, or no error | retry, counted for S11 | Connection lost, then "Reconnecting in Ns" as VNC |
| `Protocol` | retry | Stream failed, with the driver's reason |
| `PasswordRequired` | park | `PasswordNeeded` |
| `LoginRefused` | park | Login refused |
| `UntrustedCertificate`, `CaFile` | park | `CertificateNotTrusted` |
| `EncryptionRequired` | park | `EncryptionRequired` |
| `ScreenTooLarge`, `Unsupported` | park | Stream failed, with its own reason |

## Tasks & Acceptance

- [x] 1a. Rename `vnc_feed.rs` to `driver_feed.rs` and the `vnc_*` session state to `driver_*`. No behaviour change, VNC tests green.
- [x] 1b. `is_driver_source(kind)`, an exhaustive `match`, replaces every `matches!` listed above in `main.rs`; one enum for the driver error handle. Still VNC only.
- [x] 1c-1. `SpiceConfig` and `SpiceLoginKind` with `validate()` in `pouncelot-config`, not used by a device yet. The rules of F2 for one block, with tests.
- [x] 1c-2. `SourceKind::Spice` and every `match` the compiler reports; `kind()` does not return it yet. Until task 2, `create_capture_for_feed` gives a SPICE source an idle, parked capture with the status "not supported yet", and auto-reconnect stays off for it. `same_endpoint`: host and both ports; a VNC and a SPICE source on one address are not the same endpoint.
- [x] 1c-3. `ConfigDevice.spice`, `kind()`, exactly one source, the messages (`pouncelot-config`, `device_manager`). Tests for F1, F2, K1 and `same_endpoint`.
- [x] 2a. Pure decisions with tests: exhaustive `spice_session_end_action(Option<&SpiceError>)` with one test for each variant; S8 and S11 as a function that takes the time as an argument; new statuses `CertificateNotTrusted`, `EncryptionRequired`, `ScreenBusy`, `NoPicture` and their texts.
- [x] 2b-1. `SpiceErrorHandle::is_connected()` in `spice_client`: the display channel is open. S13 needs it.
- [x] 2b-2. Start and reconnect SPICE in the capture thread. S1-S7, S9, S10, S12, S14; S2 and S7 against local TCP listeners, not ignored.
- [x] 2b-3. The state machine of 2a in the capture thread: S8, S11, S13.
- [x] 3a. Move the password section and its state (`reset`, `poll`, `take_saved_ids`, `session_password_ids`, `job_running`) out of `VncEditor` into a shared module. No behaviour change.
- [x] 3b. `spice_editor.rs` and the chooser tab: F3, F5-F7, S3b in both orders. Shows "Not encrypted" or "Encrypted (TLS)". Feed menu availability and `settings_panel.rs:1733` with tests.
- [x] 3c. CA path check on a worker; started only when the path changed, one at a time, replies for another source or an older path dropped. It checks that the file can be read and holds a certificate. Test with a missing file (S6).
- [x] 3d. Welcome page: F4.
- [ ] 4. **End to end** (`cli_interface/src/spice_e2e.rs`, `#[ignore]`, QEMU and the guest in `spice_client/tests/guest`): S1, S3-S6, S8-S11 and switching away while connecting, through the real capture path. The task report quotes the command and its output, since `make ci-local` skips ignored tests.
- [ ] 5. **AppImage**: before `env_logger::init()` and before any thread, only when the running program lies inside `APPDIR` (it can be inherited from another AppImage): set `GIO_MODULE_DIR`, `GST_PLUGIN_SYSTEM_PATH_1_0` and `GST_PLUGIN_PATH_1_0` to `usr/lib/pouncelot-no-plugins`, an empty folder `build-appimage.sh` creates; remove `GIO_EXTRA_MODULES`; `GST_REGISTRY_1_0` to a file in the Pouncelot cache folder (new `cache_dir()` in `app_paths.rs`, `XDG_CACHE_HOME` respected, else a private temp folder), so the user's own GStreamer registry is never rewritten. Always overwrite, since new windows inherit the values. Tests on the pure function that picks the values. With no plugins, video streams (P11 of 10.4) use the library's own MJPEG decoder, which needs none; other codecs are then not offered. That is intended. A1 including an MJPEG stream, and A2 through `/proc/<pid>/maps`, by the orchestrator.

**Acceptance:** all tests pass; `make ci-local` passes in the new image; the AppImage shows a QEMU SPICE server from a clean container.

## Change Log

- 2026-12-22: Helium plan review folded in (renames before the new kind, error table, fixed names).
- 2026-12-22: Opus plan review folded in (F2, F5, F7, S3, S8, S11-S14, K1, places the compiler misses, smaller tasks, stricter environment rules). `network_source_key()` dropped from this story.
