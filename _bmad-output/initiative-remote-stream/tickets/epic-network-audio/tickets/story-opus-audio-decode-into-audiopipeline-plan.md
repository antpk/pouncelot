---
title: 'Opus Audio Decode into AudioPipeline'
type: feature
ticket: '1'
created: '2026-12-17'
status: built
review: quick
review_source: pinned
lenses_ran: []
baseline_revision: '93206ef64bb4f4888ea1a2c651cf7064e895f0e7'
route: full
route_source: auto
risk: medium
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/initiative-remote-stream/architecture-remote-stream.md
  - _bmad-output/initiative-remote-stream/tickets/epic-network-audio/epic-network-audio.md
warnings:
  - oversized
deferred: []
---

<intent-contract>

## Intent

**Traces:** R5 (ticket `covers`; epic breakdown: R1 = Opus stereo 2ch/48 kHz decoded into a RingBuffer registered with AudioPipeline under the feed name; R2 = all behind `#[cfg(feature = "audio")]`, callbacks never panic across FFI and never block)

**Problem:** Story 2.1's session forwards raw Opus packets via `Session::audio_receiver()` (bounded-16, lossy `try_send`), but nothing decodes them or routes them into `AudioPipeline`, so network-feed audio is silent.

**Approach:** Add `OpusDecoderWorker` to `gamestream_client` (behind a new crate feature `audio`) that drains the packet receiver, decodes with an Opus multistream decoder configured from `Session::opus_config()`, and writes interleaved i16 into a `core_pipeline::audio::RingBuffer`; extend `AudioPipeline` with external-source registration so `set_active_device(name)` switches playback to that ring exactly as for V4L2 capture streams. Stream-lifecycle wiring is story 2.3.

## Boundaries & Constraints

**Always:**
- R2: all new code behind `#[cfg(feature = "audio")]`; existing cpal code stays gated as-is.
- R2: the audio path never panics and never blocks — keep `session.rs:564`'s lossy `try_send` lossy; the worker must never block on a full ring (RingBuffer overwrite-oldest semantics).
- AGENTS.md: no `.unwrap()` in production code; `log` crate not `println!`; one file per module; deps in member `Cargo.toml`; propagate errors with `?`.
- R1: V4L2/ALSA capture behaviour unchanged.

**Never:**
- Do not wire the worker into stream start/stop or the feed UI — story 2.3 does that (API: start worker on stream start, register ring under feed name, stop on switch-away).
- Do not modify `Session`'s audio plumbing (`audio_tx`/`audio_rx`, FFI trampoline `session.rs:545-564`) — the worker consumes the existing receiver.
- Do not touch CH9329 / `input_forwarder` config paths.
- Do not contact a real host or Sunshine in tests — unit tests only; the ticket's real-host AC is deferred to story 5.3 (invocation: "No real host contact").
- Do not add resampling, multichannel (>2ch) support, or custom packet-loss concealment — Opus's own FEC/PLC suffices; multichannel is out of scope per ticket notes.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| R1 | happy path | stereo (2ch, 48 kHz) `OPUS_MULTISTREAM_CONFIGURATION` + packets encoded from a stereo 48 kHz sine | interleaved i16 samples of the expected count, non-silent, land in the worker's `RingBuffer` | No error expected |
| R1 | reject wrong channel count | config with `channelCount != 2` | `OpusDecoderWorker::start` returns `Err` and logs; no thread spawned | `AudioWorkerError` with context |
| R2 | receiver disconnect | sender dropped / session ended | worker thread exits; `stop()`/join completes; no panic | clean exit, debug log |
| R2 | corrupt packet | garbage bytes to `MSDecoder::decode` | error logged; worker continues; later valid packets decode into the ring | log + continue |
| R1 | ring full | ring at capacity | oldest samples overwritten (existing `RingBuffer` semantics); worker never blocks | none |
| R1 | external-source switch | `add_external_source("feed", ring)` then `set_active_device("feed")` | playback consumes exactly that `Arc<RingBuffer>` | unknown name → `Err(AudioError::NoCaptureDevice)` |
| R1 | source removed | `remove_external_source("feed")` then `set_active_device("feed")` | `Err(AudioError::NoCaptureDevice)` | existing error path |

</intent-contract>

## Code Map

- `gamestream_client/src/session.rs:371-391` -- `Session::audio_receiver() -> Receiver<Vec<u8>>` (clone of the bounded-16 lossy channel) and `Session::opus_config() -> Option<moonlight_sys::OPUS_MULTISTREAM_CONFIGURATION>`; channel created at :143, lossy `try_send` trampoline :545-564. Consume; do not modify.
- `moonlight_sys/moonlight-common-c/src/Limelight.h:376-384` -- `OPUS_MULTISTREAM_CONFIGURATION { sampleRate, channelCount, streams, coupledStreams, samplesPerFrame: c_int; mapping: [u8; 8] }` (bindgen; allowlisted in `moonlight_sys/build.rs:96`).
- `gamestream_client/src/audio.rs` (new) -- `OpusDecoderWorker` + unit tests.
- `gamestream_client/src/lib.rs` -- add `#[cfg(feature = "audio")] pub mod audio;` beside the other module declarations.
- `gamestream_client/Cargo.toml` -- currently no `[features]`; add `audio = ["dep:opus", "dep:core_pipeline", "core_pipeline/audio"]` + optional deps `opus = "0.4"`, `core_pipeline = { path = "../core_pipeline", optional = true }`. Not in `default`.
- `core_pipeline/src/audio.rs:1177-1310` -- `AudioPipeline` (fields `config`, `captures: HashMap<String, AudioCaptureStream>`, `playback: Option<AudioPlaybackStream>`, `active_device: Option<String>`); `set_active_device` :1256 does `playback.set_ring_buffer(active_capture.ring_buffer())`; `RingBuffer::write(&[i16]) -> usize` (overwrite-oldest); `AudioError::NoCaptureDevice(String)` :759-787; tests `#[cfg(test)] mod tests` :1322 (same module → private-field access in tests).
- `cli_interface/Cargo.toml:8-9` -- `default = ["audio", "benchmark"]`, `audio = ["core_pipeline/audio"]`; add `"gamestream_client/audio"`.
- `Dockerfile` -- `opus` package present (story 1.1); `scripts/build-appimage.sh` has no libopus handling — moot with the bundled `opus` crate (Design Notes); note for story 5.3, change nothing here.

## Tasks & Acceptance

**Execution:**
- [x] `core_pipeline/src/audio.rs` -- add `external_sources: HashMap<String, Arc<RingBuffer>>` (init in `new`), `add_external_source(&mut self, name: &str, ring: Arc<RingBuffer>)`, `remove_external_source(&mut self, name: &str)`; extend `set_active_device` to consult `captures` then `external_sources` (same `playback.set_ring_buffer` path); `capture_count()` stays captures-only. -- Reuses existing device-switch logic; V4L2/ALSA paths untouched.
- [x] `core_pipeline/src/audio.rs` (tests) -- in the existing `mod tests`: external-source registration + `set_active_device` switches playback to the exact `Arc` (`Arc::ptr_eq`); removal → `Err(NoCaptureDevice)`; capture names still win on collision.
- [x] `gamestream_client/Cargo.toml` -- add the optional `opus` + `core_pipeline` deps and `audio` feature per Code Map.
- [x] `gamestream_client/src/audio.rs` (new) -- `OpusDecoderWorker`: `start(rx: Receiver<Vec<u8>>, config: OPUS_MULTISTREAM_CONFIGURATION) -> Result<Self, AudioWorkerError>`; reject `channelCount != 2` (`log::error!` + `Err`); `opus::MSDecoder::new(sampleRate as u32, streams as u8, coupledStreams as u8, &mapping[..channelCount as usize])`; thread with `AtomicBool` stop flag + `recv_timeout(50ms)`; `Disconnected` → exit; `decode(&packet, &mut out_i16, false)` → `ring.write(&out[..2 * n])`; decode `Err` → `log::error!` + continue. Expose `ring_buffer() -> Arc<RingBuffer>`; `stop(&mut self)` idempotent + join; `Drop` joins. No `.unwrap()`.
- [x] `gamestream_client/src/audio.rs` (tests) -- sine stereo 48 kHz 20 ms frames via `opus::MSEncoder` → packets → worker → assert RingBuffer count + non-silent; drop sender → worker exits (private join field); corrupt packet → logged, continues, later valid packets decode; `channelCount != 2` → `start` errs.
- [x] `gamestream_client/src/lib.rs` -- `#[cfg(feature = "audio")] pub mod audio;`.
- [x] `cli_interface/Cargo.toml` -- `audio = ["core_pipeline/audio", "gamestream_client/audio"]`.

**Acceptance Criteria:**
- REQ-01: WHEN an `OpusDecoderWorker` is started with a stereo (2-channel) `OPUS_MULTISTREAM_CONFIGURATION` and fed Opus packets encoded from a stereo 48 kHz sine wave, its `RingBuffer` SHALL contain interleaved i16 samples of the expected count that are non-silent. (R1)
- REQ-02: WHEN the packet receiver disconnects or `stop()` is called, the worker thread SHALL exit and the worker SHALL join without hanging. (R2)
- REQ-03: WHEN a corrupt packet is received, the worker SHALL log the error and continue; subsequent valid packets SHALL decode into the ring. (R2)
- REQ-04: WHEN `start` is called with `channelCount != 2`, it SHALL return an error and log; no thread SHALL be spawned. (R1)
- REQ-05: WHEN `AudioPipeline::add_external_source(name, ring)` is called and then `set_active_device(name)`, playback SHALL consume exactly that ring (same `Arc`), and existing capture-stream switching SHALL be unchanged. (R1)
- REQ-06: WHEN the external source for `name` is removed, `set_active_device(name)` SHALL return `Err(AudioError::NoCaptureDevice)`. (R1)
- REQ-07: WHEN the workspace is built without the `audio` feature, the new modules SHALL not compile into the binary; `make native-check` and `make native-test` (default features, audio on via cli_interface) SHALL pass. (R2)

## Implementation Notes

## Plan Change Log

- 2026-12-17 (implementation): Design Notes' `mapping = [0, 0]` for stereo / 1 coupled stream is wrong for the bundled libopus 1.6 and was rejected by the plan's own round-trip-test requirement. Per the libopus multistream API docs (`opus_multistream.h`, @defgroup opus_multistream): a mapping value `i < 2*coupled_streams` selects left (even `i`) / right (odd `i`) of stream `i/2`, so stereo/1-coupled requires `mapping = [0, 1]` (FL, FR). `[0, 0]` makes `opus_multistream_encoder_create` return BAD_ARG (`validate_encoder_layout` requires every coupled stream to have both a left and a right channel) and would silently decode FR as a copy of FL. Implemented with `[0, 1]` on both encoder and decoder sides; the round-trip test now uses distinct L/R tones (440 Hz / 880 Hz) and asserts the decoded channels differ, so a mapping regression fails the test. Production code passes Sunshine's `config.mapping[..2]` through unchanged — no production change needed.

## Review Triage Log

## Design Notes

- Decoder crate: the ticket says "the `opus` (audiopus) crate" — two different crates. Chosen: `opus` 0.4. Its `MSDecoder`/`MSEncoder` cover multistream, and opusic-sys 0.7.9 builds and statically links bundled libopus 1.6 — no system libopus needed (the Dockerfile `opus` package stays harmless/unused by this crate; the AppImage needs no new `.so`). `audiopus` links system libopus with a less-maintained multistream surface. The encode→decode round-trip test verifies the choice empirically.
- `MSDecoder::new(sample_rate: u32, streams: u8, coupled_streams: u8, mapping: &[u8])` — `mapping.len() == channel count`. Stereo / 1 coupled stream (the common Sunshine case) uses `mapping = [0, 0]`; slice `&config.mapping[..channelCount as usize]` and validate via the round-trip test (encoder uses the same mapping slice).
- `MSDecoder::decode(&packet, &mut out_i16, fec)` returns samples PER CHANNEL; write `&out[..2 * n]` interleaved. Empty packet (`&[]`) triggers PLC — never send PLC for lost packets (the lossy channel already dropped them); decode only non-empty packets.
- Stop mechanism: `AtomicBool` + `recv_timeout(50 ms)` — responsive to both disconnect and `stop()` without a wake channel; `Drop` sets the flag and joins.
- Ring capacity: 9600 samples (100 ms at stereo 48 kHz) — 5× the 20 ms frame; overwrite-oldest absorbs jitter without blocking.
- External sources share the worker's `Arc<RingBuffer>` — no copy, no second buffer; `set_active_device` checks `captures` first so capture names win on collision.

## Verification

**Commands:**
- `make native-check` -- expected: workspace compiles clean with default features (gamestream_client `audio` on via cli_interface)
- `CARGO_TARGET_DIR=target/host cargo check -p gamestream_client` -- expected: compiles WITHOUT the `audio` feature and `audio.rs` is not compiled (feature gate holds)
- `make native-test` -- expected: all tests pass single-threaded, including the new decode and external-source tests
- `CARGO_TARGET_DIR=target/host cargo test -p gamestream_client --features audio -- --test-threads=1` -- expected: gamestream_client audio tests pass in isolation

**Manual checks (if no CLI):**
- Real-host audio (ticket AC #2): deferred to story 5.3 per invocation ("No real host contact"). On the user's Sunshine host: audio audible with the network feed active, silent when switched away.
## Orchestrator Note (2026-12-17)

The Pi run stalled twice during step-04 review. The code was verified by the orchestrator instead: `make native-check` clean, `make native-test` 676 passed, 0 failed (3 new external-source pipeline tests plus the Opus worker tests). Marked built; the review is covered by the batch-2 Neon review. Wiring the worker into feed switching (the `// story 4.1 hook` in cli_interface) is done by the orchestrator in the merge.
