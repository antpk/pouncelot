---
title: 'T9 task B: cpal 0.17.3 to 0.18.2'
type: task
plan: _bmad-output/plan-t9-sound-player.md
task: B
created: '2026-12-28'
status: built
baseline_revision: '3902802cc3e0ae0ad8c61f8ddef6b531e3fdd3dd'
route: oneshot
review: none
---

# Task B: cpal 0.17.3 to 0.18.2 (plan rows P1 to P5)

One commit, no behaviour change except P3. Files: `crates/core_pipeline/Cargo.toml`, `Cargo.lock`, `crates/core_pipeline/src/audio.rs`.

## Steps

1. Bump `cpal` to `"0.18.2"` (optional, default features) in `crates/core_pipeline/Cargo.toml`; run `cargo update -p cpal --precise 0.18.2` in the container; check `git diff --stat Cargo.lock` and list every changed package.
2. Read cpal 0.18.2 in the container registry: CHANGELOG, UPGRADING, `src/error.rs`, the ALSA id/description construction. No guessing from memory.
3. Tests first: the existing error-handler tests keep their meaning with the new way of making an error; new tests for DeviceChanged/RealtimeDenied (news: stream stays active, not the first error, no wait) and for every other kind that can be built (deactivates).
4. Code:
   - `AudioError::BuildStreamError/PlayStreamError/StreamError` hold a `cpal::Error`, names and texts unchanged.
   - `StreamErrorHandler::on_error` uses `err.kind()`; Xrun stays the underrun (debug only); DeviceChanged and RealtimeDenied are news (one debug/info line, no inactive, no `errored`, no wait); every other kind is a real error as today.
   - One small function answers "is this kind only news" and serves both the capture handler and the playback stream's error callback (which today marks inactive on every error).
   - `StreamConfig` by value where the new interface wants it; `play()` stays; device ids through the `DeviceId::id()` accessor, proving from the cpal source that the ALSA string is unchanged (pcm name without host prefix).
   - The 100 ms wait after a real error stays.
5. Checks: filtered audio tests while iterating; clippy `--locked -p core_pipeline --all-targets --all-features`; `cargo check --locked -p cli_interface --no-default-features`; the full test script before the commit; `make check-windows` on the host.
6. Commit (one commit, named files only), set this file's status to `built`, write the report.

## Implementation Notes

### What changed

- `crates/core_pipeline/Cargo.toml`: `cpal` bumped to `"0.18.2"` (optional, default features; `audio = ["dep:cpal"]` unchanged). One `cargo update -p cpal --precise 0.18.2` in the container; no other `cargo update`.
- `crates/core_pipeline/src/audio.rs`: migrated to the 0.18 error / config / `DeviceId` API and gave the news kinds their own treatment (P3). No other behaviour change.

### Cargo.lock: changed packages

Only cpal and what cpal itself needs changed (verified with `git diff --stat Cargo.lock` plus a name/version diff of HEAD vs the working tree). The Windows/Android stack cpal 0.18 needs (`windows` 0.62.2, `windows-core` 0.62.2, `jni` 0.22.5, `windows-sys` 0.52+, `windows-targets` 0.52.6) was already in the lock from other workspace crates, so nothing was added; cpal 0.17.3's old stack was dropped.

- Version changed: `cpal` 0.17.3 -> 0.18.2; `mach2` 0.5.0 -> 0.6.0 (cpal's Apple dependency).
- Removed (cpal 0.17.3's now-unreferenced deps): `jni` 0.21.1, `cesu8` 1.1.0 and `combine` 4.6.10 (jni 0.21's deps), `windows-sys` 0.45.0, `windows-targets` 0.42.2, and the seven `windows_*` 0.42.2 crates (`windows_aarch64_gnullvm`, `windows_aarch64_msvc`, `windows_i686_gnu`, `windows_i686_msvc`, `windows_x86_64_gnu`, `windows_x86_64_gnullvm`, `windows_x86_64_msvc`).
- Added: none.

### audio.rs changes (rows P1-P5)

- P2/P3 errors: `AudioError::BuildStreamError/PlayStreamError/StreamError` now hold a `cpal::Error` (names and Display texts unchanged). New `fn error_kind_is_news(kind: cpal::ErrorKind) -> bool` matches `Xrun | DeviceChanged | RealtimeDenied`; both the capture `StreamErrorHandler::on_error` and the playback stream's error callback call it. News -> one debug line (Xrun keeps "buffer underrun (harmless)"; the others "stream news: {kind} (harmless)"), the stream stays active, `errored` is not set, no wait. Every other kind is a real error as before (the first logs and deactivates, later ones sleep 100 ms). The playback callback previously marked inactive on every error; now news leaves it active (sharing the whole handler is task C2).
- P5 lifecycle: `build_input_stream`/`build_output_stream` take `StreamConfig` by value (`config.into()`, no `&`); `play()` is still called on both streams (it must be - 0.18 no longer auto-starts). Device ids go through `DeviceId::id()` (`device.id().map(|id| id.id().to_string())`) in `start_device_info` and `find_strict_input_device`.
- P1 id string unchanged: in cpal 0.18.2 `src/host/alsa/enumerate.rs` the PCM id is built as `format!("{prefix}:CARD={card},DEV={device}")` with prefixes `hw`/`plughw` (no host prefix), identical to 0.17.3 (the only diff there is the error type). `DeviceDescription::name()`/`Display` are also byte-identical between versions. So `alsa_device_matches` and `find_start_device` compare the same strings (e.g. `plughw:CARD=0,DEV=0`).

### Other cpal 0.18 behaviour that touches us (CHANGELOG / UPGRADING)

- **Streams no longer auto-start on `build_*_stream()`; call `play()`** (CHANGELOG 0.18.0 "Changed"; UPGRADING item 7). Previously ALSA/CoreAudio/JACK auto-started. We call `play()` on both streams, so this is why `play()` stays; a stream built but never played would now stay paused.
- **Default input/output configs prefer 48 kHz, then 44.1 kHz, then the device max** (0.18.0 "Changed"; UPGRADING item 4). We do not use the default config - `find_config` iterates `supported_input/output_configs()` and picks with `with_sample_rate(target_sr)` - so we are not affected.
- **Default sample-format heuristics changed** (`cmp_default_heuristics` ranks F32 > F64 > integer widths; default configs may return I32/I24) (0.18.0 "Changed"; UPGRADING item 5). Affects `default_*_config()`, which we do not call; we iterate the ranges ourselves.
- **ALSA error callback now reports `DeviceNotAvailable` on device removal, and polling errors trigger underrun recovery instead of looping** (0.18.0 "Changed"/"Fixed"). Matches P4: `DeviceNotAvailable` is a real error that deactivates, and ALSA is less likely to tight-loop.
- **`RealtimeDenied` and `DeviceChanged` are new kinds** (`RealtimeDenied` was previously only printed to stderr) (0.18.0 "Added"). These are the P3 news kinds.
- **`audio_thread_priority` feature renamed to `realtime-dbus`**; `realtime` alone is a no-op on Linux without it (0.18.0 "Changed"; UPGRADING item 6). We use default features, so no real-time scheduling is requested; nothing to do unless we ever want it.
- **WASAPI** (0.18.2 "Fixed"/"Changed"): reported buffer sizes no longer off by one frame; default-device changes no longer report `DeviceChanged`; `windows`/`windows-core` pinned to 0.62. Windows-side notes; we handle `DeviceChanged` as news regardless.
- **JACK** (0.18.2 "Fixed"): `Device::id` no longer embeds the PID, so `DeviceId` is stable across restarts. JACK is not our Linux host (ALSA is), but it confirms ids are meant to be stable for matching.
- **ALSA `device_by_id()` now accepts PCM shorthand names** like `hw:0,0` / `plughw:foo` (0.18.0 "Added"). Our matching compares the full id string, so this only widens what `device_by_id` resolves; it does not change the strings we compare.

### Other ErrorKind review (any other "harmless/informational" kind?)

I read every variant's doc in cpal 0.18.2 `src/error.rs`. Only `DeviceChanged` ("the stream remains active and no rebuild is required"), `RealtimeDenied` ("Audio will still play") and `Xrun` (a glitch; the stream continues) describe a stream that goes on - those are the three news kinds. `DeviceBusy` says "retrying after a short delay may succeed", but that is retry advice for a device that could not be opened, not "harmless", so it stays a real error. `Other` says "Treat them as permanent". No other kind is documented as harmless or informational; none changed handling.

### Tests

- Existing error-handler tests keep their meaning; only the way an error is made changed (`cpal::StreamError::X` -> `cpal::Error::new(cpal::ErrorKind::X)`, `BufferUnderrun` -> `Xrun`).
- New: `device_changed_and_realtime_denied_keep_the_stream_active_and_do_not_wait`, `news_kinds_are_not_the_first_error` (a real error after news still deactivates and is reported at once), `every_other_kind_deactivates` (all 11 non-news kinds).

### Checks

- Filtered audio tests: 56 passed. Full test script: all groups pass (core 149+1, loop 28, cards 15+24, integ 2+3, rest 124).
- `cargo clippy --locked -p core_pipeline --all-targets --all-features`: no errors, no new warning on any changed line.
- `cargo check --locked -p cli_interface --no-default-features`: passes.
- `make check-windows` on the host: passes (cpal 0.18.2 + windows 0.62.2 link for `x86_64-pc-windows-gnullvm`).
