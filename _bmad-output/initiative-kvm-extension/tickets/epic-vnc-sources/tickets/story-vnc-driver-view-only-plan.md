---
title: 'VNC driver, view only'
type: feature
ticket: 5
created: '2026-12-21'
status: in-progress
baseline_revision: '77169055db7816401e3f321bba514a8d3a3d74a4'
route: full
route_source: pinned
risk: medium
review: ''
review_source: ''
lenses_ran: []
review_loop_iteration: 0
context: [AGENTS.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** E09-REQ-06, E09-REQ-07, E09-REQ-22, INV-1, INV-3

**Problem:** Pouncelot cannot show a VNC machine. The app needs a driver that connects, logs in and hands whole full-colour pictures to the existing pipeline.

**Approach:** A new crate `vnc_client` runs one VNC connection on its own thread with `vnc-rs`, keeps the whole remote screen, and exposes it as a `VideoCaptureProvider` that uses the full-colour path from story 9.1. Not reachable from the app yet: story 9.2 adds the config block, editor, status and reconnect.

## Boundaries & Constraints

**Always:**
- INV-1 — all network and decoding work runs on the driver's thread, never the caller's.
- INV-3 — no password in logs, errors, `Debug` or `Display`.
- Frames are tightly packed RGBA8 with alpha 255 (E09-REQ-21 from 9.1).
- Nothing is sent to the pipeline while the screen has not changed.
- A server message that cannot be decoded is an error, never a panic (release builds abort on panic).

**Never:**
- A `vnc:` config block, settings editor, status line or reconnect (story 9.2); keyboard or mouse input (story 9.3).
- Tight or JPEG encodings, which would need a JPEG decoder.
- A general driver trait (story 11.1).

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| E09-REQ-06 | First picture | Server 64x48, raw rectangles | One frame 64x48 whose bytes match the server's pixels as RGBA, alpha 255 | No error |
| E09-REQ-06 | Partial change | One 8x8 rectangle changes | Next frame differs only inside that rectangle | No error |
| E09-REQ-06 | CopyRect | Server copies a rectangle | Next frame shows the copied pixels | No error |
| E09-REQ-06 | Resize | Server announces 32x24 | Next frame is 32x24 | No error |
| E09-REQ-06 | Still screen | No updates for 1 s | No frame is sent; the provider reports "no frame" after waiting | No error |
| E09-REQ-07 | No login | Server offers security type None | Connects | No error |
| E09-REQ-07 | Password | Server asks VNC auth, right password | Connects | No error |
| E09-REQ-07 | Wrong password | Server refuses | Connection ends with a "login refused" error | Error has no password |
| E09-REQ-07 | Apple login | Server is macOS (RFB 003.889, ARD) | Connects with user name and password | Error names ARD failure, no password |
| E09-REQ-07 | Port refused | Nothing listens on the port | "cannot reach host" error, distinct from login refused | — |
| E09-REQ-06 | Screen too large | Server announces 7680x4320 | Clear "screen too large" error | — |
| INV-1 | Drop | Provider dropped while connected | Driver thread ends within 1 s | — |
| E09-REQ-22 | Pointer | Server draws the pointer into the picture | Pointer is in the frame (no cursor pseudo-encoding requested) | — |

</frozen-after-approval>

## Code Map

Lines checked at dc8d11a, after story 9.1 and 9.4.

- `core_pipeline/src/lib.rs` -- `VideoCaptureProvider` (~47): implement `next_frame_rgba` (returns `RgbaOutcome`) and `waits_for_frames() -> true`; `next_frame` returns `Ok(None)`; `is_end_of_stream` true once the connection has ended with an error, so the caller sees it.
- `gamestream_client/src/video.rs` -- `GameStreamProvider`: a provider fed by a channel from a session thread, the closest existing pattern (`recv_timeout`, `POLL_TIMEOUT` 100 ms).
- `device_manager/src/secret_store.rs` -- `Password` (story 9.4): take the password as `Password`, expose it only when building the auth future.
- `Cargo.toml` (root) -- add `vnc_client` to `members` only; its dependencies go in `vnc_client/Cargo.toml`.
- `vnc-rs` 0.6.1 (crate name `vnc`): `VncConnector::new(stream).set_auth_method(..).set_ard_credentials(user, pass).add_encoding(..).set_pixel_format(PixelFormat::rgba()).allow_shared(true).build()?.try_start().await?.finish()?`; then `poll_event()` / `recv_event()` give `VncEvent::{SetResolution, DesktopUpdate, RawImage, Copy, SetCursor, Bell, Text, Error, ...}`; `input(X11Event::Refresh)` asks for an incremental update. It has no end-of-update event. It rejects screens over 8,294,400 pixels. It depends on tokio with all features; that cannot be avoided.

## Tasks & Acceptance

**Execution:**
- [x] 1. `vnc_client/` (new crate: `Cargo.toml`, `src/lib.rs`, `src/driver.rs`, `src/screen.rs`; root `Cargo.toml` members) -- `VncTarget { host, port, login: None | Password(Password) | Apple { user, password } }`, `VncError` (cannot reach, login refused, Apple login failed, screen too large, protocol), `VncProvider::connect(target) -> VncProvider` that starts the driver thread at once and reports failures through the provider -- E09-REQ-06, 07, INV-1, INV-3.
- [x] 2. `vnc_client/src/screen.rs` -- the kept screen image: apply raw rectangles and copies, resize, set alpha 255, mark dirty, hand out a copy only when dirty -- E09-REQ-06. Unit tests for the picture rows.
- [ ] 3. `vnc_client/tests/fake_server.rs` -- an in-process RFB server on a local TCP port (pattern: `vnc-rs`'s own `tests/authentication.rs`) that sends raw rectangles, a copy, a resize and a still period, and offers None, VNC-auth and a refused login; drive every matrix row through `VncProvider` -- all matrix rows except Apple login and pointer, which are checked against real servers.
- [ ] 4. `vnc_client/tests/qemu.rs`, `#[ignore]` -- start `qemu-system-x86_64 -display none -vnc 127.0.0.1:N` with no disk, connect, and check a first frame of the guest's size arrives; kill QEMU afterwards -- E09-REQ-06 against a real server.

**Acceptance Criteria:**
- INV-1: WHEN the provider is dropped, the driver thread shall end within 1 s.
- E09-REQ-06: WHILE the screen is still, the driver shall send no frames and shall ask the server for updates no more than 30 times a second.

## Implementation Notes

- Task 1 (commit 50e0ff2, 2026-12-21): new crate `vnc_client`, added to the root `members`; deps `vnc-rs = "0.6.1"` (the package's library name is `vnc`), `crossbeam-channel`, `tokio` (net, time, rt, sync), `log`, plus the workspace `core_pipeline`, `device_manager` and `pouncelot-types`. `VncTarget { host, port, login }` with `VncLogin::None | Password(device_manager::Password) | Apple { user, password }`; the secret is exposed exactly once, inside the auth future handed to vnc-rs, and never enters an error, a log or a `Display` (INV-3). `VncError` variants: `CannotReachHost { host, port, reason }` (5 s connect timeout, refused/timeout/no-route), `LoginRefused { host, reason }` (wrong password, RFB failure reason, server demands a password none is configured for), `ArdLoginFailed { host, reason }`, `ScreenTooLarge { width, height, max }`, `Protocol(String)` — every `Display` says what to check. `VncProvider::connect(target)` spawns the driver thread at once: a `std::thread` running a current-thread tokio runtime, frames and one `Failed` over a crossbeam `bounded(1)` channel with the swap-out-the-unread-frame rule from story 9.1; `last_error()` keeps the failure for story 9.2's status line; `next_frame_rgba` waits at most 100 ms — frame → `RgbaOutcome::Frame`, timeout or driver gone → `NoFrame` with end-of-stream; `waits_for_frames()` is `true` so the capture loop adds no idle sleep on top. The driver negotiates `PixelFormat::rgba()`, encodings Raw + Zrle + CopyRect + DesktopSize/ExtendedDesktopSize pseudo (no CursorPseudo — the server draws the pointer, E09-REQ-22), ARD credentials for Apple targets, paces refresh requests at most 30/s (E09-REQ-06) and frames at most 60/s, and ends within 1 s of the provider being dropped (INV-1). No `unwrap()` on the device/decode path; errors propagate. `Cargo.lock`: bindgen's `syn` pinned to 2.0.117 — tokio-macros 2.7.2 requires syn 3.0, and two syn versions in the tree break bindgen's proc-macro build (E0277 `syn::file::File` does not implement `ParseQuote`); the pin is the minimal change that keeps one syn.

- Task 2 (commit 364f20f, 2026-12-21): `ScreenImage` in `vnc_client/src/screen.rs` — RGBA8, tightly packed, row-major; every alpha byte is forced to 255 on the way in (servers send 0 in the padding byte, E09-REQ-21). `set_size` clears to opaque black and marks dirty; a same-size re-announcement keeps the pixels and stays clean (vnc-rs documents same-size `DesktopUpdate`s as pixel-preserving). `apply_raw` validates the pixel-buffer length, clips only the right/bottom edge (origins are u16) and ignores out-of-bounds or malformed rectangles instead of panicking. `apply_copy` re-checks that both rectangles lie fully inside the current image and carry the same size (RFB's CopyRect has one width/height; vnc-rs bounds-checks, this is defence in depth), and handles overlapping rectangles with snapshot (memmove) semantics. `take_frame` hands out a copy only while dirty and clears the flag — the picture rows' "still screen sends nothing" behaviour (E09-REQ-06). 12 unit tests cover the picture rows: first picture matches server pixels, partial change leaves the rest of the frame alone, alpha 255, copy-rect moves pixels, overlapping copy uses the pre-copy source, resize replaces the frame, same-size re-announcement keeps pixels, out-of-bounds raw and copy rectangles are ignored, and frames are handed out only when dirty. `make native-check` clean; `CARGO_TARGET_DIR=target/host cargo test -p vnc_client -- --test-threads=1` 12 passed / 0 failed.

- Not started: tasks 3–4 (`tests/fake_server.rs`, `tests/qemu.rs`) — the matrix rows driven through `VncProvider` and the real-server checks remain unverified until then. `make native-test` (full workspace) was not run for this scoped pass; only `make native-check` and the `vnc_client` tests were.

## Plan Change Log

## Review Triage Log

## Design Notes

- **Threading:** one `std::thread` per connection running a current-thread tokio runtime. Frames go to the provider through a crossbeam `bounded(1)` channel using the same swap-out-the-unread-frame rule as `LatestFrameSender` in story 9.1 (copy the idea, not the cli_interface code). A stop flag or closed channel ends the thread; the runtime is dropped with it.
- **Frame batching:** `vnc-rs` gives one event per rectangle and no end marker. Apply events while `poll_event()` returns some; when it returns none and the screen is dirty, send one frame. Send at most 60 frames a second. After each batch, send `X11Event::Refresh` to ask for the next incremental update.
- **Encodings:** `Zrle`, `CopyRect`, `Raw`, plus `DesktopSizePseudo` and `ExtendedDesktopSizePseudo` for resize. Not `CursorPseudo`, so the server draws the pointer into the picture.
- **Pixel format:** `PixelFormat::rgba()`; set every alpha byte to 255 when copying a rectangle in, since servers send 0 in the padding byte.
- **Errors:** map `VncError::WrongPassword` and an RFB failure reason to "login refused", `Ard*` to "Apple login failed", connect-time `IoError` (refused, timeout 5 s, no route) to "cannot reach host", the library's size rejection to "screen too large", everything else to "protocol". `Display` of each says what to check, never the password.
- **Provider:** `next_frame_rgba` waits up to 100 ms on the channel: frame → `Frame`; timeout → `NoFrame`; driver ended → `NoFrame` with `is_end_of_stream()` now true. The error is kept for story 9.2 to show (`VncProvider::last_error()`).

## Verification

**Commands:**
- `make native-check` -- expected: no errors
- `make native-test` -- expected: all tests pass (with `DISPLAY=:99` and Xvfb for the windowing crate)
- `CARGO_TARGET_DIR=target/host cargo test -p vnc_client -- --ignored --test-threads=1` -- expected: the QEMU test passes on my-workstation

**Manual checks (if no CLI):**
- Apple login and the pointer are checked against the owner's Mac in story 9.2.
