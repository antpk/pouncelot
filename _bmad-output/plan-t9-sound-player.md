---
title: 'T9: the sound player'
type: feature
ticket: ''
created: '2026-12-28'
status: draft
baseline_revision: 'd956379cef32fd8aa56c404ed4a08a3972e52f3e'
route: full
route_source: pinned
risk: medium
review: thorough
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context:
  - _bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md
  - AGENTS.md
  - _bmad-output/plan-t5e-lost-capture-card.md
---

## Intent

**Problem:** Items 5.1 to 5.5 of the sound initiative, plus the new item 5.11. Today the sound player only ever plays 48 kHz 16-bit stereo: a capture card that gives another rate or only one channel plays at the wrong pitch or double speed, and a device that cannot do 48 kHz stereo 16-bit gives no sound at all. Only GameStream's Opus stream can feed the player; SPICE, Incus and RDP have no way to hand over ready sound. `RingBuffer::read` leaves the end of its output untouched and keeps `full` set after a partial read of a full buffer, so stale sound can be heard and left and right can swap. And a capture card that is missing at start-up is registered anyway: its sound search fails and `select_input_device` opens the DEFAULT INPUT, which can be a microphone, once the card shows a picture.

**Approach:** Item 5.11 first, in its own commits: a card whose path does not exist at start is registered as missing and never opened at start; a capture remembers whether its input name was set by hand; a new `sound_lookup.rs` finds the sound card on the same USB device as the video node; the capture loop retries the sound at 0.5, 1, 2 and 4 seconds while that card is still the active source. Then cpal 0.17.3 to 0.18.2 with no behaviour change. Then the ring-buffer faults and the player's `stop`. Then a new `sound_convert.rs` (formats, resampler, `choose_format`) that lets the player accept any format the device offers and the capture stream hand 48 kHz stereo to its ring whatever the device gives. Then a new `sound_feed.rs` (`SoundFeed`) and `StreamSound` in the network feed, so any source can hand over ready sound. SPICE, Incus and RDP are connected in T10 and T11, not here.

**Decided by the owner (2026-12-28):**
- A card that is there at start keeps today's behaviour exactly, including the default input when its sound is not found (owner's question, not ours).
- The restart search never uses the default input.
- The ring holds 200 ms; the retries are 0.5, 1, 2 and 4 seconds, only while that card is still the active source, never sleeping.
- The capture stream always hands 48 kHz stereo to its ring, whatever the device gives.
- The debug line per capture callback goes.

## Boundaries & Constraints

**Always:** INV-1 (no CH9329 configuration or changes to that code path), INV-2 (Linux behaves as before unless an item says otherwise), INV-4 (sound code never blocks the window's event loop; `cpal` stays behind the `audio` feature). One behaviour per task, at most 2-3 files and about 200 lines. Tests before the fix, seen failing. Tests run single-threaded; no real sound devices and no `/dev/video*` in tests. `usb_sound_card` and the loop retries take their inputs (sysfs root, waiting times, search) so tests use temporary folders and fake clocks. New files are declared flat in `lib.rs` with `#[path]` only if the crate needs it (`core_pipeline` has few files; plain `pub mod` is fine). Library code logs through `log`, never `println!`.

**Never:** SPICE or RDP sound (T10, T11); microphones or surround sound; changing the default input for a card that is there at start; CH9329 anything; real sound devices in tests; `cargo fmt` over whole files; blocking the winit event loop; allocating in the audio callbacks.

## I/O & Edge-Case Matrix

Rows are grouped by item. "Loop test" means a test in `loop_tests.rs` through the `test-support` seam; "unit" means a test next to the code.

### Item 5.11 — a card missing at start-up gets its own sound later

| ID | Scenario | Input / State | Expected Output / Behavior |
|----|----------|--------------|---------------------------|
| N1 | Card missing at start | `by_id` (or `video_node`) path does not exist | Registered with `add_missing_capture`; no detection, no open at start; `AudioPipeline::start` skips it; no sound from the default input |
| N2 | Card there at start, sound found | Path exists, auto-detect works | Exactly today's behaviour |
| N3 | Card there at start, sound not found | Path exists, no ALSA device | Exactly today's behaviour, including the default input (owner's question) |
| N4 | Missing card plugged in and chosen | Card back, chosen again | `restart_capture` search order: name set by hand; else the sound card on the same USB device as the video node; else (video node not on USB) the detected name, stored or from `auto_detect_alsa_device`; then the strict search. Never the default input |
| N5 | Restart, name set by hand no longer exists | Hand name given, not found | Silence and a log line; never the default input |
| N6 | Video node not on USB | `device` symlink not under a USB folder | `usb_sound_card` answers "not on USB"; the search goes on with the detected name |
| N7 | Sound card not up yet | Video node in sysfs, no matching `sound/cardM` | `usb_sound_card` answers "on USB but no sound card yet"; the loop retries |
| N8 | Sound appears on a retry | Card active, sound card now in sysfs | The retry finds it, the stream starts, no further retries, no warning |
| N9 | All four retries fail | Card active, sound never appears | One warning after the last try (0.5, 1, 2, 4 s); debug lines before; silence |
| N10 | Card switched away during retries | Another source chosen | The retries stop; they only run while that card is the active source |
| N11 | Lost card that came back (T8c) | Card lost, plugged back in, chosen | The same retry path serves its sound |
| N12 | Retry while the card is away again | Card unplugged during the retries | A try is cheap while the card is not in `/sys` or `/proc/asound/cards`: the sound list is read only when it is there; no warning until the last try |
| N13 | By-hand name remembered | `audio_input_device` set in the config | The capture remembers it was set by hand; the restart uses it first |
| N14 | `usb_sound_card` on a test folder | Temporary folder with symlinks | Unit tests: not on USB; on USB, no sound card; on USB, sound card on the same device gives `plughw:CARD=<id>,DEV=0`; a sound card on another USB device does not match |

### Item 5.1 — cpal 0.17.3 to 0.18.2

| ID | Scenario | Input / State | Expected Output / Behavior |
|----|----------|--------------|---------------------------|
| P1 | Upgrade only | `cpal = "0.18.2"`, default features | Compiles and every test passes with no behaviour change; the host on Linux stays ALSA |
| P2 | Error API | `cpal::Error` with `kind()` | `StreamErrorHandler` and both stream callbacks use `kind()`; `ErrorKind::Xrun` is the underrun (harmless, debug line only) |
| P3 | New error kinds | `DeviceChanged`, `RealtimeDenied` | News, not a dead stream: they must not mark a stream inactive and must not be the "first error" that logs and deactivates |
| P4 | Tight error loop after a fault | ALSA keeps calling the callback | The 100 ms wait stays; ALSA ends its worker after `DeviceNotAvailable`, other errors can still come in a tight loop |
| P5 | Stream lifecycle | `build_*_stream` | `StreamConfig` passed by value; `play()` still called; `DeviceId` fields private, use `id()` |

### Item 5.3 — ring buffer and the player's stop

| ID | Scenario | Input / State | Expected Output / Behavior |
|----|----------|--------------|---------------------------|
| R1 | Partial read of a full buffer | Output smaller than the data | The end of the output is filled with silence, not left as it was |
| R2 | After a partial read | `full` was true, a partial read happened | `full` is cleared; the next read hands out only new sound, never old sound again |
| R3 | Write after a partial read | Buffer was full, partial read, then a write | The write drops no sample too many; left and right do not swap |
| R4 | Empty read | No data | The whole output is silence (today's behaviour, kept) |
| R5 | `clear()` | New method | The ring holds nothing; `available()` is 0 |
| R6 | Block copy | Any fill state | Copying in blocks gives the same result as sample by sample |
| R7 | Player stop after an error | Error callback set `active` false, then `stop()` | The stream closes anyway (T5e gave the capture stream this); no lock is held while the stream is dropped; the player uses the same `StreamErrorHandler` |

### Items 5.2 and 5.5 — formats, resampler, choice

| ID | Scenario | Input / State | Expected Output / Behavior |
|----|----------|--------------|---------------------------|
| F1 | `SoundFormat` checked | 1..=64 channels, 8000..=192000 Hz | Accepted; anything else (0 channels, 7999 Hz, 192001 Hz) is rejected |
| F2 | Resampler, same result | Any block sizes | The same output for any split of the same input; history kept between calls, so block borders make no click |
| F3 | Resampler, no drift | Long input | Exact integer position; nothing drifts; windowed sinc, 16 zero crossings per side, wider when the rate goes down, cutoff below the lower Nyquist; coefficient table made once in `new` |
| F4 | `ToPlayer` channels | Mono; more than 2 | Mono goes to both sides; more than 2 channels use the first two |
| F5 | `ToPlayer` bytes | Little-endian bytes or sample slices, any lengths | An unfinished frame is kept for the next call; blocks are handed out to a closure; 16-bit 48 kHz stereo passes unchanged bit for bit |
| F6 | `FromPlayer` | Device's rate, channels and sample type | Pulls from a closure; stereo to mono is the average; extra channels are silent; no allocation after `new` |
| F7 | `choose_format` | Device offers | Rate first (exact wanted rate, else the nearest), then 2 channels, then more, then 1; then 16-bit, then float, then any other type cpal has |
| F8 | `choose_format` on 48 kHz stereo 16-bit | The common case | The choice is the same as today's `find_config` |
| F9 | Capture stream, odd device | 44.1 kHz card; mono card | The ring always gets 48 kHz stereo: no wrong pitch, no double speed |
| F10 | Callbacks | Every callback | Allocate nothing; take no lock beyond the ring's (and the present read lock of the player); the per-capture debug line is gone |
| F11 | Streams for every PCM type | One generic function | Player and capture streams are built for every PCM sample type cpal can name |

### Item 5.4 — ready sound from any source

| ID | Scenario | Input / State | Expected Output / Behavior |
|----|----------|--------------|---------------------------|
| W1 | `SoundFeed` lifecycle | `new`, `start(format)`, `write`, `stop` | `start` while running is a format change: converter new, ring empty; `stop` is silent at once; writes before `start` or after `stop` are ignored; it can start again |
| W2 | Ring size | `SoundFeed` | The ring holds 200 ms |
| W3 | Threading | Source's thread writes | It converts there and never blocks on the player |
| W4 | `StreamSound` variants | `Opus { packets, config }`, `Ready(Arc<SoundFeed>)` | `sync_network_audio` tells sessions apart by the channel (Opus) or by `Arc::ptr_eq` (Ready) |
| W5 | Active source removed | `remove_external_source` of the active source | An empty ring goes into the player at once (today the player keeps the old ring and plays the rest of it) |
| W6 | Switch to a source | `set_active_device` | The new source's ring is emptied first, so nothing old is played |
| W7 | Drivers not connected | SPICE, Incus, RDP | Their drivers are NOT connected here (T10, T11); only a test driver uses `Ready` in the loop tests |

## Code Map

- `crates/core_pipeline/src/audio.rs` -- `RingBuffer` (`write`, `read`, `available`, `calc_avail`), `AudioCaptureStream` (`start`, `start_on_device`, `stop`, `select_input_device`, `detect_channels`, `find_config`), `AudioPlaybackStream` (`start`, `stop`, `find_output_config`), `AudioPipeline` (`add_capture`, `start`, `set_active_device`, `stop_capture`, `restart_capture`, `restart_capture_inner`, `add_external_source`, `remove_external_source`, `add_test_capture`, `has_capture_stream`), `StreamErrorHandler`, `RunningStream`, `auto_detect_alsa_device`, `find_strict_input_device`, `alsa_device_matches`. Reuse: `restart_capture_inner`'s injected-search pattern, `RunningStream`/`TestCaptureStream` seam, `StreamErrorHandler`. Do not touch: `select_input_device`'s default-input fallback for cards that are there at start (rows N2, N3).
- `crates/core_pipeline/src/sound_lookup.rs` (new) -- `usb_sound_card(sys_class: &Path, video_path: &Path) -> UsbSound` and its enum (`NotOnUsb`, `NoSoundCardYet`, `Name(String)`). Behind `audio`.
- `crates/core_pipeline/src/sound_convert.rs` (new) -- `SoundFormat`, `SampleKind`, `Resampler`, `ToPlayer`, `FromPlayer`, `choose_format`. Plain functions and types on data; behind `audio`.
- `crates/core_pipeline/src/sound_feed.rs` (new) -- `SoundFeed` (`new`, `start`, `write`, `stop`). Behind `audio`.
- `crates/core_pipeline/src/lib.rs` -- declares the three new modules behind `#[cfg(feature = "audio")]`.
- `crates/core_pipeline/Cargo.toml` -- `cpal = "0.18.2"` (was `"0.17"`), default features only.
- `crates/cli_interface/src/startup/audio_start.rs` -- `start()`: the per-device config loop and the `add_capture` registration loop. Change: a card whose path (`by_id`, else `video_node`) does not exist goes to `add_missing_capture`; the by-hand flag is passed. Reuse `card_path`-style precedence.
- `crates/cli_interface/src/feeds/capture_loop.rs` -- `switch_audio` (tells the loop when the sound was not found), `switch_capture_for_feed`, `publish_no_source`, `card_path`, the inner loop start ("expire the brief capture-problem line" — the retry timer goes beside `problem_clear_at`), the lost-card end (`stop_capture` + `publish_no_source`), `CardReturn` (the pattern for a retry struct passed into the loop and its tests).
- `crates/cli_interface/src/feeds/network_feed.rs` -- `StreamAudio` becomes `{ name, sound: StreamSound }`; `StreamSound::Opus { packets, config }` and `StreamSound::Ready(Arc<SoundFeed>)`; `sync_network_audio` (session identity: `same_channel` for Opus, `Arc::ptr_eq` for Ready); `activate_network_audio_placeholder`; `NetworkAudio`.
- `crates/cli_interface/src/feeds/source_driver.rs` -- `SourceDriver::audio` returns the new `StreamAudio`.
- `crates/cli_interface/src/feeds/gamestream_feed.rs` -- the `audio()` impl builds `StreamSound::Opus` (as today).
- `crates/cli_interface/src/tests/test_support.rs` -- `TestLoop`, `start_with_return` (the seam pattern: waiting times and search passed in), the `audio` pipeline field.
- `crates/cli_interface/src/tests/loop_tests.rs` -- `add_test_capture`/`has_capture_stream` tests (rows V1 of T5e); the new loop tests for N8 to N12, W4 to W7.
- `crates/gamestream_client/src/audio.rs` -- `OpusDecoderWorker`: the pattern `SoundFeed` follows (worker thread, `recv_timeout`, never blocks, ring handed out). Do not change it.
- `_bmad-output/initiative-kvm-extension/deferred-work.md` -- the three T5e sound entries to close in task E.

## Tasks & Acceptance

**Execution:** one task each, checked before the next; tests first, seen failing. Item 5.11 (A1 to A4) comes first, in its own commits (INV-3).

- [ ] **A1** `core_pipeline/src/sound_lookup.rs` (new), `core_pipeline/src/lib.rs`, `core_pipeline/Cargo.toml` (dev-dependency `tempfile` for tests only) -- unit tests first on a temporary folder with symlinks (row N14): not on USB; on USB but no sound card yet; sound card on the same USB device gives `plughw:CARD=<id>,DEV=0` (`<id>` is the content of `<sys_class>/sound/cardM/id`); a sound card on another USB device does not match; a composite device whose interface folder name has a `:` still finds the right parent. Then `usb_sound_card`: resolve the video path to `videoN`, canonicalize `<sys_class>/video4linux/videoN/device`, take the parent folder (the USB device), compare with the parent of `<sys_class>/sound/cardM/device`.
- [ ] **A2** `core_pipeline/src/audio.rs` -- tests first: a capture registered with `add_missing_capture` is skipped by `start` and opens nothing; `restart_capture(name, video_path)` uses the order by-hand name, then `usb_sound_card`, then the detected name (stored or `auto_detect_alsa_device`), then the strict search (rows N4, N5, N13), with the search and the USB lookup injected like `restart_capture_inner` does today. Then: `AudioPipeline::add_missing_capture(name, by_hand: Option<String>)`; the capture remembers `by_hand`; `start` skips a missing capture; `restart_capture` takes the video path. The signature change touches `switch_audio` (A3/A4 finish the call).
- [ ] **A3** `cli_interface/src/startup/audio_start.rs` -- a card whose path (`by_id`, else `video_node`) does not exist is registered with `add_missing_capture(name, by_hand)`; a card that is there keeps `add_capture` and today's resolution exactly (rows N1, N2, N3). Tests: the registration decision as a small function over the config and the device, tested with temporary paths (a missing path and a present one); no sound device is touched.
- [ ] **A4** `cli_interface/src/feeds/capture_loop.rs`, `cli_interface/src/tests/test_support.rs`, `cli_interface/src/tests/loop_tests.rs` -- loop tests first (rows N8 to N12): the waiting times (0.5, 1, 2, 4 s) and the search are passed in like `CardReturn`; the retries run only while that card is the active source; a try is cheap while the card is not in `/sys` or `/proc/asound/cards`; one warning after the last try, debug lines before; a lost card that came back (T8c) gets the same path. Then: `switch_audio` reports "sound not found"; the inner loop keeps a retry timer beside `problem_clear_at` and never sleeps for it.
- [ ] **B** `core_pipeline/Cargo.toml`, `core_pipeline/src/audio.rs` -- cpal 0.17.3 to 0.18.2, one commit, no behaviour change (rows P1 to P5): `cpal::Error` with `kind()`; `ErrorKind::Xrun` is the underrun; `DeviceChanged` and `RealtimeDenied` are news, not a dead stream — they must not mark a stream inactive and must not be the "first error"; `StreamConfig` by value; `play()` stays; `DeviceId::id()`; the 100 ms wait stays. Default features only, so the host on Linux stays ALSA. Tests: the existing audio tests pass unchanged; a new unit test that the error handler treats `DeviceChanged`/`RealtimeDenied` as news (the handler takes the kind, so it can be tested without a device).
- [ ] **C1** `core_pipeline/src/audio.rs` -- tests first (rows R1 to R6): a partial read of a full buffer fills the end of the output with silence; `full` is cleared after a partial read, so the next read hands out only new sound and the next write drops no sample too many; `clear()`; block copy equals sample-by-sample. Then fix `RingBuffer::read` (fill the tail, clear `full` correctly), copy in blocks instead of sample by sample, and add `clear()`.
- [ ] **C2** `core_pipeline/src/audio.rs` -- the deferred fault, tests first (row R7): `AudioPlaybackStream::stop` closes also after an error (no early return on `active`), holds no lock while the stream is dropped, and uses the same `StreamErrorHandler` as the capture stream. A shared helper for "take the stream out, pause, drop, no lock held" serves both streams.
- [ ] **C3** `core_pipeline/src/sound_convert.rs` (new), `core_pipeline/src/lib.rs` -- tests first (rows F1, F4, F5): `SoundFormat { sample: SampleKind (I16 | F32), channels: u16, rate: u32 }`, checked 1..=64 channels and 8000..=192000 Hz; `ToPlayer`: any `SoundFormat` to 48 kHz 16-bit stereo, takes bytes (little endian) or slices of samples in any lengths, keeps an unfinished frame for the next call, hands out blocks to a closure; mono to both sides; more than 2 channels use the first two; 16-bit 48 kHz stereo passes unchanged bit for bit. No rate change yet (C4 adds it).
- [ ] **C4** `core_pipeline/src/sound_convert.rs` -- tests first (rows F2, F3): `Resampler`, stereo f32 frames, windowed sinc (16 zero crossings per side, wider when the rate goes down, cutoff below the lower Nyquist), coefficient table made once in `new`; keeps its history between calls so block borders make no click; same result for any block sizes; exact integer position so nothing drifts. A known-pitch tone through it keeps its pitch and length. Then wire it into `ToPlayer` for the rate change.
- [ ] **C5** `core_pipeline/src/sound_convert.rs` -- tests first (rows F7, F8): `choose_format(offers, wanted_rate)` — rate first (exact wanted rate, else the nearest), then 2 channels, then more, then 1; then 16-bit, then float, then any other type cpal has. On offers that include 48 kHz stereo 16-bit the choice is the same as today's `find_config`.
- [ ] **C6** `core_pipeline/src/audio.rs` -- the player stream uses `choose_format` and `FromPlayer` (row F6): built for every PCM sample type cpal can name by one generic function; the callback pulls from `FromPlayer`, allocates nothing, and takes no lock beyond the ring's read lock; a device that offers 48 kHz stereo 16-bit plays the ring unchanged. Tests: the generic build path with a fake device config list (`choose_format` is tested in C5; here the wiring that the callback converts is checked with a fake ring and no device — real playback is on the real-device list under step 1).
- [ ] **C7** `core_pipeline/src/audio.rs` -- the capture stream uses `ToPlayer` (rows F9, F10, F11): built for every PCM sample type by the same generic function; it always hands 48 kHz stereo to its ring whatever `sample_rate` and channels the device gives; the per-capture debug line goes; the callback allocates nothing. Tests: a mono 44.1 kHz input through the conversion path lands in the ring as 48 kHz stereo (the conversion functions are tested in C3/C4; here the wiring and the ring content are checked with a fake callback, no device).
- [ ] **D1** `core_pipeline/src/sound_feed.rs` (new), `core_pipeline/src/lib.rs` -- tests first (rows W1 to W3): `SoundFeed` with `new()`, `start(SoundFormat) -> Result`, `write(&self, bytes: &[u8])`, `stop()`; `start` while running is a format change (converter new, ring empty); `stop` is silent at once; writes before `start` or after `stop` are ignored; it can start again; the ring holds 200 ms; the source's thread calls it and converts there, never blocking on the player.
- [ ] **D2** `core_pipeline/src/audio.rs` -- tests first (rows W5, W6): `remove_external_source` of the active source puts an empty ring into the player at once; `set_active_device` empties the new source's ring first. Then the two changes in `AudioPipeline`.
- [ ] **D3** `core_pipeline/src/sound_feed.rs`, `cli_interface/src/feeds/network_feed.rs`, `cli_interface/src/feeds/source_driver.rs`, `cli_interface/src/feeds/gamestream_feed.rs`, `cli_interface/src/tests/loop_tests.rs` -- `StreamAudio` becomes `{ name, sound: StreamSound }` with `StreamSound::Opus { packets, config }` (as today) and `StreamSound::Ready(Arc<SoundFeed>)`; `sync_network_audio` tells sessions apart by the channel or by `Arc::ptr_eq` (row W4). Loop tests first (rows W4, W7): a test driver hands a `Ready` feed through the loop and the player gets its sound; switching away stops it; only the test driver uses `Ready` — SPICE, Incus and RDP drivers stay untouched.
- [ ] **E** `_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md`, `_bmad-output/initiative-kvm-extension/deferred-work.md` -- tick 5.1 to 5.5 in step 5; add 5.11 to step 5 and to the T9 row; close the three T5e sound entries in `deferred-work.md` (the player stop hang, the default input at start-up, the card with no sound until a restart); list what must be listened to on real devices under step 1 (any-format device playback, mono and 44.1 kHz cards, ready sound from a test source, the retry path with a real card).

**Acceptance Criteria:**
- WHEN a capture card's path does not exist at start-up, the system shall register it as missing and open no sound device for it, and the default input shall never be played for it.
- WHEN a missing card is plugged in and chosen again, the system shall search for its sound in the order by-hand name, same-USB-device sound card, detected name, strict search, and shall never open the default input.
- WHILE a card is the active source and its sound was not found, the system shall retry at 0.5, 1, 2 and 4 seconds without sleeping, and shall log one warning after the last failed try.
- WHEN the system upgrades to cpal 0.18.2, the system shall behave exactly as before, and `DeviceChanged` and `RealtimeDenied` shall not mark a stream inactive.
- WHEN `RingBuffer::read` returns less than the output length, the system shall have filled the rest of the output with silence, and the next read shall hand out no old sound.
- WHEN a source is switched away or removed while its sound is active, the system shall put silence into the player at once.
- WHEN a device offers a format other than 48 kHz 16-bit stereo, the system shall convert to or from it and play at the correct pitch and speed.
- WHEN a capture device gives mono or 44.1 kHz, the system shall hand 48 kHz stereo to its ring.
- WHILE an audio callback runs, the system shall allocate nothing and take no lock beyond the ring's.
- WHEN a source hands over ready sound through `SoundFeed`, the system shall play it through the same player as a capture card's sound.

## Implementation Notes

(Empty at planning time.)

## Plan Change Log

(Empty until the first review loopback.)

## Review Triage Log

(Empty until the first review pass.)

## Design Notes

- **Missing at start is its own registration.** `add_missing_capture` keeps the decision local: `start` skips what is missing, so no detection runs and no device opens; the restart path is the only way in. A card that is there keeps `add_capture` and today's resolution, default input included — that is the owner's question (row N3), not ours to change here.
- **The USB-parent lookup replaces name matching for the restart.** The old `auto_detect_alsa_device` matches parts of names and could pick a webcam's microphone or the sound of a second card of the same model. `usb_sound_card` compares the USB device folder of the video node with the USB device folder of each sound card in sysfs, which is exact. It takes `sys_class` as a parameter so tests build a fake sysfs in a temporary folder.
- **Retries live in the loop, not in the pipeline.** The pipeline stays a library: `switch_audio` reports "sound not found", and the capture loop — which already owns timers like `problem_clear_at` and `CardReturn` — schedules the tries while that card is the active source. A try is cheap while the card is away because the sound list is read only when `/sys` and `/proc/asound/cards` have it.
- **cpal is upgraded before the format work.** The 0.18 error API (`Error` with `kind()`, new kinds) touches the same callbacks the format work rewrites; doing it first as a pure change keeps the two diffs apart (INV-3).
- **Conversion is plain data, streams are thin.** `sound_convert.rs` holds no threads and no locks: `ToPlayer`/`FromPlayer` are stateful converters over slices and closures, so every callback does is pull, convert, hand over. `choose_format` is a pure function over the offered configs, so the choice is testable without a device.
- **`SoundFeed` follows `OpusDecoderWorker`.** The same shape — a thread that never blocks, a ring handed to the pipeline — but the source writes ready bytes instead of the worker decoding Opus. The pipeline does not care which variant it holds; `StreamSound` only tells `sync_network_audio` how to spot a new session.
- **Empty the ring on switch and removal.** A ring that keeps old sound plays it after the switch; emptying at `set_active_device` and at `remove_external_source` of the active source makes every switch silent at once, which the initiative's verify step asks for.

## Doubts

Places where the code contradicts a decision, or a decision rests on a fact this machine could not check. None of these changed a decision.

1. **cpal 0.18.2's API could not be checked here.** The registry cache on this machine holds only cpal 0.17.3, and there is no network access, so the facts in item 5.1 (`cpal::Error` with `kind()`, `ErrorKind::Xrun`, `DeviceChanged`, `RealtimeDenied`, `StreamConfig` by value, private `DeviceId` fields, ALSA ending its worker after `DeviceNotAvailable`) are taken as given. Task B must confirm each against the real crate before building on them; if any is wrong, item 5.1 needs re-deciding.
2. **"A 44.1 kHz card plays at the wrong pitch" is only half true in the code.** `find_config` requires the configured rate (default 48 000) to lie inside the device's range, so a 44.1 kHz-only card fails to start today — silence and a warning, not a wrong pitch. The wrong pitch happens when the config's `sample_rate` is set to 44 100: the capture stream then runs at 44.1 kHz while the player reads the ring as 48 kHz. The mono claim is exactly true: `detect_channels` falls back to 1 channel and the ring plays it as stereo, at double speed. The fix (row F9) covers both; the stated reason was imprecise.
3. **`restart_capture`'s new order also meets cards that are there at start.** Decision 2 keeps today's behaviour for cards that are there at start, but `restart_capture` runs whenever a card is chosen again and its stream is missing or dead — including a card that was there at start and whose stream died. For such a card the new order (USB lookup, then the stored detected name) replaces today's "strict search of the stored name or error". This reads as intended (rows N4, N11), but it is a behaviour change for a present card's *restart*, not only for a missing card's; if the owner meant restart to stay strict for present cards too, say so before A2.
4. **`usb_sound_card` compares USB device folders, which fails for a sound chip on a different USB device.** Some capture cards present video and audio as separate USB devices (or the audio hangs off a hub port that resolves to a different folder). Then the lookup answers "no sound card yet" forever and the card stays silent until the detected-name path finds it. The retry path and the stored detected name cover this, but a real card of that kind is on the step-1 listen list (task E).
5. **`StreamErrorHandler` marks a stream inactive on the first real error, and the player would now share it.** Today the player's own error callback only logs and clears `active`; sharing the handler adds the 100 ms throttle and the "first error" log. That is what the deferred entry asked for, but it means a player error now deactivates playback the way a capture error does; nothing restarts the player stream afterwards (the pipeline restarts captures, not playback). If a dead player stream should come back by itself, that is a new decision, not part of T9.

## Verification

**Commands:**
- `scripts/check-source-kinds.sh` -- expected: exits 0 (no new source-kind queries outside the allowed files).
- The commands `make ci-local` prints, with the image `pouncelot-build-t8` in place of `pouncelot-build` (the Makefile has no setting for the image): `scripts/check-source-kinds.sh`, then the `podman run --rm --init ... pouncelot-build-t8 bash -ec "echo '=== Clippy ==='; cargo clippy --locked --all-targets --all-features; echo '=== Tests ==='; xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked --all -- --test-threads=1"` -- expected: clippy without errors, all tests pass (the new tests included, single-threaded).
- `make check-windows` -- expected: every program and test links for Windows (`scripts/cargo-windows.sh test --locked --workspace --no-run`).
- `make check-macos` -- expected: `cargo check --locked` passes for `x86_64-apple-darwin` and `aarch64-apple-darwin`.
- `make native-check`, `make native-test` -- expected: pass on the host (FFmpeg 9.x); faster iteration than the image.

**Manual checks:**
- Real devices (step 1 listen list, task E): a card whose sound is mono or 44.1 kHz plays at the right pitch and speed; a device that offers only another format plays; a source's ready sound is heard; a card missing at start comes back with its own sound, never a microphone.