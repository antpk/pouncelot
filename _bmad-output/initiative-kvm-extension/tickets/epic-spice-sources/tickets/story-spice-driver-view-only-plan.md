---
title: 'SPICE driver, view only'
type: feature
ticket: 4
created: '2026-12-22'
status: ready
baseline_revision: ''
route: full
route_source: pinned
risk: high
review: ''
context: [AGENTS.md, _bmad-output/initiative-kvm-extension/tickets/epic-spice-sources/epic-spice-sources.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** E10-REQ-02, 03, 04, 11, INV-1, INV-3, INV-6

**Problem:** Pouncelot cannot show a SPICE machine. It needs a driver that connects, logs in and hands whole full-colour pictures, pointer included, to the existing pipeline.

**Approach:** A new crate `spice_client` with the same outside shape as `vnc_client`: `SpiceProvider::connect(target)` returns at once, frames come out through `VideoCaptureProvider`, and the reason a session ended is read through an error handle. Inside it uses `spice-client-glib`. That library runs everything on GLib's **default** main context and has no way to choose another one, so the crate owns one thread, `spice-glib`, that runs the default context for the life of the process, and every session lives on it. Not reachable from the app yet: story 10.2 does that.

## Boundaries & Constraints

**Always:**
- INV-1 — every SPICE and GLib object is created, used and dropped on the `spice-glib` thread. The caller's side touches only channels, an atomic flag and the error slot.
- Work reaches that thread through an idle source (`glib::idle_add_full`), never `MainContext::invoke`: `invoke` runs the closure on the calling thread when nobody owns the context yet.
- INV-3 — no password in logs, errors, `Debug` or `Display`.
- Encryption is never dropped silently: with a TLS port set, every channel uses TLS, and the plain port is not given to the library.
- Frames are tightly packed RGBA8, alpha 255. Nothing is sent while neither the picture nor the pointer changed.
- Data from the server is checked before it is indexed or turned into a slice: a bad size is an error, never a panic (release builds abort on panic).
- A dropped provider leaves no session, channel or timer behind.

**Never:**
- A `spice:` config block, editor, status or reconnect (10.2); keyboard or mouse input (10.5); Incus (10.3).
- Sound, clipboard, USB, smartcard or folder sharing.
- A general driver trait (story 11.1).

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected | Error handling |
|----|----------|---------------|----------|----------------|
| P1 | First picture | QEMU guest, 1024x768 | One frame whose bytes match QEMU's own screenshot, pointer area aside | — |
| P2 | Partial change | An invalidate rectangle | Only that rectangle is converted again; a rectangle reaching outside the screen is clipped | — |
| P3 | Resize | Primary destroyed, then created at another size | The last picture stays until the new one is complete, then frames have the new size | — |
| P4 | Not ready | Primary created but not marked | No frame until the `mark` signal, or `marked()` is already true | — |
| P5 | Still screen | Nothing changes for 1 s | No frame, no timer running | — |
| P6 | Fast changes | More invalidates than `max_fps` | At most `max_fps` frames a second (clamped to 1-120), newest wins, the last change is always delivered | — |
| P7 | Pixel formats | 32-bit xRGB / ARGB, 16-bit 555 and 565 | Right colours (5- and 6-bit values widened by bit repetition), alpha 255 | Any other format: `Unsupported` |
| P8 | Two monitors on one surface | `monitors` reports monitor 0 smaller than the surface | Only monitor 0 is shown | A monitor area that is empty or outside the surface: whole surface |
| P9 | Screen too large | Over 8192 a side or 8,294,400 pixels | `ScreenTooLarge`, as VNC | — |
| P10 | More display channels | Channel id above 0 | Not connected | — |
| C1 | Pointer, server mode | Cursor shape, then `cursor-move` | Shape drawn with its hot spot at the last position; at the screen centre until a position is known, because the library does not pass on the first one | — |
| C2 | Pointer, client mode | Shape, no position from the server | Drawn at the screen centre (10.5 moves it to where the user points) | — |
| C3 | Pointer at an edge | Partly outside | Clipped | — |
| C4 | Hidden, reset | `cursor-hide`, `cursor-reset` | Not drawn until the next shape or move | — |
| C5 | Monochrome or 16-colour pointer | Any type | Drawn: the library always hands over RGBA of width x height x 4 | Empty or larger than 512 a side: ignored, one debug line |
| C6 | No cursor channel | It fails or never opens | Picture still works | One warning |
| L1 | No password | Server without a ticket | Connects | — |
| L2 | Right password | Ticketed server | Connects | — |
| L3 | Wrong password | A password was given | `LoginRefused` | No password in the error |
| L4 | Password missing | None was given, server wants one | `PasswordRequired` | — |
| L5 | Password over 60 bytes | Longer than SPICE allows | `LoginRefused` saying SPICE passwords have at most 60 characters, before connecting | — |
| T1 | TLS, right CA file | `tls_port` and `ca_file` | Connects | — |
| T2 | Other CA, or none for a private CA | | `UntrustedCertificate` | — |
| T3 | Certificate for another name | | `UntrustedCertificate` | — |
| T4 | CA file missing or not a certificate | | `CaFile` naming the path, before connecting | — |
| E1 | Refused, no route, unknown name | | `CannotReachHost` with the reason | — |
| E2 | Not a SPICE server, or silent | Main channel not open after 10 s, or a link error | `Protocol` | — |
| E3 | Connection lost later | Main or display channel closes or fails | The session ends; `ConnectionLost` | — |
| D1 | Drop while connected or connecting | | Session disconnected and freed; drop returns within 300 ms | — |
| D2 | Open again, twice at once | Same process | Works; sessions are independent | — |

</frozen-after-approval>

## Code Map

- `vnc_client/src/lib.rs` — the outside shape to copy: `VncTarget`, `VncError`, `VncErrorHandle`, `VncProvider`, its `Drop` and `VideoCaptureProvider` impl.
- `vnc_client/src/driver.rs:120-133` — bounded(1) frame channel that swaps out an unread frame, and `Failed`, which is never swapped out.
- `vnc_client/src/screen.rs` — the size limits.
- `spike-spice/src/bin/direct.rs`, `spike-spice/src/main.rs:35-75` — working calls (throwaway: copy ideas, never depend on it).
- `spice-client-glib` 0.8.0 in `~/.cargo/registry/src/*/spice-client-glib-0.8.0/src/` — `display_channel.rs`, `display_primary.rs`, `cursor_shape.rs`, `auto/{session,channel,cursor_channel,main_channel}.rs`.
- `spice_client/tests/guest/` — a test guest (built, works): `init.c` shows a red/green ramp with blue 64 at 1024x768, sets a 16x16 magenta pointer in a 64x64 image, moves it like a desktop, and prints each input event on the serial port.

## Findings from the probe (2026-12-22, my-workstation, spice-gtk 0.43)

- The default context on a background thread works. Opening twice in a row, and seven sessions at once, all worked, and no session object was left afterwards.
- Events on the main channel: refused or unknown name `ErrorConnect` with a GIO error text; no or wrong password `ErrorAuth` (the server does not say which); bad CA, no CA or wrong name `ErrorTls` with no error text; a server that never answers gives **no** event until disconnect.
- `connect_disconnected` fires after `disconnect()`. Channels need an explicit `ChannelExt::connect` in `channel-new`, except main.
- `CursorShape::data()` is wrong for our use: it refuses monochrome and returns half the bytes for 16-bit pointers. The C library always stores `width * height * 4` bytes of RGBA (`channel-cursor.c`, `set_cursor`), so read that through the raw pointer. Alpha is premultiplied for `Alpha` pointers.
- The library drops the position that comes with a pointer's first shape.
- Surface seen: `_32XRGB`, stride = width x 4, `mark` right after `primary-create`.

## Tasks & Acceptance

- [x] 0. Build image stage, `scripts/build-spice-gtk.sh`, licence notice, test guest (done by the orchestrator).
- [ ] 1. `spice_client/src/picture.rs` and crate skeleton (root `Cargo.toml` members; dependencies `glib = "0.22"`, `spice-client-glib = "0.8"` in `spice_client/Cargo.toml`). Pure code, no GLib: the kept RGBA screen, `update(rect, format, stride, bytes)`, monitor crop, pointer shape and position, `take_frame()` that copies the screen and blends the pointer. P2, P7-P9, C1-C5 with unit tests.
- [ ] 2. `spice_client/src/glib_thread.rs`: the shared thread, started on first use, with a start-up handshake that reports when the default context cannot be acquired; `run(FnOnce + Send)`; GLib log messages passed on to `log`. Tests: runs on the right thread, order kept, usable from several threads.
- [ ] 3. `spice_client/src/lib.rs` and `session.rs`: target, errors, provider, session wiring, pacing, timeouts, teardown. Signal closures hold weak references only. One-shot timers only while a frame is owed. Tests without QEMU, on plain local TCP listeners: E1, E2 with a shortened test timeout, L5, T4, D1, D2.
- [ ] 4. `spice_client/tests/qemu.rs`, `#[ignore]`: P1 (compared with a QMP `screendump`), P3, P5, C1, C2, L1-L4, T1-T3, E3, D1, D2, each with its own QEMU on free ports, killed on every exit path. Certificates come from the `openssl` command in a temp folder.

**Acceptance:** all tests pass, the QEMU ones too; clippy has no errors; `make check` in the project image passes.

## Decisions

- One long-lived GLib thread instead of one per driver. The ticket says "dropping the driver ends its thread"; with one shared default context that would make an old and a new session fight over it. What must end on drop is the session, and D1 tests that.
- `SpiceTarget { host, port: Option<u16>, tls_port: Option<u16>, password: Option<Password>, ca_file: Option<PathBuf>, max_fps }`; at least one port.

## Change Log
