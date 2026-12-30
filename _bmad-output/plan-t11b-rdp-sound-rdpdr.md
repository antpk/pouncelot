---
title: 'T11b: RDP sound needs the device channel'
type: bugfix
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: '5f3540f'
route: full
route_source: pinned
risk: medium
review: thorough
review_source: pinned
lenses_ran: [blind-hunter, edge-case-hunter, verification-gap, intent-alignment]
followup_review_recommended: false
review_loop_iteration: 0
context:
  - '_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md'
  - 'AGENTS.md'
  - '_bmad-output/plan-t11-rdp-sound.md'
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** RDP sound is silent on a Windows 11 virtual machine. We announce `rdpsnd` but not `rdpdr`, and Windows sends nothing on the sound channel without it (item 5.12).

**Approach:** With sound on, also announce `rdpdr` and answer its start, sharing nothing (owner, 2026-12-29). Say in the log how far the sound got. Success: the owner hears the Windows machine.

## Boundaries & Constraints

**Always:** only with sound on; with sound off every byte is as before T11. Nothing is ever shared: the device list is empty, every device request is refused, a test keeps it so. A broken or oversize message on `rdpdr` never ends the session or the picture, also during `reactivate`. No panic, no `.unwrap()` in production code, no state that grows. The client name is the neutral one the connection already sends. Log lines at most once per connection, nothing private in them.

**Never:** drives, printers, ports, smart cards, clipboard, microphone, UDP, `drdynvc`; a new package; writing to the IronRDP project; `cargo fmt` over whole files; names or addresses of computers in committed text.

</frozen-after-approval>

## What Windows checks (read, not run)

FreeRDP at 6484471, IronRDP at a0d1161, Microsoft Open Specifications as published on 2026-12-29.

**Certain**
1. [MS-RDPEA] Appendix A <1>: if `RDPDR` is not announced, Windows "will not issue any communication on the RDPSND channel". [MS-RDPEFS] Appendix A <1> says the same the other way round. T11 read only the second.
2. FreeRDP switches device redirection on with sound (`client/common/cmdline.c`, "rdpsnd requires rdpdr to be registered"). IronRDP's own client attaches an empty `Rdpdr` with its sound channel.
3. [MS-RDPEFS] start: server announce → client announce reply and client name, both at once (3.2.5.1.3, 3.2.5.1.4); server capability request → client capability response at once; server client ID confirm → the client may announce devices. The server repeats the announce after logon, which restarts the sequence.
4. Not causes: Client Info flags (neither `NOAUDIOPLAYBACK` nor `REMOTECONSOLEAUDIO`, as FreeRDP's `/sound`); channel options (IronRDP sends none, FreeRDP `INITIALIZED|ENCRYPT_RDP`; [MS-RDPBCGR] 2.2.1.3.4.1 says the server ignores both); the quality mode message (IronRDP sends High for version 6 and up, as FreeRDP); training confirm (answered).

**Guesses (only a real machine can show)**
- Whether Windows 11 waits for the whole start or only for the announced name. We complete the whole start, so it does not matter.
- The device list: FreeRDP sends none when it has no devices; IronRDP sends an empty one ("3.1.3 requires an initial device list"). We send the empty one.
- Formats: we offer only 16-bit PCM from the server's list. Windows normally offers PCM; the new log line shows it if not.
- Our format reply has flags `ALIVE` (FreeRDP adds `VOLUME`, which is optional) and the server's own version (FreeRDP sends 8).
- Login: `ironrdp-connector` cannot take channel messages before the session is active (it decodes any frame as its own PDU). IronRDP's client uses the same connector with the same two channels, so Windows is taken not to send them that early. If login breaks off only with sound on, this is it.

## I/O & Edge-Case Matrix

| ID | Input | Expected |
|----|-------|----------|
| P1 | Server announce (version 1.13, client id) | Announce reply (1, min(13, server minor), same id), then client name: Unicode flag 1, code page 0, byte length with NUL, `pouncelot` in UTF-16LE |
| P2 | Server capability request, with any capability sets | One capability response with the general set only (44 bytes, version 2) |
| P3 | Client ID confirm | Device list announce with count 0 |
| P4 | User logged on; device reply; printer data; unknown packet or component | No reply |
| P5 | Device I/O request, any major function, known or not | One completion: same DeviceId and CompletionId, `0xC0000001`, then zeros: 5 bytes for create, write, lock; 4 for the rest |
| P6 | Cut or empty message, request shorter than its header | No reply, no panic, no error |
| P7 | A whole start repeated (after logon) | Answered again the same way |
| S1 | Message over 64 KiB, or a broken chunk on `rdpdr` | Dropped, one warning, session goes on |
| S2 | `rdpdr` message during `reactivate` | Answered by the channel; the activation sequence does not see it; the deadline still holds |
| D1 | Sound on / off | Connect Initial names both `rdpsnd` and `rdpdr` / neither |
| L1 | Login, formats, first sound, device channel start, device request | One info line each per connection (the device request a warning) |

## Design Notes

**Our own small channel, not `ironrdp-rdpdr` 0.10.0.** The library fits our pins, but it is about 4,500 lines of code besides tests, parses printer, port, smart card and drive messages from the server, asks to be compressed (sharing the picture's decompressor), returns an error for unexpected packets, and can share devices if a later change gives it some. Ours reads a 4-byte header and at most five numbers, holds no device type at all, adds no package, and cannot share anything. The cost: we own about 150 lines of protocol, checked byte for byte against the specification.

**Stateless.** Each message gets its answer on its own; the only stored values are the client name, the server's minor version and "already logged" flags. No order is enforced, so an odd order cannot wedge it, and a hostile server gets one small answer per message.

**The client ID** is echoed. The specification wants a random one only for server minor versions below 12 (older than Windows 10).

**Extend, do not copy.** `add_sound` attaches both channels. The one `sound_channel: Option<u16>` becomes a small set of the two ids that `process_server_pdu` and `reactivation_step_read` both ask.

## Code Map

- `crates/rdp_client/src/devices.rs` (new) -- the channel: `SvcProcessor` + `SvcClientProcessor`, name `rdpdr`, `compression_condition` `Never`, `max_message_size` 64 KiB; declare in `lib.rs`. Replies as `SvcMessage::from(Vec<u8>)` (`ironrdp-svc` implements `SvcEncode` for `Vec<u8>`). Shape like `SoundChannel` in `sound.rs`.
- Ids (little endian u16): component core `0x4472`; server announce `0x496E`, announce reply `0x4343` (same as client ID confirm), name `0x434E`, server capability `0x5350`, client capability `0x4350`, device list `0x4441`, device reply `0x6472`, I/O request `0x4952`, I/O completion `0x4943`, logged on `0x554C`.
- Capability response: `numCapabilities` 1, pad 0; header type 1, length 44, version 2; osType 0, osVersion 0, major 1, minor, ioCode1 `0x3FFF`, ioCode2 0, extendedPDU `0x6` (display name, user logged on), extraFlags1 0, extraFlags2 0, special devices 0.
- I/O request body after the header: DeviceId, FileId, CompletionId, MajorFunction, MinorFunction (u32 each). Create 0, write 4, lock `0x11`.
- `crates/rdp_client/src/driver.rs` -- `add_sound` (~212, attach `DeviceChannel::new(connector.config.client_name.clone())`), `SoundFault`/`process_server_pdu` (~325-375), `ReactivateStep`/`reactivation_step_read` (~377-459), `Session::new` (~509, look up both ids), its tests; `driver_sound_tests.rs` (`connection_result` builds the channel set).
- `crates/rdp_client/tests/sound_announce.rs` -- rows D1.
- `crates/rdp_client/src/sound.rs` -- `choose_formats` and `wave` log lines, once per handler.
- Logger: Linux shows only errors without `RUST_LOG` (`cli_interface/src/startup/log_setup.rs`); Windows and macOS apps log info to `pouncelot.log`.

## Tasks & Acceptance

**Execution** (one Qwen task each, tests first):
- [x] A1 `devices.rs`, `lib.rs` -- the channel and its start, P1-P4, P7 -- Windows needs it for sound
- [x] A2 `devices.rs` -- refusals and broken input, P5, P6 -- nothing is ever served
- [x] B `driver.rs`, `driver_sound_tests.rs`, `tests/sound_announce.rs` -- wire it in, S1, S2, D1
- [x] C `sound.rs`, `devices.rs`, `driver.rs` -- log lines, L1
- [x] D `README.md`, `docs/configuration.md`, `plan-t11-rdp-sound.md` -- one sentence: the channel is announced with nothing shared; short correction of finding 5 (the thread itself)

**Acceptance Criteria:**
- WHEN sound is on, the system shall announce `rdpsnd` and `rdpdr` and complete the `rdpdr` start with an empty device list.
- WHEN the server asks anything about a device, the system shall answer with a failure and touch nothing on this computer.
- WHEN sound is off, the system shall send what it sent before T11.

## Implementation Notes

- Investigation and plan by the thread itself; the protocol points were to be checked there anyway.
- Plan approved by the brief from the planning thread, which carries the owner's decision; no open questions.
- C (this commit): the log lines. `SoundHandler` in `crates/rdp_client/src/sound.rs` gains two `Cell<bool>` once-only flags (`formats_logged`, `first_sound_logged`; `Cell` because the library calls `choose_formats` on `&self`, and `Cell<bool>` stays `Send`): `choose_formats` logs one info line "RDP sound: the server offers N formats (tag/rate/channels/bits, at most 8 entries), we accept M (...)"; when nothing is kept the existing warning stays, prefixed "RDP sound:" and also once. `wave` logs one info line "RDP sound: the first sound arrived (R Hz, C channels)" after the whole-frames check. `DeviceChannel` in `crates/rdp_client/src/devices.rs` gains three `Cell<bool>` flags: the server announce logs "RDP device channel: the server started it; nothing is shared", the client ID confirm logs "RDP device channel: answered with an empty device list", and the first device request that gets a refusal logs the warning "RDP device channel: the server asked for a device although none is shared; refused" (a request cut short of its 20 bytes gets no reply and no warning, as before). `Session::new` in `crates/rdp_client/src/driver.rs` logs, only when a `SoundChannel` is present in the static channel set: "RDP sound: the server opened the sound channel" or, when the id is `None` or 0, a warning that the server gave it none; the same two for the device channel. `Session::new` runs once per connection, so no flag is needed there. No line carries a host, user, computer or client name, or sound data. New test-only file `crates/rdp_client/src/log_capture_tests.rs`, declared `#[cfg(test)]` in `lib.rs`: a capturing logger storing the lines per thread, installed once behind a `Once`. The two new tests `l1_the_sound_log_lines_come_once_per_connection` (sound.rs) and `l1_the_device_channel_log_lines_come_once_per_connection` (devices.rs) run a negotiation plus a wave twice, and a device start plus two device requests twice, on the same channel object, and check each line appears exactly once and no line contains `pouncelot`; each drains the thread's lines first, so earlier tests on the same thread (which now also log) cannot pollute the counts. Tests first, seen red: both failed with 0 matching lines against the pre-C code. Decision: the offer info line is logged even when nothing is kept, so a silent machine shows what the server offered and why nothing was accepted; the brief's "the warning stays" is read as the warning remaining alongside it, not instead of it. The existing `stream_answers_sound_and_ends_on_the_closed_connection` test in `driver_sound_tests.rs` also asserts the two login lines (once each, no `no id` warning, no `pouncelot` in any line), so the login part of matrix row L1 is covered too; its `lib.rs` declaration and this test are the only files beyond the three the task names.
- A2 (this commit): the device I/O refusal arm goes on the same `(component, packet id)` match in `crates/rdp_client/src/devices.rs`: a core `0x4952` request whose body holds at least the 20 bytes of its five numbers gets exactly one completion -- component `0x4472`, packet id `0x4943`, the same DeviceId and CompletionId, IoStatus `0xC0000001`, then zero bytes, 5 for create `0x00`, write `0x04` and lock control `0x11` and 4 for every other value including unknown ones; a request cut short of its 20 body bytes gets no reply. The completion body carries no FileId, matching IronRDP 0.10.0's `DeviceIoResponse` (DeviceId, CompletionId, IoStatus). Tests first, seen red against the pre-A2 code: a 15-row major-function table compared byte for byte, every truncation of a request from 0 to 23 bytes, and a loop over every packet id `0..=0xFFFF` on the core and another component with a junk body asserting no panic, no error and at most two replies. The matrix audit covers P5 and P6 (this task); P1-P4 and P7 stay covered by the A1 tests, and S1, S2, D1, L1 belong to tasks B, C and D.
- B (this commit): `add_sound` in `crates/rdp_client/src/driver.rs` attaches `DeviceChannel::new(client_name)` beside `SoundChannel` when a sink is present, so the Connect Initial names `rdpsnd` and `rdpdr`; without a sink nothing changes. `Session::new` looks both channel ids up with `get_channel_id_by_type` into a new `ChannelPair { sound, device }` with one `on_one_of_them` method; `process_server_pdu` and `reactivation_step_read` both use it, so a broken or oversize frame on either channel is warned about once (`ChannelFault`, renamed from `SoundFault`) and dropped, and during `reactivate` frames of both channels go to the stage, never to the activation sequence, with the same deadline check. `ReactivateStep::Sound` renamed `Channel`. A broken frame on any other channel still ends the session. `#[allow(dead_code)]` removed from `mod devices` in `lib.rs`. Tests first, seen red: the two new driver tests failed to compile against the pre-B code and `the_connect_initial_announces_rdpsnd_and_rdpdr_with_a_sink` failed with "the announced channels are missing rdpdr"; with the attach and the device routing taken back out, both key tests failed ("missing rdpdr"; "the device PDU went to the activation sequence"), then the code was put back. `driver_sound_tests.rs` only gained the device channel at 1006 in its hand-built `ConnectionResult` so `Session::new` finds it.
- A1: `DeviceChannel` in `crates/rdp_client/src/devices.rs` answers the start of the channel (P1 announce reply + client name, P2 general capability set only, P3 empty device list, P4 silence for everything else, P7 repeatable) with hand-written byte tests; declared in `lib.rs` behind `#[allow(dead_code)]` for task B. Minor-version clamp: the announce reply and the capability response both carry `min(13, server minor)`, defaulting to 13 before any announce, so a capability request that arrives first is answered with the version this client implements. The client id is always echoed (the plan's choice), not re-randomised for old servers. A2's refusal arms go on the same `(component, packet id)` match.

## Auto Run Result

Status: built

- Summary: review fixes only, no behaviour change beyond the two the review asked for. (1) A channel id of 0 means no channel: `Session::new` filters it out at the two lookups, so `ChannelPair` never holds 0 and the log match is a plain `Some`/`None`. (2) The broken-frame warning now says which channel it is on: `ChannelPair::which` names the channel a frame is on, `ChannelFault` keeps one warned flag per channel, and the line starts with "RDP sound:" or "RDP device channel:" -- still once per channel per session, so a broken device frame no longer hides a later broken sound frame. (3) The `add_sound` test now asserts the attached device channel carries the connector's client name, through a test-only accessor on `DeviceChannel`. (4) A test pins that after a server announce of version 1.5 the capability response carries minor 5. (5) The first stream test also sends a broken chunk on the device channel, so `Session::stream` is shown to survive it. (6) Stale comments cleaned: the `devices.rs` header and the `lib.rs` module comments describe what is there now, and `sound.rs` ends with a newline.
- Files changed: `crates/rdp_client/src/driver.rs` (the 0-id filter, `ChannelKind`, `ChannelPair::which`, per-channel `ChannelFault` flags, the new warn-once test, the client-name assertion); `crates/rdp_client/src/devices.rs` (the test-only `client_name` accessor, the capability-minor test, the header comment); `crates/rdp_client/src/driver_sound_tests.rs` (the broken device chunk in the first test); `crates/rdp_client/src/lib.rs` (module comments); `crates/rdp_client/src/sound.rs` (trailing newline); this plan file.
- Review: none, no lenses launched (route `none`).
- Verification: tests written first and seen red -- `a_broken_frame_is_warned_once_per_channel` failed with 0 matching lines against the pre-fix code (the shared flag warned once for the session and the line named neither channel), and `add_sound_sets_up_the_sink_and_leaves_everything_else_alone` failed with "wrong-name" against a temporary other name in `add_sound`, then was put back. The capability-minor test passed immediately: it pins behaviour the clamp already had. `podman run ... pouncelot-build-t8 cargo test -p rdp_client -- --test-threads=1` -- 45 lib tests passed, 0 failed (2 new); `certificate` 7 passed; `sound_announce` 2 passed; `windows` 6 ignored. `cargo clippy -p rdp_client --all-targets` in the same image: 99 warnings, the same as the baseline, so no new warning.
- Residual risks: the owner's manual check on a real Windows machine remains the only way to confirm sound arrives end to end. The repository's formatting backlog is untouched (no whole-file `cargo fmt`, per the boundaries).

## Previous Auto Run Result (C)

- Summary: task C only. A silent machine is now explainable from the log. With sound on, `Session::new` says once whether the server opened the sound and device channels (or gave either no id, as a warning). The sound channel says once what the server offered and what is accepted (`tag/rate/channels/bits`, at most 8 each; the old "no playable format" warning stays, prefixed and once), and once when the first sound arrives (rate and channels only). The device channel says once that the server started it and nothing is shared, once that the answer was an empty device list, and warns once when the server asks for a device although none is shared. Every line is once per connection at most (`Cell<bool>` flags on the channel structs; `Session::new` runs once per connection), and no line carries a host, user, computer or client name, or sound data.
- Files changed: `crates/rdp_client/src/sound.rs` (the two flags, `format_list`, the offer/first-sound lines, the L1 test); `crates/rdp_client/src/devices.rs` (the three flags, the three lines, the `io_request` test helper, the L1 test); `crates/rdp_client/src/driver.rs` (`Session::new` logs the two channel states when a `SoundChannel` is present); `crates/rdp_client/src/lib.rs` (declare the test-only capturing logger); `crates/rdp_client/src/log_capture_tests.rs` (new, test code only: a per-thread capturing logger behind a `Once`); `crates/rdp_client/src/driver_sound_tests.rs` (login-line assertions in the existing stream test); this plan file (C ticked, notes and result).
- Review: none, no lenses launched (route `none`).
- Verification: tests written first and seen red — both L1 tests failed with 0 matching lines against the pre-C code (`exactly once: []`). `podman run ... pouncelot-build-t8 cargo test -p rdp_client -- --test-threads=1` -- 43 lib tests passed, 0 failed, including the 2 new L1 tests; `certificate` 7 passed; `sound_announce` 2 passed; `windows` 6 ignored. The L1 filter run 10 times in a row: 2 passed every time. `bash scripts/check-source-kinds.sh`: OK. `cargo clippy -p rdp_client --all-targets` in the same image: 99 warnings with and without the change (baseline compared by stashing), so no new warning; the one the new file first added (`thread_local` initializer) was fixed. The plan-wide gates (`ci-local`, `check-windows`, `check-macos`, `cargo check -p cli_interface --no-default-features`) were not run in this single-task pass, per the task brief's scoped command; the change adds no platform-specific code and no dependency, and rdp_client's public API is unchanged.
- Residual risks: task D (docs) is not done. The owner's manual check on a real Windows machine remains the only way to confirm sound arrives end to end; the log lines now say how far a silent connection got. The offer line logs even when nothing is accepted, which is deliberate (the silent machine shows what was offered).

## Previous Auto Run Result (B)

- Summary: task B only. The device channel is now wired into the driver: with a sound sink the connector attaches `DeviceChannel` beside `SoundChannel`, so the Connect Initial announces both `rdpsnd` and `rdpdr`; without a sink nothing changes. The session remembers both channel ids in a `ChannelPair`; a broken or oversize X224 frame on either is warned about once and dropped instead of ending the session, and during reactivation frames of both channels are answered by the stage and never reach the activation sequence, with the same deadline check as before. A broken frame on any other channel still ends the session.
- Files changed: `crates/rdp_client/src/driver.rs` (`ChannelPair`, `ChannelFault`, `add_sound`, `process_server_pdu`, `reactivation_step_read`, `Session`, two new tests and updates to the existing S1/M1/R1/R2/S2/D2 tests); `crates/rdp_client/src/driver_sound_tests.rs` (device channel at 1006 in the hand-built `ConnectionResult`); `crates/rdp_client/src/lib.rs` (removed `#[allow(dead_code)]` from `mod devices`); `crates/rdp_client/tests/sound_announce.rs` (D1 checks both channel names); this plan file (B ticked, notes and result).
- Review: none, no lenses launched (route `none`).
- Verification: tests written first and seen failing — the new driver tests did not compile against the pre-B code, and `the_connect_initial_announces_rdpsnd_and_rdpdr_with_a_sink` failed with "the announced channels are missing rdpdr". With the `DeviceChannel` attach and the device routing removed, both key tests failed as expected ("missing rdpdr" and "the device PDU went to the activation sequence"), then the code was restored. `podman run ... pouncelot-build-t8 cargo test -p rdp_client -- --test-threads=1` -- 41 lib tests passed, 0 failed, including the 2 new driver tests; `certificate` 7 passed; `sound_announce` 2 passed; `windows` 6 ignored. `cargo clippy -p rdp_client --all-targets` in the same image: the only rdp_client findings are the pre-existing `driver.rs` backlog (too many arguments, type complexity) that the baseline run also showed.
- Residual risks: tasks C and D are not done (C: log lines; D: docs). A real Windows machine is still the only way to confirm sound arrives end to end (task C's manual check). The device channel's 64 KiB message size limit applies to device traffic; sound frames are unaffected.

## Previous Auto Run Result (A2)

- Summary: task A2 only. Every device I/O request on the core component, known or unknown major function, is refused with exactly one Device I/O Completion: the same DeviceId and CompletionId, IoStatus `0xC0000001`, then zero bytes -- 5 for create, write and lock control, 4 for every other value. Nothing on this computer is read, written or opened. A request whose body is shorter than its 20 bytes gets no reply; no input of any length or content panics, errors, or answers more than twice per message. The channel is still not attached to any connection until task B.
- Files changed: `crates/rdp_client/src/devices.rs` (the refusal arm, `device_io_completion`, and the three new tests); this plan file (A2 ticked, notes and result).
- Review: none, no lenses launched (route `none`).
- Verification: tests written first and seen failing against the pre-A2 code (`p5_device_io_requests_get_one_unsuccessful_completion` red), then `podman run ... pouncelot-build-t8 cargo test -p rdp_client -- --test-threads=1` -- 39 lib tests passed, 0 failed, including the 3 new `devices::tests`. `cargo clippy -p rdp_client --all-targets` in the same image: no findings on `devices.rs` (the two rdp_client warnings are the existing `driver.rs` backlog).
- Residual risks: tasks B, C and D are not done (B: wiring in `driver.rs`; C: log lines; D: docs). The 5-versus-4 zero-byte rule follows the task brief and IronRDP's `DeviceIoCompletion::Padded`; a real Windows machine is the only way to confirm it matters (task C's manual check). The completion carries no FileId, as IronRDP's does not.

## Previous Auto Run Result (A1)

- Summary: task A1 only. The static `rdpdr` channel `DeviceChannel` now answers the start of the channel byte for byte from MS-RDPEFS 2.2: the server announce is answered with the announce reply (version 1, minor clamped to 13, the server's client id echoed) and the client name; a capability request with any sets is answered with the general capability set only (44 bytes, version 2); the client ID confirm is answered with an empty device list; every other packet and component gets no reply, and short or cut messages get no reply and no panic. Task B wires the channel in; task A2 adds the device I/O refusals on the same `(component, packet id)` match.
- Files changed: `crates/rdp_client/src/devices.rs` (new, the channel and its hand-written byte tests); `crates/rdp_client/src/lib.rs` (declare `mod devices;` behind `#[allow(dead_code)]`); this plan file (A1 ticked, notes and result).
- Review: none, no lenses launched (route `none`).
- Verification: `podman run ... pouncelot-build-t8 cargo test -p rdp_client -- --test-threads=1` — 36 lib tests passed, 0 failed, including the 7 new `devices::tests` (P1, P1 clamp, P2, P3, P4, P6 start, P7); tests were written first and seen red against a stub before the implementation. `cargo clippy -p rdp_client --all-targets` in the same image: no findings on the new file. `rustfmt` applied to the new file only.
- Residual risks: tasks A2, B, C and D of this plan are not done (A2: refusals and broken input, P5 and the rest of P6; B: wiring in `driver.rs`; C: log lines; D: docs). The channel is declared but not attached to any connection yet, so nothing changes for users until task B. The capability response carries the server's minor version clamped to 13, defaulting to 13 when a capability request arrives before any announce; a server that demands a different minor would notice only in later tasks' tests.

## Plan Change Log

## Review Triage Log

Adversarial (blind-hunter), edge-case-hunter and intent-alignment: Gemini Helium. Verification-gap: Qwen (medium). Reviewed against 5f3540f. Question put to all: can a server get anything from this computer through `rdpdr`? Answer of all: no; it gets only the version and client id it sent, the name `pouncelot`, a fixed capability set, an empty list and refusals.

| Finding | Verdict | Evidence | Route |
|---|---|---|---|
| Channel id 0 is logged as missing but still matched (adversarial, edge) | low | True of the code; no data frame uses channel 0. | patch: filtered at the lookup |
| One warned flag for both channels hides the second fault, and the line has neither prefix (adversarial, edge, intent) | low | True; the docs send the owner to those prefixes. | patch: one flag and prefix per channel, test seen failing |
| No test sees which client name `add_sound` gives the channel (verification-gap) | medium | Pre-verified. | patch: assertion, seen failing with another name |
| The once-per-session warning is checked only by a flag (verification-gap) | low | Pre-verified. | patch: the new test counts the lines |
| Server minor in the capability response untested (adversarial) | low | P2 ran on a fresh channel. | patch: test |
| No broken `rdpdr` frame goes through `Session::stream` (intent) | low | Only the helper had it. | patch: added to the stream test |
| Stale "task B" comments; no newline at the end of `sound.rs` (adversarial, verification-gap) | low | True. | patch |
| An `rdpdr` message during login would end the login (edge; known risk in this plan) | maybe-false (high) | The connector does decode any frame as its own PDU. Whether Windows sends one that early cannot be read. Teleport (production, against Windows) and IronRDP's own client attach the same two channels and log in with the same `connect_finalize`. | defer; a real machine settles it |
| Replies can block the session past the login deadline (adversarial, edge) | false | Each write has a 2 s limit, the deadline is checked before the next frame is handled, and `reactivate` runs inside the stop `select`. One small answer per message. | reject |
| Capability request and announce are answered without checking length or major version (adversarial, edge) | low | A broken server gets a fixed reply; nothing of ours is in it. | reject |
| `ioCode1` offers all requests (adversarial) | false | [MS-RDPEFS] 2.2.2.7.1: those 14 bits are "unused, always set". | reject |
| "No playable format" warning only for the first offer (adversarial) | low | Lines are once per connection by the intent. | reject |
| The client name has no length limit (adversarial) | false | The only value is the constant `pouncelot`. | reject |
| A server can give `rdpdr` the id of another channel (edge) | low | It can only end or spoil its own session. | reject |
| A compressed chunk on `rdpdr` uses the decompressor the picture shares (edge) | low | As accepted for sound in T11. | reject |
| Sound-off bytes are compared only by channel names (intent) | false | `add_sound` returns before touching the connector, and a test checks its settings stay. | reject |
| Success on a real machine is not shown (intent) | false | By design: the owner listens. | reject |
| Test logger ignores a second `set_logger` (adversarial) | low | Test code; it would fail loudly. | reject |
| README changes the SPICE sentence (intent) | false | The owner reported that sound works; the old sentence was no longer true. | reject |

The review fixes were read again by Gemini Helium: no real problems found.

## Verification

The `ci-local` commands, `check-windows`, `check-macos` (all with the image `pouncelot-build-t8` from `make -n`), `scripts/check-source-kinds.sh`, `cargo check -p cli_interface --no-default-features`, the new tests many times in a row. On `main`: 2,177 passed, 57 ignored.

Manual (owner): initiative 1.6, the RDP list.

Performed on 2026-12-29 on the fixed code, all passed: clippy and all tests as in `ci-local` (2,193 passed, 0 failed, 57 ignored), `cargo check -p cli_interface --no-default-features`, `check-windows`, `check-macos`, `scripts/check-source-kinds.sh`, and the `rdp_client` tests 30 times in a row.

Residual risks:

- Not tried against a real Windows machine. The cause rests on Microsoft's document and on what other clients do.
- A device channel message that arrives during the login would probably end it (deferred, see `deferred-work.md`). If RDP login fails only with sound on, `audio_enabled: false` avoids it.
