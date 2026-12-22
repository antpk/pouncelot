---
title: 'SPICE driver, view only'
type: feature
ticket: 4
created: '2026-12-22'
status: done
baseline_revision: 482d632ac4962a52d4639b99f91dae6f278b41c0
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
- Encryption is never dropped silently: with a TLS port set, every channel uses TLS: the plain port is not given to the library, `secure-channels` is `all`, and a session the server tries to migrate is ended (migration could reconnect without TLS).
- With a `ca_file`, only that file is trusted; without one, the system's certificates. The library silently falls back to the system's when it cannot load the file, so the crate reads and checks the file once and hands over the bytes (`set_ca`).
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
| P3 | Resize | Primary destroyed, then created at another size | The last picture stays until the new one is ready (P4), then frames have the new size; never a black frame in between | — |
| P4 | Not ready | Primary created | No frame until `marked()` is true **and** either one invalidate has come since the create or 100 ms have passed since it. `marked()` alone is not enough: it stays true across a resize while the new surface is still black | — |
| P5 | Still screen | Nothing changes for 1 s | No frame, no timer running | — |
| P6 | Fast changes | More invalidates than `max_fps` | At most `max_fps` frames a second (clamped to 1-120), newest wins, the last change is always delivered | — |
| P7 | Pixel formats | 32-bit xRGB / ARGB, 16-bit 555 and 565 | Right colours (5- and 6-bit values widened by bit repetition), alpha 255 | Any other format: `Unsupported` |
| P8 | Monitors | `monitors` changes, or a primary is created | Shown: the entry with surface 0 and the lowest id. After a `primary-create` with 0 or 1 entries the whole surface is shown until `monitors` changes again, because an old entry survives a resize. Invalidates wholly outside the shown area send no frame | Area empty or outside the surface, or no entries: whole surface |
| P11 | Video stream | Server sends a region as MJPEG or another codec | Shown: the library decodes into the primary and raises an invalidate, no code of ours | A codec it cannot decode is not offered |
| P12 | No display | Display channel 0 not open 10 s after the main channel | — | `Protocol`. Open but without a primary: stays connected, one log line |
| P9 | Screen too large | Over 8192 a side or 8,294,400 pixels | `ScreenTooLarge`, as VNC | — |
| P10 | More display channels | Channel id above 0 | Not connected | — |
| C1 | Pointer moves | Shape, then `cursor-move` | Shape drawn with its hot spot at the last position, the picture restored where it was. At the screen centre until the first move, because the library drops the first position. When the main channel opens the driver asks for **server** mouse mode; the server then reports moves with a tablet too (probed) | — |
| C2 | Server that stays in client mode, or changes mode | No `cursor-move` | The last position is kept, or the centre if there was none (10.5 asks for client mode and moves it to where the user points) | — |
| C3 | Pointer at an edge | Partly outside | Clipped | — |
| C4 | Hidden, reset | `cursor-hide`, `cursor-reset` | Not drawn until the next shape or move | — |
| C5 | Any pointer type | Monochrome, 16-colour, alpha | Drawn: the library always hands over RGBA of width x height x 4. A hot spot equal to the size is valid | Null data, empty or larger than 512 a side: ignored, one debug line |
| C6 | No cursor channel | It fails or never opens | Picture still works | One warning |
| L1 | No password | Server without a ticket | Connects | — |
| L2 | Right password | Ticketed server | Connects | — |
| L3 | Wrong password | A password was given | `LoginRefused` | No password in the error |
| L4 | Password missing | None was given, server wants one | `PasswordRequired` | — |
| L5 | Password over 60 bytes, or containing NUL | | `LoginRefused` saying SPICE passwords have at most 60 bytes, before connecting | — |
| T1 | TLS, right CA file | `tls_port` and `ca_file` | Connects | — |
| T2 | Other CA, or none for a private CA | | `UntrustedCertificate`; its text also names the other cause, a port that does not speak TLS | — |
| T3 | Certificate for another name | | `UntrustedCertificate` | — |
| T4 | CA file missing, not a certificate, path not UTF-8 | | `CaFile` naming the path, before connecting | — |
| T5 | Server demands encryption, no TLS port set | `ErrorConnect` without an error object | — | `EncryptionRequired`: "the server requires encryption; set the TLS port" |
| E1 | Refused, no route, unknown name | | `CannotReachHost` with the reason | — |
| E2 | Not a SPICE server, or silent | Main channel not open after 15 s (the library's own connect timeout is 10 s and must win), or a link error | `Protocol`, "no answer from a SPICE server" | — |
| E3 | Connection lost later | Main or display channel closes or fails; another client took over | The session ends; `ConnectionLost`. The first error wins: `Closed` follows an error | — |
| D1 | Drop while connected or connecting | | Drop returns within 300 ms and nothing is delivered afterwards. Session and channels are freed and the socket closed: at once when connected, else as soon as the connection attempt ends (10 s at most) | — |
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

## Rules for the library calls (from both plan reviews, checked in the C source or by a probe)

**Setting up.** `set_enable_audio(false)`, `set_enable_usbredir(false)`, `set_enable_smartcard(false)`, `set_gl_scanout(false)`; with TLS also `set_secure_channels(&["all"])`. Connect the signal handlers before `session.connect()`: the main channel is announced inside it. Connect only display 0 and cursor 0. End the session when `migration-state` leaves `None`.

**Closing** (drop, every timeout, every error end). `session.disconnect()` alone leaks: a TCP connect or TLS handshake in flight cannot be cancelled, and the library forgets the disconnect. Instead:
1. Set a `closed` flag that every callback checks first (`channel-new` can still fire), and cancel the pacing and timeout sources.
2. Keep the session attached. For every channel: shut down `channel.socket()` if there is one, then `ChannelExt::disconnect(ChannelEvent::Closed)`.
3. A channel is finished when that call no longer emits `channel-event` synchronously. Until all are, repeat every 50 ms.
4. Then clear the channel list, `session.disconnect()`, drop the session.

Probed with a silent server, plain and TLS, dropped after 0, 1, 5, 50 and 500 ms: everything freed and the socket closed within 100 ms. A list of channels held by a session's closure is a reference loop, so it must be weak or cleared. Hold no `RefCell` borrow across these calls: the signals re-enter.

**Reading the surface.** Never call `DisplayPrimary::data()` or keep a `DisplayPrimary`: the slice is built without any check and the buffer is freed on destroy. In each callback fetch `primary(0)`, read the raw struct through `as_ptr()`, then in this order: width and height above 0 and within P9, known format, `stride >= width * bytes per pixel`, `stride * height` with `checked_mul`, data not null. Only then make the slice, and convert before returning. Convert nothing in `primary-destroy`. 16-bit surfaces have a stride of width x 4 bytes. Compute rectangles in `i64`. Blend premultiplied pointers with saturating arithmetic: the server can send colour above alpha.

## Tasks & Acceptance

- [x] 0. Build image stage, `scripts/build-spice-gtk.sh`, licence notice, test guest (done by the orchestrator).
Task 1 is pure code without GLib; the `glib` and `spice-client-glib` dependencies come with task 2. Each part is about 150-200 lines with tests.

- [x] 1a. Crate skeleton (root `Cargo.toml` members, `spice_client/Cargo.toml`, `lib.rs`) and `picture.rs`: the kept RGBA screen, size and buffer checks, `update(rect, format, stride, bytes)`. P2, P7, P9.
- [x] 1b. `picture.rs`: which part of the surface is shown. P8.
- [x] 1c. `pointer.rs`: shape, position, hidden, blending into a copy. C1-C5.

- [x] 2. `spice_client/src/glib_thread.rs`: the shared thread, started on first use, with a start-up handshake that reports when the default context cannot be acquired; `run(FnOnce + Send)`; GLib log messages passed on to `log`. Tests: runs on the right thread, order kept, usable from several threads.
Task 3 (`lib.rs`, `session.rs`: target, errors, provider, session wiring, pacing, timeouts, teardown) is split; 3a and 3b are plain logic, the others go one at a time. Signal closures hold weak references only, one-shot timers run only while a frame is owed, and "Rules for the library calls" applies to all of them.

- [x] 3a. `target.rs`: `SpiceTarget`, `SpiceError`, and the checks before connecting. The CA file is read once and parsed with `rustls-pki-types`, at least one certificate. L5, T4.
- [x] 3b. `pacing.rs`: when a frame may go out, with the time as an argument. P4, P5, P6.
- [x] 3c. `surface.rs`: reading the library's primary surface and pointer shape through the raw struct, the only `unsafe` in the crate. P7, C5.
- [x] 3d-1. `events.rs`: channel events to errors. L3, L4, T2, T3, T5, E1-E3.
- [x] 3d-2. `session.rs`: opening, the 15 s and 10 s limits, teardown. No picture yet. Tests: E1, E2 with a shortened limit, a silent plain listener dropped at 0, 1, 5 and 50 ms.
- [x] 3d-3. More session tests on local listeners: the same drops over TLS, several sessions at once, `port` and `tls_port` both set (the plain listener sees no connection), a server that closes at once.
- [x] 3e-1. `screen.rs`: picture, pointer and pacing joined in one struct without GLib objects: surface created, destroyed, marked, invalidated, monitors, pointer; `next(now)` and `take_frame(now)`. P2-P4, P8, C1-C4.
- [x] 3e-2. `session.rs`: display signals into `screen.rs`, one pacing timer only while a frame is owed, frames out through a callback. P1, P5, P6, P9, P12.
- [x] 3e-3. `session.rs`: cursor signals, and server mouse mode asked for when the main channel opens. C1, C2, C4-C6.
- [x] 3f. `lib.rs`: `SpiceProvider`, `SpiceErrorHandle`, `Drop` within 300 ms; captured log output never holds the password.
Task 4, `spice_client/tests/qemu.rs`, `#[ignore]`, each test with its own QEMU on free ports, killed on every exit path; certificates from the `openssl` command in a temp folder. The guest takes commands on its second serial port (`fill`, `animate`, `resize`, see `init.c`). P1 against a QMP `screendump` with `streaming-video=off,jpeg-wan-compression=never,zlib-glz-wan-compression=never`; P3 with `resize`; P5: first frame, 1 s without any, then `fill` gives one; P6 and P11 with `animate`, P11 with `streaming-video=all`; C1 by QMP `input-send-event`, magenta at the new place and the ramp back at the old; L1-L4; T1-T3, T5; E3; D1; D2 with two QEMUs, since a SPICE server drops its first client when a second connects.

- [x] 4a. The harness (start, wait for the guest, QMP, guest commands, kill on every exit path) and P1, P3, P5.
- [x] 4b. P6 and P11 with `animate`, C1 with QMP moves, D1 while connected, E3 when QEMU is killed.
- [x] 4c. Passwords and TLS: L1-L4, T1-T3, T5; D2 with two QEMUs.

**Acceptance:** all tests pass, the QEMU ones too; clippy has no errors; `make check` in the project image passes.

## Decisions

- One long-lived GLib thread instead of one per driver. The ticket says "dropping the driver ends its thread"; with one shared default context that would make an old and a new session fight over it. What must end on drop is the session, and D1 tests that.
- `SpiceTarget { host, port: Option<u16>, tls_port: Option<u16>, password: Option<Password>, ca_file: Option<PathBuf>, max_fps }`; at least one port.

## Change Log

- 2026-12-22: plan reviews by Helium and Opus folded in (matrix P3, P4, P8, P11, P12, C1, C2, C5, L5, T2, T4, T5, E2, E3, D1; the library rules; tests). This was before any building and before the owner had seen the plan, so the intent block was still a draft; C2 changes what the ticket author expected and is listed for the owner.
- 2026-12-22: P4 made stricter so that P3 holds. The first QEMU test showed that QEMU sends an invalidate while the new surface is still black, 24 ms before the picture. An invalidate now makes a surface ready only when the shown area has a pixel that is not black; a screen that stays black is shown after the 100 ms.
- 2026-12-22, code reviews by Opus and Helium of 176d9bb. Fixed: a server that moves the session (migration) made the library connect to the new host with our password, possibly unencrypted, before `migration-state` changed, so `migration-started` now empties the new session first; a CA file OpenSSL cannot read made the library trust the system's certificates, so the file is read with OpenSSL and only the parsed certificates are handed over; a CA file without a TLS port is an error; "encryption required" also when only some channels need it; each channel type is taken once; a drop tears down at once, before a session opened right after it; one warning for the pointer channel. Left: a hostile server can crash the process inside spice-gtk (sizes and formats it does not check), waiting for the owner's decision; small copies that cost little; DNS lookups longer than 15 s give the "no answer" text.
- 2026-12-22: `make ci-local`'s steps pass in the SPICE project image (1625 passed, 22 ignored). Done.
