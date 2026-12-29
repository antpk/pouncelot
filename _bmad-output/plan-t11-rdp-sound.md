---
title: 'T11: RDP sound'
type: feature
ticket: ''
created: '2026-12-29'
status: done
baseline_revision: '35f988f'
route: full
route_source: pinned
risk: medium
review: thorough
review_source: pinned
lenses_ran: [adversarial, edge-case-hunter, verification-gap]
followup_review_recommended: false
review_loop_iteration: 0
context:
  - '_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md'
  - 'AGENTS.md'
  - '_bmad-output/plan-t9-sound-player.md'
  - '_bmad-output/plan-t10-spice-sound.md'
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

Items 5.8, 5.9 and the RDP part of 5.10: an RDP source (a Windows machine) has sound through T9's player, on Linux, Windows and macOS builds. Sound starts when the machine starts playing, stops cleanly, starts again and may change format while running. Switching, a pause or a lost connection is silent at once, and coming back plays nothing old. The settings for sound are respected. A server without sound works as before: a sound fault never ends the session. Only uncompressed 16 bit PCM. No microphone, no clipboard, no drives, no UDP: the sound channel is a static channel on the connection we already have, and with sound off everything is sent exactly as today. 5.10 stays open: the ring was measured with a fast and a slow clock in T10, and RDP does not behave differently (every block is confirmed at once, so the server is never slowed down by us). What is left is listening to a real machine.

## Boundaries & Constraints

**Always:** no `.unwrap()` in production code (release is `panic = "abort"`, a panic kills the app); a sound fault never ends the session or delays the session loop; no unbounded growth (T9's ring holds 200 ms and drops the excess); tests first, no test depends on lucky timing; tests single-threaded, no real server, sound device or `/dev/video*`; only the formats T9's player takes are announced; `ironrdp-rdpsnd` pinned exactly `=0.12.0` like the other IronRDP pins.

**Never:** microphone (`enable_audio_capture` stays false); `redirect_multiple_audio_devices`; the rdpdr device channel (see finding 5); UDP audio (`with_datagram_port`); a new crate or a new library for the user; `cargo fmt` over whole files; computer names, addresses or home folders in committed text (this repository is public).

## What the IronRDP source says (read, not run)

Library files are cited as `crate src/file.rs:line`. Versions read: ironrdp-rdpsnd 0.12.0, ironrdp-connector 0.14.0, ironrdp-session 0.15.0, ironrdp-svc 0.11.0, ironrdp-pdu 0.12.0.

1. **The four Config fields and the bytes they change** (ironrdp-connector src/lib.rs:403 `enable_audio_playback`, :406 `enable_audio_capture`, :420 `redirect_multiple_audio_devices`, :424 `audio_playback_mode`; helper `audio_playback_mode()` at src/lib.rs:515-520). In the Client Info PDU (ironrdp-connector src/connection.rs:2812-2828): `audio_playback_mode()` Client → no flag; Server → `NO_AUDIO_PLAYBACK | REMOTE_CONSOLE_AUDIO`; Disabled → `NO_AUDIO_PLAYBACK` alone; `enable_audio_capture` → the `AUDIO_CAPTURE` flag (:2822-2824); `redirect_multiple_audio_devices` → `MULTIPLE_AUDIO_DEVICES` (:2826-2828). With sound on, only one field changes: `audio_playback_mode: Some(AudioPlaybackMode::Client)` (the deprecated `enable_audio_playback` stays false; the comment at connection.rs:2812 says other clients send the no-audio-playback flag together with remote console audio, and `Client` mode sends neither flag — the server then offers sound). `enable_audio_capture` and `redirect_multiple_audio_devices` stay false exactly as today.
2. **Attaching a static channel** (ironrdp-connector src/connection.rs): `ClientConnector` owns `pub static_channels: StaticChannelSet` (:458, empty from `ClientConnector::new` at :523-528). `pub fn attach_static_channel<T>(&mut self, channel: T) where T: SvcClientProcessor + 'static` (:1036-1054) registers it under a `TypeId` key; it refuses with a `warn!` (no error) when the set is full or the key is taken. Channel IDs are assigned during connect by zipping our keys with the server's announced static channel IDs (`attach_channel_id_by_key`, :2089-2102), so attach before connect. The channels are joined during `connect_finalize`: on `ConnectionActivationState::Finalized` they are moved into `ConnectionResult.static_channels` (:2506-2523, field at :173). Our `Session::new` already passes `connection.static_channels` to the `ActiveStageBuilder` (crates/rdp_client/src/driver.rs:350), so attaching on the connector before connect is the whole wiring; nothing else in the session path changes.
3. **The replies are sent by the session, not by us.** `ActiveStage::process` (ironrdp-session src/active_stage.rs:259) runs the X224 processor; for a static channel it calls `svc.process_with_decompression(...)` and wraps every returned PDU as `ProcessorOutput::ResponseFrame` (ironrdp-session src/x224/mod.rs:334-347). Our driver already writes `ResponseFrame` outputs (crates/rdp_client/src/driver.rs:471-473). So the format reply, the quality-mode reply, the training confirm and the wave confirm all leave by themselves; driver.rs adds nothing. The wave confirm is sent for **every** wave: `play_and_confirm` (ironrdp-rdpsnd src/client.rs:352-383) always returns one `WaveConfirm` per wave, timestamp `wave_ts + delay_ms` where `delay_ms = (held + playback_latency()).as_millis() % 0x1_0000`; without `with_clock` `held` is zero and `playback_latency` defaults to `Duration::ZERO` (src/client.rs:80-83), so the confirm carries the server's own timestamp. A wave whose format is out of range still gets its confirm (finding 4).
4. **Untrusted input.** The handler side is infallible and the library swallows almost everything:
   - Malformed PDU bytes or an unknown message type: the decode fails (`invalid_field_err! "Unknown audio output PDU type"`, ironrdp-rdpsnd src/pdu/mod.rs:1550-1551), the error is logged (`error! "Ignoring malformed RDPSND PDU"`, ironrdp-rdpsnd src/client.rs:455-460) and answered with an empty reply — no panic, no `Err`.
   - Format number out of range: `warn! "Ignoring wave with out-of-range format_no"`, no playback, confirm still sent (src/client.rs:338-346).
   - Wave payload before formats are agreed (state `Stop` or anything but `Start`/`ExpectingWave`): `error! "Invalid state"`, empty reply (src/client.rs:540-543). Note `Stop` is sticky for the static channel — after it the channel is silent until the connection is new.
   - Cut or empty packets: a wave shorter than its `WaveInfo` said is confirmed without playback (src/client.rs:423-433); a payload with no pending `WaveInfo` is dropped. `WavePdu::decode` refuses audio lengths under 4, so the slice in `finish_pending_wave` cannot panic.
   - **Unlimited memory by default.** The chunk layer below the processor gathers a message up to the length the server declares (a `u32`), and a processor has no limit unless it says one (`SvcProcessor::max_message_size`, ironrdp-svc src/lib.rs, default `None`; the connector sets none for the set). One rdpsnd message is at most a few bytes over 65535, so our channel is a wrapper around `Rdpsnd` with a limit of 128 KiB.
   - **A broken chunk ends the session.** `ironrdp-svc` returns `Err` for bad chunking or a message over the limit, before the processor sees it; it reaches `ActiveStage::process`. We catch it in the driver: an error for a PDU on the sound channel is logged once and the session goes on. The chunk layer resets itself after an error. One case stays: a server that sends the channel bulk-compressed and breaks the compressed data damages the shared decompressor, which the picture uses too.
   - **Odd wave lengths.** `SoundFeed::write` keeps a half frame for the next write, which is right for a stream and wrong here: one wave with a stray byte would shift every later sample and give noise. The handler cuts each wave to whole frames.
5. **rdpdr.** The only mention in the library is the doc on `pub struct Rdpsnd` (ironrdp-rdpsnd src/client.rs:728-730): "Required for rdpdr to work: [MS-RDPEFS Appendix A<1>]". The README and CHANGELOG say nothing. IronRDP's own client source is not on this machine, so what it attaches cannot be verified here. Checked in public sources on 2026-12-29: MS-RDPEFS Appendix A note <1> says the dependency is the other way round (without RDPSND the server sends nothing on RDPDR), and IronRDP's own client chooses a sound backend for playback whether or not rdpdr is attached (seen only in part). Nothing says playback needs rdpdr. We do **not** add it; if a real machine stays silent, it is the first thing to look at, and the owner decides, because it is about sharing this computer's devices.
6. **Volume and mute are separate messages.** `VolumePdu` (SNDVOL) and `PitchPdu` (SNDPITCH) are sent by the server as their own PDUs and dispatched to `handler.set_volume` / `set_pitch` (ironrdp-rdpsnd src/client.rs:517-521); the library never applies them to samples. The capability flags decide: `AudioFormatFlags` bitflags — `ALIVE = 0x1`, `VOLUME = 0x2`, `PITCH = 0x4` (ironrdp-rdpsnd src/pdu/mod.rs:420-437); the library ORs `ALIVE` into whatever `get_flags()` returns (ironrdp-rdpsnd src/client.rs:319), and a server that sees no `VOLUME` flag does not send volume (ironrdp-rdpsnd src/server.rs:588-591 refuses). There is no MUTE flag. Decision: our handler returns the default empty flags, so Windows never sends volume or pitch; the machine's own mixer applies volume. `set_volume`/`set_pitch` stay no-ops with a debug line. Watch in the listening list whether the in-VM volume slider changes what is heard.
7. **reactivate.** The channel and its state survive (`ActiveStage::reactivate` keeps the static channels). **But our `reactivate()` does not survive sound:** it gives every PDU it reads to the activation sequence (`single_sequence_step_read`), which decodes a sound PDU as a Share Control PDU and fails, so a wave arriving while the desktop is set up again would end the session. During reactivation the driver reads the PDU itself, hands those of the sound channel to the stage (which answers them) and the rest to the sequence.
8. **Format change and Close.** An `AudioFormat` arriving while `Ready` starts a re-negotiation: `begin_format_negotiation` (ironrdp-rdpsnd src/client.rs:385-400) calls `handler.close()` first, clears the pending waves and the old client list, and replies with the new format list plus quality mode (CHANGELOG: "Handle AudioFormat renegotiation in Ready state", which used to enter `Stop` and kill audio permanently). `SNDC_CLOSE` calls `handler.close()` and leaves the state `Ready`, so a later format list can restart sound. Our `close()` maps to `feed.stop()`; a new wave after it starts the feed again (T9 row W1: `start` while running is a format change). Late confirms are safe: the server tracks its sent blocks by an 8-bit block number (ironrdp-rdpsnd src/server.rs:130-160) and we always confirm, so its latency accounting advances even for waves we drop.

9. **Login.** `connect_finalize` runs its own loop and would fail on a sound PDU that arrived before the session is active. Windows starts sound only for a logged-on session, and IronRDP's users connect with channels this way, so the plan leaves it; a real machine has to show it (listening list).
10. **Dynamic channel and UDP.** We attach no `drdynvc` and announce no datagram port, so sound can only come on the static channel of the connection we have.
11. **Where sound plays.** MS-RDPBCGR, Info Packet: without `INFO_NOAUDIOPLAYBACK` and `INFO_REMOTECONSOLEAUDIO`, audio redirection takes place: the machine plays at the viewer, not on its own speakers. With sound off we send `INFO_NOAUDIOPLAYBACK`, as today.

## Design

- **Shared event types.** `SoundEvent` and `SoundSink` move from `spice_client` to a new `core_pipeline/src/sound_event.rs`, ungated (they are two small types, no code behind the `audio` feature). `spice_client` keeps `pub use` re-exports so nothing else changes. Sharing is worth it: `rdp_client` already depends on `core_pipeline`, one event vocabulary serves both sources, and neither client crate knows the player. The alternative — a second local sink type in `rdp_client` — was rejected: two vocabularies for the same thing drift.
- **`rdp_client` takes an optional sink, exactly like `spice_client` does.** `RdpProvider::connect_with_sound(target, sound: Option<SoundSink>)`; `connect` delegates with `None`. The sink rides `driver::spawn` into the driver thread. Before `connect`, the driver attaches one static channel: `Rdpsnd::new(Box::new(SoundHandler::new(sink)))` (ironrdp-rdpsnd src/client.rs:732-741; `Rdpsnd` implements `SvcClientProcessor`, src/client.rs:825-839, so no direct `ironrdp-svc` dependency is needed). The same call sets `audio_playback_mode: Some(AudioPlaybackMode::Client)` in `anonymous_connector` (crates/rdp_client/src/driver.rs:133-202, audio fields at :185-188); with no sink the connector is built exactly as today.
- **The handler** (`rdp_client/src/sound.rs`, new): flags default (the library adds `ALIVE`); `choose_formats` keeps PCM (`0x0001`), 16 bit, 1 or 2 channels, 8000-192000 Hz, block align = channels x 2, at most 16 of them, 48 kHz stereo first; none = one log line and silence. `wave` cuts the data to whole frames, sends `Start` when the format differs from the running one, then `Data`; `close` sends `Stop` and forgets the format. `set_volume`/`set_pitch` do nothing.
- **The channel** (same file): `SoundChannel` wraps `Rdpsnd`, delegates `channel_name`, `compression_condition` and `process`, and sets `max_message_size`. Needs `ironrdp-svc = "=0.11.0"` as a direct dependency (already in the tree).
- **Session loop and reactivation:** findings 4 and 7, in two small functions that take the stage and can be tested with bytes made by the library's encoders, without a server.
- **`cli_interface`** (feature `audio`): `RdpDriver` gains `sound: Option<(String, Arc<SoundFeed>)>`. `sound_sink` moves from `spice_feed.rs` to `driver_feed.rs` with the source's kind as a parameter for its log line, and both use it. `open()` gates on `ctx.config.audio_enabled_for(device)` like SPICE (spice_feed.rs:141); `audio()` returns `StreamAudio { name, sound: StreamSound::Ready(feed) }` (source_driver.rs:147, network_feed.rs:187-217); `ended()`/`stop()` drop it. No new Cargo feature anywhere: `rdp_client` compiles the sound path always but is inert without a sink.
- **Threads.** The handler runs inside `ActiveStage::process` on the driver thread, as today; `SoundFeed::write` converts and never blocks on the player (T9 row W3). No new thread, no change to `stream()`.

## I/O & Edge-Case Matrix

| ID | Scenario | Expected | Test |
|----|----------|----------|------|
| H1 | Handler: server offers PCM 16 bit 48 kHz stereo among other formats | `choose_formats` keeps only the playable ones, in the server's order | `rdp_client` sound tests, no server |
| H2 | Handler: server offers only formats the player refuses (8 bit, 3 channels, 4 kHz, a non-PCM tag) | Empty client list, no wave ever plays, no panic | same |
| H3 | Handler: wave in a new format, then waves, then a format change, then close | `start` per format, writes between, `stop` on close; a refused format logs one line and is ignored | same |
| H6 | Handler: a wave with a half frame at the end | The stray bytes are dropped, the next wave starts on a frame | same |
| M1 | A message declared larger than 128 KiB on the sound channel | The chunk layer refuses it; nothing is kept | `rdp_client` tests through a stage |
| S1 | Broken chunk on the sound channel | Logged once, the session goes on | same |
| S2 | Broken PDU on any other channel | Ends the session as today | same |
| R1 | Sound PDU during reactivation | Answered by the channel; the activation sequence does not see it | same, with a framed stream in memory |
| H4 | Handler: `set_volume`, `set_pitch`, wave before any format | No panic, no feed activity, debug lines only | same |
| H5 | Library: malformed PDU bytes, unknown message type, wave with an out-of-range format number, empty or cut payload, wave before formats | No panic, no `Err` out of `Rdpsnd::process`; the session would go on (findings 3, 4) | same, feeding bytes into `Rdpsnd::process` directly |
| C1 | RDP source, sound on | `audio()` gives a `Ready` feed under the source's name | `rdp_feed` tests |
| C2 | Sound off (global `audio.enabled` false or the source's `audio_enabled` false) | No feed, no sink, connector built as today (`Disabled` mode) | same |
| C3 | Open again | A new feed | same |
| C4 | `ended()` / `stop()` | `audio()` gives `None` | same |
| C5 | Sink into feed | Start/Data/Stop move the feed; a rate the player does not take = silence, one line | same, as the SPICE row C6 test |
| C6 | Build without `audio` | Compiles, no sink made | `cargo check --no-default-features` |
| D1 | Driver with a sink | `rdpsnd` is in the channel list the client announces; without a sink it is not | fake server in the `certificate.rs` pattern that goes on to the first MCS message |
| D2 | Connector set-up | With a sink `audio_playback_mode` is `Client`; without, `Disabled` and no static channel; microphone and multiple devices stay off | unit test |
| L1 | One hour of sound, fast and slow clock | The ring holds 200 ms and drops the excess; no growth | already covered by T10 (`sound_feed.rs` tests); 5.10 stays open for the real listening |

Switching away drops the driver's session and `sync_network_audio` (T9) stops and removes the old feed; a paused machine sends nothing and the ring holds at most 200 ms.

</frozen-after-approval>

## Code Map

- `crates/rdp_client/Cargo.toml` -- add `ironrdp-rdpsnd = "=0.12.0"` next to the other pins (lines 12-17).
- `crates/rdp_client/src/sound.rs` (new) -- the handler; declared in `lib.rs` with `#[path]` per the folder convention if the crate passes 20 files (it is at 7).
- `crates/rdp_client/src/lib.rs` -- `RdpProvider::connect_with_sound`; re-export nothing else.
- `crates/rdp_client/src/driver.rs` -- `spawn` takes the sink; `anonymous_connector` takes the audio mode (:133-202); attach the channel before connect; `Session::new` unchanged (:340-365, `static_channels` already at :350).
- `crates/core_pipeline/src/sound_event.rs` (new) -- `SoundEvent`, `SoundSink` moved from `spice_client/src/playback_sound.rs:12-22`; `lib.rs` declares it ungated.
- `crates/spice_client/src/lib.rs:42` -- re-export from `core_pipeline` instead of defining.
- `crates/cli_interface/src/feeds/rdp_feed.rs` -- the driver field, `open()` gate, `audio()`, `ended()`/`stop()`, the `sound_sink` closure; tests in the file's `mod` tests.
- `docs/configuration.md:70` (`audio_enabled` row says "capture cards, SPICE and Incus sources"), `README.md:15` (RDP row "yes, no sound yet"), initiative 1.6 listening list.

## Tasks

- [x] A1 `core_pipeline/src/sound_event.rs` (new), `core_pipeline/src/lib.rs`, `spice_client` (`lib.rs`, `playback_sound.rs`): move `SoundEvent`/`SoundSink`, keep the re-exports. Pure move.
- [x] B1 `rdp_client/Cargo.toml`, `sound.rs` (new), `lib.rs`: handler and channel wrapper. H1-H6.
- [x] B2 `rdp_client` `driver.rs`, `lib.rs`: `connect_with_sound`, sink through `spawn`, connector set-up. D1, D2.
- [x] B3 `driver.rs`: an error on the sound channel does not end the session. M1, S1, S2.
- [x] B4 `driver.rs`: sound PDUs during reactivation. R1.
- [ ] C1 `cli_interface` `rdp_feed.rs`, `driver_feed.rs`, `spice_feed.rs`, `incus_feed.rs` (its test's use): driver wiring and the shared sink. C1-C5.
- [ ] D1 README, `docs/configuration.md`, initiative (tick 5.8, 5.9; listening list in 1.6), deferred work. Build without `audio` (C6).

## Verification

`make ci-local`, `make check-windows`, `make check-macos`, the new tests many times in a row, `cargo check --no-default-features` for the `cli_interface` row C6. Manual (owner, later): initiative 1.6 — a tone of known pitch from the Windows machine, right pitch and channels, heard once; switch away and back is silent at once; the in-VM volume slider (finding 6 says it may not change what is heard); one hour for delay and clicks.

## Implementation Notes

- Draft by Qwen (medium); checked and corrected by the thread (findings 4, 7, 9 and the task split).
- `feat/spice-sound` is merged into the branch (8f8c671).
- A1 (commit 171daf0): `SoundEvent`/`SoundSink` now live in `core_pipeline/src/sound_event.rs`, declared ungated in `core_pipeline/src/lib.rs`; `spice_client` re-exports them from `core_pipeline` in its `lib.rs`, and `playback_sound.rs` re-exports them too so the existing `crate::playback_sound::SoundEvent` paths in its tests keep working. Doc comments name both sources. `cargo test -p spice_client -p core_pipeline` and `cargo check --all` pass in the build container.
- B1: `rdp_client/Cargo.toml` pins `ironrdp-rdpsnd = "=0.12.0"` and `ironrdp-svc = "=0.11.0"`; the only new package in `Cargo.lock` is `ironrdp-rdpsnd 0.12.0`. `crates/rdp_client/src/sound.rs` (new, declared `#[allow(dead_code)]` in `lib.rs` until B2) holds `SoundHandler` (the `RdpsndClientHandler`) and `SoundChannel` (the `SvcProcessor` wrapper with `max_message_size` 128 KiB). Tests H1-H6 feed encoded `ServerAudioOutputPdu`s (AudioFormat, Training, Wave2, Close, Volume, Pitch) into `SoundChannel::process`, no server, no timing; the red phase ran with the handler logic stubbed (h1, h2, h3, h6 failed, the robustness rows h4/h5 passed because the stub does nothing). One surprise: the preference sort key was inverted at first write (`u8::from(bool)` is 1 for the preferred format), caught by the failing test.
- Not done in this run: B2-B4, C1, D1 (driver wiring, session-loop errors, reactivation, `cli_interface`, docs). `make ci-local`, `make check-windows`, `make check-macos` were not run (container-only verification per the invocation).
- B2 (commit cb4bdc1) and B3 (commit b80c0ac) were built in earlier runs of this plan; their task ticks were left for the run that finalizes.
- A1/B1 run's verification (recorded here after the earlier run left its `## Auto Run Result` behind): `cargo test -p rdp_client` 20 + 7 passed; `cargo test -p spice_client -p core_pipeline` all suites pass (248+1+6+135+1+1); `cargo check --all` exit 0, only pre-existing warnings; the diff since `35f988f` was reviewed and its `gst_block.rs` hunk belongs to the pre-existing commit `8f8c671`.
- B4: `reactivation_step_read` in `crates/rdp_client/src/driver.rs` is a free function generic over `S: ironrdp_tokio::FramedRead` that does one step of the reactivation read like `single_sequence_step_read` (clear the buffer, `next_pdu_hint`, `read_by_hint`, `sequence.step` or `step_no_input`), with one difference: a PDU that decodes as an MCS send data indication on the sound channel id (the same check `process_server_pdu` makes) goes to `process_server_pdu` instead of the sequence, and the step returns `ReactivateStep::Sound` with its outputs; otherwise `ReactivateStep::Sequence(written)`. `Session::reactivate` uses it in its loop: sound outputs write each `ResponseFrame` with `self.write` and `continue` without touching the activation state; a sequence step carries on as today. The `LOGIN_TIMEOUT` deadline still bounds each step and sequence errors map through `from_connector(Phase::Login)` as before; with `sound_channel` None the behaviour is identical to the library's. Tests R1 (two, in the file's test module, over a `tokio::io::duplex` with a real `ConnectionActivationSequence` from `anonymous_connector(..).config`, on `runtime()`, no network no timing): the sound frame is answered with a `ResponseFrame` and the sequence stays in `CapabilitiesExchange`, then an io-channel frame still steps the sequence; with sound off the same frame goes to the sequence and fails as today. Red phase confirmed: with the routing removed the first test fails with the sequence's `invalid pdu type` decode error — the exact fault of finding 7.

## Auto Run Result

- Status: built
- Summary of implemented change: task B4 only (this run). Sound PDUs no longer end the session during reactivation: `reactivation_step_read` routes an MCS send data indication on the sound channel to the stage instead of the activation sequence, and `Session::reactivate` writes the channel's reply frames and reads on. See the B4 entry in `## Implementation Notes` for the detail.
- Files changed: `crates/rdp_client/src/driver.rs` (the step function, the `ReactivateStep` enum, the `reactivate` loop, tests R1); this plan file.
- Review: none, no lenses launched.
- Verification performed (image `pouncelot-build-t8`, single-threaded): `cargo test -p rdp_client` 26 + 7 + 2 passed, 0 failed, including the two new R1 tests (run five times in a row, all pass); `cargo check --all` exit 0, no new warnings. Red phase: with the sound routing removed, `r1_a_sound_pdu_during_reactivation_never_reaches_the_sequence` failed with the sequence's `invalid pdu type` decode error. Matrix row R1 is covered by both new tests and both ran and passed. Not run: `make ci-local`, `make check-windows`, `make check-macos` (container-only verification per the invocation).
- Residual risks: tasks C1 and D1 are still open (`cli_interface` wiring and docs); the sound path is not yet reachable at runtime. `make ci-local` and the cross-platform checks were not run.

## Review Triage Log

Adversarial and edge-case lenses: Gemini Helium. Verification-gap lens: Qwen (medium). Reviewed against `origin/main`.

| Finding | Verdict | Evidence | Route |
|---|---|---|---|
| Unusual sample rates make the converter build a large table on the session loop, again at every change (adversarial, edge) | medium | `ToPlayer::new` builds a table for any rate that is not the player's. | patch: usual rates only, test seen failing |
| PCM with extra data is echoed and can make the reply too long to send (adversarial, edge) | medium | The reply's body size is 16 bits. | patch: refused, test seen failing |
| Sound that keeps arriving keeps `reactivate` open past its deadline (adversarial, edge) | medium | A timeout does not end a read that is ready at once. | patch: deadline checked for sound PDUs, test seen failing |
| Repeated formats fill the 16 places (adversarial, edge) | low | No duplicates were removed. | patch: test seen failing |
| A sound message may be 128 KiB, twice the protocol's limit (adversarial, edge) | low | `Wave2` takes all bytes that are there. | patch: 65539 |
| `stop` and `ended` leave up to 200 ms of sound playing while the next source opens (adversarial, edge) | low | The feed was dropped, not stopped. | patch: test seen failing |
| No test runs `Session::stream` or `Session::reactivate` with sound (verification-gap) | medium | The tests called the inner functions only. | patch: `driver_sound_tests.rs`, both seen failing |
| No test sees the RDP driver hand its sink to the provider (verification-gap) | medium | The connector is only reachable with a trusted certificate and a stored password, so the test would need the secret store. | defer |
| Control messages after an old-style `SNDC_WAVE` are played as sound (adversarial, edge) | low | In `ironrdp-rdpsnd`; needs a server that breaks the protocol. | defer |
| The library stops for good on a message out of order (adversarial, edge) | low | Finding already known. | deferred before the review |
| A compressed sound chunk uses the decompressor the picture shares (adversarial, edge) | low | Accepted in the plan: a hostile server can break its own picture only. | reject |
| Only the first sound fault is logged (adversarial, edge) | low | Meant so, against log floods. | reject |
| The sound keeps going through a reactivation; other outputs are dropped there (adversarial, edge) | false | The intent is "keep or cleanly restart"; the ring holds 200 ms at most; the sound channel returns reply frames only. | reject |
| `wave` does not check the format again (edge) | false | The library resolves the number in the list we sent, which is filtered. | reject |
| A refused format is logged at every start in the shared sink (adversarial, edge) | low | RDP only starts filtered formats. | reject |
| The test's fake server panics on a length under 4 (edge) | low | Test code, fed by our own client. | reject |
| With sound off the client info flags are not read on the wire (adversarial) | false | `add_sound_sets_up_the_sink_and_leaves_everything_else_alone` checks the settings stay as before. | reject |
| Sound header decoded up to three times; missing trailing newlines (adversarial, verification-gap) | low | No harm in use. | reject |

| Fix review (Gemini Helium): the old connection can start the feed again after `stop`, until it is dropped | low | `SoundFeed::stop` can be followed by `start`; it needs a new sound to begin while the next source opens. SPICE shares the sink. | defer |
