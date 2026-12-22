---
title: 'VNC driver, view only'
type: feature
ticket: 5
created: '2026-12-21'
status: built
baseline_revision: '77169055db7816401e3f321bba514a8d3a3d74a4'
route: full
route_source: pinned
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 1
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
- [x] 3. `vnc_client/tests/fake_server.rs` -- an in-process RFB server on a local TCP port (pattern: `vnc-rs`'s own `tests/authentication.rs`) that sends raw rectangles, a copy, a resize and a still period, and offers None, VNC-auth and a refused login; drive every matrix row through `VncProvider` -- all matrix rows except Apple login and pointer, which are checked against real servers.
- [x] 4. `vnc_client/tests/qemu.rs`, `#[ignore]` -- start `qemu-system-x86_64 -display none -vnc 127.0.0.1:N` with no disk, connect, and check a first frame of the guest's size arrives; kill QEMU afterwards -- E09-REQ-06 against a real server.

**Acceptance Criteria:**
- INV-1: WHEN the provider is dropped, the driver thread shall end within 1 s.
- E09-REQ-06: WHILE the screen is still, the driver shall send no frames and shall ask the server for updates no more than 30 times a second.

## Implementation Notes

- Task 1 (commit 50e0ff2, 2026-12-21): new crate `vnc_client`, added to the root `members`; deps `vnc-rs = "0.6.1"` (the package's library name is `vnc`), `crossbeam-channel`, `tokio` (net, time, rt, sync), `log`, plus the workspace `core_pipeline`, `device_manager` and `pouncelot-types`. `VncTarget { host, port, login }` with `VncLogin::None | Password(device_manager::Password) | Apple { user, password }`; the secret is exposed exactly once, inside the auth future handed to vnc-rs, and never enters an error, a log or a `Display` (INV-3). `VncError` variants: `CannotReachHost { host, port, reason }` (5 s connect timeout, refused/timeout/no-route), `LoginRefused { host, reason }` (wrong password, RFB failure reason, server demands a password none is configured for), `ArdLoginFailed { host, reason }`, `ScreenTooLarge` (a unit variant; the message names all three rejections — zero, a side over 8192, or more than 8,294,400 pixels), `Protocol(String)` — every `Display` says what to check. `VncProvider::connect(target)` spawns the driver thread at once: a `std::thread` running a current-thread tokio runtime, frames and one `Failed` over a crossbeam `bounded(1)` channel with the swap-out-the-unread-frame rule from story 9.1; `last_error()` keeps the failure for story 9.2's status line; `next_frame_rgba` waits at most 100 ms — frame → `RgbaOutcome::Frame`, timeout or driver gone → `NoFrame` with end-of-stream; `waits_for_frames()` is `true` so the capture loop adds no idle sleep on top. The driver negotiates `PixelFormat::rgba()`, encodings Raw + Zrle + CopyRect + DesktopSize/ExtendedDesktopSize pseudo (no CursorPseudo — the server draws the pointer, E09-REQ-22), ARD credentials for Apple targets, paces refresh requests at most 30/s (E09-REQ-06) and frames at most 60/s, and ends within 1 s of the provider being dropped (INV-1). No `unwrap()` on the device/decode path; errors propagate. `Cargo.lock`: adding this crate is additive only — new package blocks for `vnc_client`, `vnc-rs` and their transitive dependencies (the tokio stack `tokio-macros`/`tokio-stream`/`tokio-util`, plus the ARD crypto stack `aes`/`md-5`/`digest`/`cipher`/… that vnc-rs needs for Apple Remote Desktop auth, alongside the copies already in the tree); nothing is removed and no version is re-pinned. No `syn` pin was added or needed: `syn` 2.0.117 (bindgen's proc-macros) and `syn` 3.0.10 (`tokio-macros`) already coexisted in the lock before this crate landed, and cargo resolves the two versions side by side. (Review row R corrects an earlier draft of this note, which claimed bindgen's `syn` had to be pinned to 2.0.117 to avoid an E0277 proc-macro build error.)

- Task 2 (commit 364f20f, 2026-12-21): `ScreenImage` in `vnc_client/src/screen.rs` — RGBA8, tightly packed, row-major; every alpha byte is forced to 255 on the way in (servers send 0 in the padding byte, E09-REQ-21). `set_size` clears to opaque black and marks dirty; a same-size re-announcement keeps the pixels and stays clean (vnc-rs documents same-size `DesktopUpdate`s as pixel-preserving). `apply_raw` validates the pixel-buffer length, clips only the right/bottom edge (origins are u16) and ignores out-of-bounds or malformed rectangles instead of panicking. `apply_copy` re-checks that both rectangles lie fully inside the current image and carry the same size (RFB's CopyRect has one width/height; vnc-rs bounds-checks, this is defence in depth), and handles overlapping rectangles with snapshot (memmove) semantics. `take_frame` hands out a copy only while dirty and clears the flag — the picture rows' "still screen sends nothing" behaviour (E09-REQ-06). 12 unit tests cover the picture rows: first picture matches server pixels, partial change leaves the rest of the frame alone, alpha 255, copy-rect moves pixels, overlapping copy uses the pre-copy source, resize replaces the frame, same-size re-announcement keeps pixels, out-of-bounds raw and copy rectangles are ignored, and frames are handed out only when dirty. `make native-check` clean; `CARGO_TARGET_DIR=target/host cargo test -p vnc_client -- --test-threads=1` 12 passed / 0 failed.

- Task 3 (commit b41ef4c, 2026-12-21): `vnc_client/tests/fake_server.rs` — a hand-rolled RFB 3.8 server on `127.0.0.1:0` (std threads + `TcpListener`, no tokio needed) that records the handshake (encodings list, update requests, auth response) in a shared guard so tests can assert what the driver asked for. It speaks None, VNC auth (DES challenge), and a refused VNC auth; sends Raw and ZRLE rectangles, CopyRect, DesktopSize and ExtendedDesktopSize; and can drop the connection, announce an oversized screen, or stay silent. 14 tests drive every matrix row through the real `VncProvider` (audit below). One production fix was needed to make any session work: the driver's current-thread tokio runtime lacked the time and IO drivers, so every vnc-rs timer/IO call panicked ("A Tokio 1.x context was found, but timers/IO is disabled") — commit fd90130 adds `.enable_time().enable_io()`. The QEMU test then also passed on the first run once this was in.

- Task 4 (commit 3dc5594, 2026-12-21): `vnc_client/tests/qemu.rs`, `#[ignore]` — finds a free display number in 5990..6100 by trial bind, boots `qemu-system-x86_64 -display none -vnc 127.0.0.1:<display>` with no disk under a kill-on-drop guard, waits for the port, reads the size QEMU announces in ServerInit over a short raw probe (never hardcodes a resolution), then connects the real `VncProvider` and checks the first frame matches the announced size, is `width * height * 4` bytes, has every alpha byte 255, and reports no error. QEMU 11.1.4 quirk found while probing: it sends ServerInit only *after* the client's ClientInit byte (the reverse of the usual RFB order), which is exactly what vnc-rs does, so the driver needed no change. Ran with `-- --ignored`: 1 passed (720x400 "QEMU" framebuffer, SeaBIOS screen, no disk).

### Matrix test audit

Every I/O matrix row mapped to the test that drives it (all in `vnc_client/tests/fake_server.rs` unless noted):

| Matrix row | Test |
|------------|------|
| E09-REQ-06 first picture | `first_picture_arrives_without_login` (+ `qemu.rs` against a real server) |
| E09-REQ-06 partial change | `partial_update_changes_only_that_rectangle` |
| E09-REQ-06 CopyRect | `copy_rect_moves_pixels` |
| E09-REQ-06 resize | `resize_announces_new_size`, `extended_resize_announces_new_size` |
| E09-REQ-06 still screen | `still_screen_sends_nothing_and_paces_refreshes` |
| E09-REQ-07 no login | `first_picture_arrives_without_login` |
| E09-REQ-07 password, right | `vnc_password_accepted` |
| E09-REQ-07 password, wrong | `vnc_password_refused_is_a_login_refusal` |
| E09-REQ-07 Apple login | `apple_login_failure_names_ard` (fake-server ARD failure mapping; the success path against the owner's Mac stays in story 9.2) |
| E09-REQ-07 port refused | `port_refused_is_cannot_reach_host` |
| E09-REQ-06 screen too large | `screen_too_large_is_reported_clearly` |
| INV-1 drop | `provider_drop_ends_the_driver_within_one_second` |
| E09-REQ-22 pointer | asserted inside `first_picture_arrives_without_login`: the recorded encoding list must not contain the cursor pseudo-encoding, so the server draws the pointer; actual pointer pixels are checked against a real server in story 9.2 |

Two tests go beyond the matrix: `server_drop_ends_the_session_cleanly` (server closes mid-session → end of stream, no panic) and `newest_frame_wins_while_unread` (the bounded(1) channel's swap-out-the-unread-frame rule from story 9.1).

- Full verification (story 9.5, step 3): `make native-check` clean; `DISPLAY=:99 make native-test` (Xvfb 1920x1080, whole workspace, single-threaded) all pass; `cargo clippy` shows no new errors (the pre-existing warning backlog is untouched). The QEMU `--ignored` test passes on this machine (my-workstation).

- Review fixes (story 9.5, step 4 patch route, 2026-12-21): implemented review rows A–R from the Review Triage Log below (J and K deferred, S rejected — see the story 9.2 note at the end of this entry). Each row names the change and its test; all changes are in `vnc_client` unless noted. Commits are named `… (story 9.5 review <row>)`.
  - **A — handshake deadline and stop-watch** (77ccd8d, 3f33726): vnc-rs' `try_start()` has no timeout, so the connect/login/finish phase is now `tokio::select!`-ed against a stop watcher polled every 100 ms and a 10 s `HANDSHAKE_TIMEOUT`; a silent server ends with `CannotReachHost("no VNC greeting within 10 s")` instead of hanging the thread, and a provider drop ends it. Tests: `silent_server_dropped_provider_closes_the_socket_within_one_second`, `silent_server_alone_times_out_the_handshake`.
  - **B — bounded refresh** (77ccd8d): `client.input(Refresh)` is wrapped in a 1 s `REFRESH_TIMEOUT` and selected on stop, so a server that stops reading ends the session with `Protocol("the server stopped responding")` instead of blocking forever. The triage row names no test and the fake server always reads, so this path is covered by the hardening itself.
  - **C — frame-paced event wait** (77ccd8d, 3f33726): the event-loop wait is now `min(EVENT_WAIT, time until the next refresh is due, time until the next frame is due when dirty)`, lifting the ~10 fps cap a fixed 100 ms wait imposed on a responsive server. Test: `responsive_server_yields_at_least_twenty_frames_per_second` (asserts ≥ 20 frames/s).
  - **D — quiet-period batch, a stopgap** (77ccd8d, 3f33726): vnc-rs 0.6.1 has no end-of-update marker, so a batch now ends only after a 4 ms `BATCH_QUIET` period with no event; an update split across two TCP reads therefore never yields a torn frame. Test: `split_raw_update_never_yields_a_torn_frame` (a 2 ms split produces no half-drawn frame). This is a stopgap only — vnc-rs is **not** patched or vendored; the real fix (a forked vnc-rs emitting end-of-update) is parked for the owner.
  - **E — flush the last frame** (77ccd8d, 3f33726): the `ClientNotRunning` path flushes the dirty screen through `send_latest` before ending, so the last picture is not lost when the server closes; the 400 ms close delay in `fake_server.rs` that masked the bug is removed. Test: `server_drop_ends_the_session_cleanly` (the picture arrives, then a clean end of stream, no error).
  - **F — hold the first black frame** (77ccd8d; QEMU test 81c95e8): the driver emits nothing until the first pixel rectangle arrives after connect (a mid-session resize keeps its cleared frame), so the all-black picture a `SetResolution` event used to produce is never emitted. The QEMU test now waits for a frame carrying a non-black pixel, so it can never pass on a black clear frame. Test: `qemu_delivers_the_first_frame_at_the_guest_size` (`--ignored`).
  - **G — error readable after boxing** (537ceb5): `VncError` is `Clone` and `VncProvider::error_handle()` returns a `VncErrorHandle` over a shared `Arc<Mutex<Option<VncError>>>`, so story 9.2 can read the failure after the provider is boxed in `VideoCapture`; `last_error()` reads the same slot.
  - **H — narrower `General` mapping** (646aa33): library-internal `General(_)` strings (unsupported security type, string-size limit, closed channel, ARD randomness, unknown auth result) map to `Protocol`; a genuine RFB 3.8 server refusal reason stays `LoginRefused`. Tests: `general_internal_strings_map_to_protocol`, `general_server_reason_stays_login_refused`.
  - **I — `ScreenTooLarge` wording** (a03bc24): the message names all three rejections — zero size, a side over 8192, or more than 8,294,400 pixels. Test: `screen_too_large_is_reported_clearly`.
  - **L — newest frame wins** (3f33726): `newest_frame_wins_while_unread` now asserts the first frame taken equals the newest picture; it previously could not fail, because `wait_for_exact_frame` skipped stale frames.
  - **M — ZRLE decode test** (3f33726): a ZRLE rectangle now goes through the real `VncProvider`. Test: `zrle_rectangle_is_decoded_to_the_expected_picture`. Orchestrator follow-up: the apparent "1024-byte ZlibReader limit" was the test's own `zlib_compress`, which gave `compress_vec` a 1024-byte capacity and so truncated its output. Fixed the helper; the test now sends a busy 130x70 rectangle (six tiles, partial edge tiles, >4 KiB compressed) and checks every pixel. vnc-rs ZRLE decoding is fine.
  - **N — tighter bounds** (3f33726): the refresh-paced test now asserts at most 31 refreshes/s (one jitter slot under the 30/s spec) and the drop test asserts 1 s. Test: `still_screen_sends_nothing_and_paces_refreshes`.
  - **O — ARD leak check** (7baf376): `apple_login_failure_names_ard` now checks the `Debug` form as well as `Display`, so a password cannot leak through either.
  - **P — zeroized copies** (cedd578): the password copy this crate makes is held in a `Zeroizing` string (vnc-rs takes `String`, so a copy is unavoidable) and the `VncLogin` doc is corrected to say the copy is wiped on drop.
  - **Q — error-text fixes** (abe68df): error messages use `Display` rather than `{other:?}` Debug; `ConnectError` is worded "the server refused or closed the handshake"; a `set_nodelay` failure is `Protocol`, not `CannotReachHost`; the resize `info!` logs only on a real size change; the QEMU panic-range text is fixed.
  - **R — syn-pin note** (plan, b4dafaa): the earlier claim that bindgen's `syn` had to be pinned to 2.0.117 was inaccurate — `syn` 2.0.117 and 3.0.10 already coexisted in the lock and the diff from adding this crate is additive only. The Task 1 note above is corrected.
  - Verification: `CARGO_TARGET_DIR=target/host cargo test -p vnc_client -- --test-threads=1` → 14 unit + 19 fake-server passed / 0 failed; each new timing test (C, D, N, A×2, E×2) run 5× → 5/5 each; QEMU `--ignored` 5× → 5/5 (a non-black pixel is seen); `make native-check` clean; `cargo clippy -p vnc_client --all-targets` → 0 errors (the remaining vnc_client warnings are the pre-existing `regions_overlap` too-many-args plus a new `items after a test module` style warning from the row H test module sitting mid-file — left as-is, the bar is no errors).

- Note for story 9.2 (reconnect), from review rows J and K: **J** — a mid-session resize past the screen limit surfaces as `Protocol`, not `ScreenTooLarge`, because vnc-rs flattens the oversized-desktop event to a string; story 9.2 reconnects on `Protocol`, and that reconnect then fails at connect with `ScreenTooLarge` and parks, which is acceptable. **K** — a server crash or reset ends the session with **no error** (vnc-rs treats read errors as EOF): end of stream without an error means "connection lost", so 9.2 should reconnect with backoff rather than treat it as a clean shutdown. **S** (`drain_batch` splitting multi-tile updates) is rejected — same root cause as D, covered there.

## Plan Change Log

- O2 (2026-12-21, owner, after build): triage row D's 4 ms quiet-period stopgap is replaced by vnc-rs PR #26 (https://github.com/HsuJv/vnc-rs/pull/26, `notify_update_end(true)` → `VncEvent::FramebufferUpdateEnd`), pulled in through the root `[patch.crates-io]` at mishushakov/vnc-rs rev e769a4ae. Its base is byte-identical to the crates.io 0.6.1 sources (only `example/` and `fuzz/` differ); its manifest says 0.6.0, so `vnc_client` requires `=0.6.0` and the patch pins `version = "=0.6.0"` (a looser requirement resolves to crates.io 0.6.1 and silently skips the patch). The driver hands out a picture only between updates; on close it flushes only a complete picture. The split-update test now uses a 40 ms gap. Lock file: only the vnc-rs entry changed (re-resolution tried to move bindgen to syn 3, reverted). Container `make check` fetches the git source fine. **TODO:** when PR #26 is merged and released, require that release and remove the patch entry.

## Review Triage Log

Pass 1 (lens quick, run by Opus, Qwen and Helium). Counts: high 4, medium 7, low 6, deferred 2, rejected 1. Opus confirmed A, C, D, E and G with runtime probes.

| # | Source | Finding | Verdict | Route | Evidence / action |
|---|---|---|---|---|---|
| A | all three | No deadline on the RFB handshake and the stop flag is not watched during connect/login: a silent server hangs the thread forever, provider drop does not end it (INV-1) | high | patch | `try_start()` has no timeout anywhere in vnc-rs. `tokio::select!` connect, login and `finish` against a stop watcher (polled ≤100 ms) and a 10 s handshake deadline → `CannotReachHost("no VNC greeting within 10 s")`. Test: silent fake server, provider dropped, socket closed within 1 s; silent server alone ends with that error |
| B | all three | `client.input(Refresh)` can block forever when the server stops reading | medium | patch | Wrap in a timeout (1 s) and select on stop; on timeout end the session with `Protocol("the server stopped responding")` |
| C | Opus+Helium | Fixed 100 ms `EVENT_WAIT` caps a responsive server at ~10 fps and delays a deferred dirty frame by up to 100 ms | high | patch | Wait = min(EVENT_WAIT, time until next refresh is due, time until next frame is due when dirty). Test lower bound: a server answering every request at once yields ≥ 20 frames/s |
| D | Opus+Helium | "`poll_event` returned None" is not end-of-update: an update split across TCP reads gives torn frames (20/22 torn in probe) | high | patch (stopgap) | vnc-rs 0.6.1 has no end-of-update marker. Stopgap: a batch ends only after a 4 ms quiet period with no event. Test: one update split over two writes 40 ms apart never yields a half-drawn frame **only if** the gap is under the quiet period — test with a 2 ms split and assert no torn frame. Real fix (patched/forked vnc-rs emitting end-of-update) parked for the owner |
| E | Opus | Last picture lost when the server closes: `ClientNotRunning` returns without sending the dirty screen | high | patch | Flush `take_frame` through `send_latest` before ending. Remove the 400 ms close delay in `fake_server.rs` that masked it |
| F | Helium+Qwen | Initial `SetResolution` emits an all-black frame before any pixels; the QEMU test passes on it | medium | patch | Do not emit until the first pixel rectangle after connect (mid-session resize keeps its cleared frame). QEMU test waits for a frame with a non-black pixel |
| G | Helium | `last_error()` unreachable once the provider is boxed in `VideoCapture` — story 9.2 cannot read it | medium | patch | `VncError: Clone`; `VncProvider::error_handle() -> VncErrorHandle` (shared `Arc<Mutex<Option<VncError>>>`), readable after the provider is moved; `last_error()` reads the same slot |
| H | all three | `General(_)` → `LoginRefused` is too broad (unsupported security type, string size limit, channel closed, ARD randomness, unknown auth result) | medium | patch | Map those known strings to `Protocol`; everything else from `General` stays `LoginRefused` (3.8 server refusal reason). Unit-test the mapping |
| I | all three | `ScreenTooLarge` text says "more than 8,294,400 pixels" but vnc-rs also rejects 0 size and sides over 8192; plan note promised fields | low | patch | Reword: "the remote screen size is not supported (zero, wider or taller than 8192, or more than 8,294,400 pixels)". Fix the plan note |
| J | Helium+Opus | Mid-session resize past the limit is reported as `Protocol` (vnc-rs flattens it to a string event) | medium | defer | Story 9.2 reconnects on `Protocol`; the reconnect then fails at connect with `ScreenTooLarge` and parks. Acceptable; noted for 9.2 |
| K | Opus+Helium | Server crash/reset ends with no error (vnc-rs treats read errors as EOF) | low | defer | Intended: end of stream without error means "connection lost", and 9.2 reconnects with backoff. Noted for 9.2 |
| L | Opus | `newest_frame_wins_while_unread` cannot fail (`wait_for_exact_frame` skips stale frames) | medium | patch | Assert the first frame taken equals the newest picture |
| M | Helium | Fake server never sends a ZRLE rectangle | medium | patch | Add a ZRLE update test through `VncProvider` (raw-subencoding tile is enough) |
| N | Helium | Tests use looser bounds than the spec (≤ 32 refresh/s, 2 s drop) | low | patch | Tighten to ≤ 31/s (one jitter slot) and 1 s |
| O | Qwen | ARD leak test checks `Display` only | low | patch | Also check `Debug` |
| P | Opus | Password copies are plain `String`s but the doc says "zeroed on drop" | low | patch | vnc-rs takes `String`, so copies are unavoidable; hold ours in `Zeroizing` and correct the doc |
| Q | Helium+Qwen | Small error-text issues: `{other:?}` Debug in messages, `ConnectError` wording, `set_nodelay` failure as `CannotReachHost`, resize `info!` on same-size, qemu panic range text | low | patch | Use Display; word `ConnectError` as "the server refused or closed the handshake"; `set_nodelay` → `Protocol`; log only on real size change; fix range text |
| R | Qwen | Plan note on a `syn` pin is inaccurate | low | patch | Lock diff is additive only; correct the note |
| S | Helium | `drain_batch` on current-thread runtime splits multi-tile updates | false | reject | Same root cause as D; covered there |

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
