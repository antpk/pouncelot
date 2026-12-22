---
title: 'Groundwork for full-colour network sources'
type: feature
ticket: 1
created: '2026-12-20'
status: built
baseline_revision: 'e0af125212cec8ef508f9d370bd93f52170faea7'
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

**Traces:** E09-REQ-01, E09-REQ-02, E09-REQ-03, E09-REQ-04, E09-REQ-18, E09-REQ-19, E09-REQ-20, E09-REQ-21, INV-1, INV-4, INV-5

**Problem:** Pouncelot assumes every source is a capture card or GameStream, only accepts YUV pictures from a source, and can throw away the newest picture. VNC, SPICE and RDP need none of that to be true.

**Approach:** Add an explicit source kind, a full-colour frame path, a frame hand-over that always keeps the newest picture, and config handling that keeps settings it does not know. No new source type is added and nothing changes for existing sources.

## Boundaries & Constraints

**Always:**
- INV-1 — Network, login and decoding work never runs on the winit event-loop thread.
- INV-4 — Existing capture-card and GameStream configs load and behave as before.
- INV-5 — No CH9329 configuration is sent and that code path is not changed.
- Every decision on a source's kind is a `match` on `SourceKind` that names each variant. No `_` arm, `matches!` or `if let`, so a new variant fails to compile at every place that must handle it.

**Never:**
- A `vnc:`, `spice:` or `rdp:` block, variant or crate (9.5, 9.2, 10.4, 11.2), or a general driver trait (11.1).
- `deny_unknown_fields` on `ConfigDevice`, or removing it from any type that has it.
- A frame buffer pool for RGBA.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| E09-REQ-01 | Full-colour frame | Provider returns RGBA, 4x2 | `CaptureOutcome::Frame` with the same bytes and an empty UV plane | No error |
| E09-REQ-21 | Wrong buffer size | RGBA length is not width x height x 4, or a side is 0 | Frame is not passed on | `Err` naming size and length |
| E09-REQ-02 | Still source that waits for data itself | `NoFrameYet`, `waits_for_frames()` true | Loop continues without the 100 ms sleep | No error |
| INV-4 | Card without signal | `NoFrameYet`, `waits_for_frames()` false | 100 ms sleep as before | No error |
| E09-REQ-19 | Window busy | Channel full with A, then B sent | Receiver gets B, drop counter +1, window is woken | No error |
| E09-REQ-04 | Only an unknown block | `vnc: {host: x}`, no `by_id` or `gamestream` | Load fails | Message names the source and `vnc` |
| E09-REQ-20 | Unknown key beside a known source | `by_id` plus `future_setting: 3` | Loads with a warning; load, save, load keeps the key and value | No error |
| E09-REQ-18 | Network target without serial port | GameStream, KVM on | Stored kind is GameStream | No error |
| E09-REQ-18 | Serial target whose worker failed | Serial configured, worker not started | Reads as see-only, so a reconcile retries it | As before |

</frozen-after-approval>

## Code Map

Lines checked at ac7b195.

- `pouncelot-config/src/lib.rs` -- `ConfigDevice` 224, `gamestream` field 264, `with_defaults` 276, `validate_all` source check 1264-1277, tests from 1342.
- `device_manager/src/config.rs` -- `load_config` source checks 134-160, path warning 163, tests from 430. `device_manager/src/registry.rs:43` builds a `ConfigDevice` literal.
- `core_pipeline/src/lib.rs` -- `VideoCaptureProvider` 47, `RawNv12Outcome` 79, `CaptureOutcome` 99, `capture_and_split_planes` 655. An empty UV plane already means RGBA downstream; do not change the renderer.
- `cli_interface/src/main.rs` -- `spawn_capture_thread` 890, frame send 1386-1438, `NoFrameYet` 1441 with its sleep at 1456, channel created 2251, spawned 2365, shutdown flag set 2524 right after `wm.run` returns. Test callers of `spawn_capture_thread`: 2938, 2956, 3010, 3024.
- Kind decisions in `cli_interface/src/main.rs` -- 501, 666, 824, 1048, 1206, 1253, 1328, 1997, 2071. `network_feed.is_some()` is about a live session, not the kind: leave it. 1301 and 1476 only read `fps`: leave them.
- Kind decisions in `windowing/src` -- `kvm_manager.rs` 416, 493; `live_apply.rs` 122, 147, 265, 586, 594 and `same_endpoint` near 476; `settings_panel.rs` 1517; `source_editor.rs` 337, 352, 1029, 1252; `sources_list.rs` 36.
- `windowing/src/kvm_manager.rs` -- `TargetKvmState` 179, `TargetKind` 403, `of_state` 430, `build_target` 492, test 1417.
- `windowing/src/live_apply.rs:1271` -- `every_device_field_is_classified` must name the new field.
- `windowing/src/renderer.rs` -- single-texture shader returns alpha unchanged at 36.

## Tasks & Acceptance

**Execution:**
- [x] 1. `pouncelot-config/src/lib.rs`, `device_manager/src/config.rs`, `device_manager/src/registry.rs` -- add `SourceKind<'a> { Capture, GameStream(&'a GameStreamConfig) }`, `ConfigDevice::kind()`, and a flattened map of unknown keys that is written back on save; name unknown keys in the missing-source errors (both places) and warn about them otherwise -- E09-REQ-03, 04, 20. Unit tests for the config matrix rows, and one that loads `sample_config.yaml` and finds no unknown keys.
- [x] 2. `core_pipeline/src/lib.rs` -- add `next_frame_rgba()` (default: not available) and `waits_for_frames()` (default false) to the trait, use the first in `capture_and_split_planes` before the NV12 path, and expose the second on `VideoCapture` -- E09-REQ-01, 02, 21. Unit tests for the frame matrix rows.
- [x] 3. `cli_interface/src/main.rs` -- replace the dropped-newest send with a small sender that swaps an unread frame for the new one, and skip the idle sleep when `waits_for_frames()` -- E09-REQ-02, 19. Unit test for the window-busy row.
- [x] 4. `cli_interface/src/main.rs`, `device_manager/src/config.rs` -- turn the listed kind decisions into exhaustive matches -- E09-REQ-03.
- [x] 5. `windowing/src/live_apply.rs`, `settings_panel.rs`, `source_editor.rs`, `sources_list.rs` -- the same -- E09-REQ-03.
- [x] 6. `windowing/src/kvm_manager.rs` -- store the `TargetKind` in `TargetKvmState` when the target is built, return it from `of_state`, and match on `SourceKind` in `of_device` and `build_target` -- E09-REQ-18.
- [x] 7. `windowing/src/renderer.rs` tests -- draw a 2x2 RGBA texture (red, green, blue, white) through the single-texture shader offscreen and read it back; skip when there is no GPU adapter, as `windowing/tests/overlay_gpu_render.rs` does -- E09-REQ-01.

**Acceptance Criteria:**
- E09-REQ-03: The production code shall contain no `gamestream.is_some()` or `gamestream.is_none()` outside `ConfigDevice::kind()` and the two source validations.
- INV-4: WHEN an existing config is loaded and saved, the file shall hold the same settings as before this change.

## Implementation Notes

- Task 1 (commit 73fa13d, 2026-12-20): `SourceKind<'a>` and `ConfigDevice::kind()` added to pouncelot-config next to `ConfigDevice`; `kind()` returns `GameStream(&gs)` when the block is present, else `Capture`, and derives only `PartialEq` (`GameStreamConfig` holds `Vec<String>`, so no `Eq`). Unknown keys land in a new flattened `unknown: BTreeMap<String, serde_yaml_ng::Value>` field on `ConfigDevice` (empty maps are not serialised; `serde_yaml_ng` was already a dependency). Both missing-source errors name the unknown keys: `device_manager::load_config` returns "device 'Mac': unrecognised source block 'vnc' — this version of Pouncelot supports by_id (capture card) or gamestream" (E09-REQ-04), and `validate_all` reports "missing feed source — unrecognised source block(s) '...' found; this version of Pouncelot supports by_id (capture card) or gamestream". With a known source plus unknown keys, `load_config` logs one `log::warn!` per device naming the keys and loads (E09-REQ-20); load → save → load keeps the keys, proven by a capturing-logger test. Added field to every `ConfigDevice { ... }` literal the compiler reported: `device_manager/src/registry.rs` (save path), test helpers in `windowing/src/kvm_manager.rs`, and `every_device_field_is_classified` in `windowing/src/live_apply.rs` now names `unknown`. Tests: 5 new in pouncelot-config (kind, unknown-key round trip with known fields unchanged, clean device writes no extra YAML, validate_all naming), 3 new in device_manager (fail naming, warn-and-keep, sample_config has no unknown keys); `make native-check` clean and `make native-test` 1204 passed / 0 failed. Not started: tasks 2–7, so the E09-REQ-03 grep check still shows the pre-existing `gamestream.is_some()/is_none()` call sites — they are converted in tasks 4–5.

- Task 2 (commit e59e8c5, 2026-12-20): `VideoCaptureProvider` gained `next_frame_rgba()` (default `Ok(None)` = no full-colour path; documented as tightly packed RGBA8, `width * height * 4` bytes, alpha 255 is the producer's job — callers never scan frames) and `waits_for_frames()` (default `false`; "NoFrame is only returned after waiting for data itself"). `capture_and_split_planes` tries the RGBA path first, before the NV12 fast path: the bytes pass through unchanged in the Y-slot with an empty UV plane (the downstream RGBA marker), and a buffer whose length is not `width * height * 4`, or with a zero side, returns an `Err` naming the size and length instead of being passed on (E09-REQ-21). `waits_for_frames()` is exposed on `VideoCapture` (delegates to the provider). Every existing provider (ffmpeg, v4l2, mock, `IdleProvider`, GameStream) keeps the trait defaults, so their behaviour is unchanged. Tests: 4 new in core_pipeline — 4x2 RGBA pass-through with distinct bytes, wrong-length rejection, zero-side rejection, default-false plus `VideoCapture` exposure.

- Task 3 (commit 7393475, 2026-12-20): `LatestFrameSender` in cli_interface holds a clone of the receiver; on `Full` it takes the unread frame out and re-sends (single producer, so the swap ends) and returns the number dropped. Because of the held receiver `Disconnected` can no longer happen, so the capture thread no longer ends via "Frame channel closed" — it ends through the shared shutdown flag, set as soon as `wm.run` returns (the old `break` arm is gone). The capture loop wakes the window after every send, including after a swap: the window may have drained the channel between the take and the re-send. The `NoFrameYet` 100ms idle sleep is skipped when `claimed.capture.waits_for_frames()` (E09-REQ-02); a signal-less capture card keeps the sleep as before (INV-4). Comments that claimed the capture thread blocks on a full channel are corrected — it never did. The four test callers of `spawn_capture_thread` keep compiling: the shutdown-flag test keeps its own receiver, and `spawn_mock_capture_thread` passes the capture thread a receiver clone while returning the original to the tests. Test: 1 new — channel full with A, send B → receiver gets B, drop counter +1, swap completes. `make native-check` clean; full workspace test run 1209 passed / 0 failed / 5 ignored (task 1's 1204 plus the 5 new tests here); the `gamestream.is_some()/is_none()` grep still shows only the pre-existing source validations and test code — tasks 4–5 convert them.

- Task 4 (commit f50c4f4, 2026-12-20): every kind decision in `cli_interface/src/main.rs` and the path-warning loop in `device_manager::load_config` now matches on `ConfigDevice::kind()` and names both variants — no `_` arm, no `matches!`, no `if let`. Where a site needs the GameStream config it comes from the `GameStream(gs)` arm: `create_capture_for_feed`'s idle-capture fallback and `try_start_gamestream`'s session build (a capture device there returns the same Identity error as before). The three "is this feed a network feed" bools (feed-switch reconnect flag, R6-06 app-switch guard, capture-loop auto-reconnect gate) are explicit matches producing a `feed_is_network` flag — a missing device means not-a-network feed, exactly as the old `is_some_and`/`map_or` did. The audio pre-mapping and capture-stream registration loops skip GameStream through a match arm. `create_capture_for_feed`'s `if let Some(gs)` was not among the code-map anchors, but the Always rule forbids an if-let kind decision, so it is converted too. The two fps-only reads (idle capture after a failed app switch, EndOfStream fps) keep reading the block directly, per the plan. The source validations (`device_manager/src/config.rs` and `validate_all`) keep their `gamestream.is_some()` — they check which source block is present, which is what `kind()` is derived from. No behaviour change: each match does exactly what the old condition did. `make native-check` clean; full workspace test run 1209 passed / 0 failed / 5 ignored.

- Task 5 (commit c732789, 2026-12-20): the same conversion in the four windowing files: `live_apply`'s `plan_with` new-card audio restart reason, `serial_kvm`, `merge_live_with`'s audio baseline, `feed_color_override` and `feed_info` (now matching on `kind()` instead of the raw block); `settings_panel`'s `is_remote`; `source_editor`'s `shared_port_warnings` skips, the KVM block's remote flag and the overview's port column; `sources_list`'s `tag()`. `same_endpoint` compares by kind: two GameStream sources pair by non-empty host and port, two capture sources by non-empty by-id, and different kinds never pair — identical to the old logic for every config that passes validation (exactly one source block), and the `diff_sources` tests (rename by by-id, rename by host/port, empty host never pairs, empty by-id never pairs) pass unchanged. `kvm_manager.rs` deliberately untouched — task 6. `make native-check` clean; full workspace test run 1209 passed / 0 failed / 5 ignored. The E09-REQ-03 grep now shows only the source validations, test code, and the two `kvm_manager.rs` sites task 6 converts.

- Task 6 (commits b2e4acf, 65c2b3e, 2026-12-20): `TargetKvmState` gained a private `kind: TargetKind` field, set at every construction site (`new`, `disabled`, `new_from_config_with`, `build_target`) — the kind is stored when the target is built, not inferred from the serial path. `of_state` returns the stored kind, except that a disabled target still reads `SeeOnly` (the comment stays: a serial device whose worker failed reads as see-only, so a reconcile retries it). `of_device` and `build_target` match on `device.kind()` naming both variants — no `_` arm. KVM behaviour is unchanged and the CH9329 configuration code is untouched (INV-5). Tests: `gamestream_targets_report_the_stored_gamestream_kind` — a GameStream target built with no serial path and one built with an empty serial path both report GameStream from `of_state` and `of_device`, and the recorder factory confirms no CH9329 command is ever sent; and `serial_target_whose_worker_failed_reads_as_see_only_and_is_retried` — a factory returning `available == false` (the spawn-failure shape of `default_worker_factory`) leaves the target unavailable, `of_state` reads SeeOnly, and a reconcile against the same config — which still says serial — does not carry the dead target over and asks the factory again, which is exactly the retry mechanism the E09-REQ-18 matrix row names. The existing `target_kind_matches_what_build_target_creates` test (the `of_device == of_state` sweep over serial, disabled-KVM, empty-port, no-KVM and GameStream devices) passes unchanged. `make native-check` clean; full workspace test run 1212 passed / 0 failed / 5 ignored.

- Task 7 (commit 1bd64b6, 2026-12-20): `test_single_texture_shader_renders_rgba_bytes_unchanged` in the `renderer.rs` tests module builds the single-texture pipeline exactly like `Renderer::create_from_device_queue` (the `SHADER_WGSL` source, the same bind group layout — a filterable D2 texture at binding 0 and a filtering sampler at binding 1 — the same vertex layout, sampler and primitive state), uploads a 2x2 Rgba8Unorm texture — red, green, blue, white, alpha 255, top-left to bottom-right — draws the production full-screen quad (`VERTICES`/`INDICES`) into a 2x2 offscreen target, and reads it back through `aligned_bytes_per_row` / `strip_row_padding`, the same row-padding helpers the screenshot path uses. Every output pixel is asserted: the quad's V-flip puts data row 0 at the top of the screen and `fs_main` returns `textureSample` unchanged, so the bytes come back byte-for-byte with alpha untouched (E09-REQ-01). The GPU is acquired like `windowing/tests/overlay_gpu_render.rs`'s `gpu()`, and the test skips (passes) when there is no adapter. On this workstation an adapter exists (`/dev/dri/card0`), and with `--nocapture` no skip line was printed — the test ran for real. `make native-check` clean; full workspace test run 1212 passed / 0 failed / 5 ignored.

- Review fixes (commits 0461462, 5426432, 85797e7, 15d2bfd, 2026-12-20): the patch/bad_plan findings from the Review Triage Log — O1, O2, O4, O5, O6, O8, Q1, Q2, Q3 (O3, O7, O9 were rejected there). **0461462** (O1 + Q3, core_pipeline): `next_frame_rgba` returns `RgbaOutcome { Frame(u32, u32, Vec<u8>), NoFrame, Unavailable, Failed(String) }` (default `Unavailable`) instead of `Result<Option<(u32, u32, Vec<u8>)>, String>`. `capture_and_split_planes` maps it exactly like `RawNv12Outcome`: `Frame` keeps the size check and passes the bytes through; `NoFrame` maps to `EndOfStream` when `provider.is_end_of_stream()`, else `NoFrameYet`, returning early without touching the NV12 or Video paths; `Failed` becomes `Err`; `Unavailable` falls through. The `waits_for_frames` doc now says GameStream waits up to 100 ms but stays `false`, so its behaviour does not change. New `NoFrameRgbaProvider` (its `next_frame`/`next_frame_raw_nv12` panic, proving no fall-through) and two tests: no frame → `NoFrameYet`, end of stream → `EndOfStream`. `cargo test -p core_pipeline`: 193 passed. **5426432** (O2 + Q1 + Q2, cli_interface): the idle-sleep decision moved into private `idle_sleep_after_no_frame(waits_for_frames: bool) -> Option<Duration>` (`None` when the provider waits, `Some(100 ms)` otherwise) used by the capture loop, with `test_idle_sleep_after_no_frame_skips_for_waiting_providers` covering both matrix rows; the exit-condition comment no longer lists "renderer exit" and the drop-counter comment now says frames are swapped, never blocked on, and counted in `drop_counter`. windowing/cli tests under Xvfb :99, `--test-threads=1`: 43 passed. **85797e7** (O4 + O8, pouncelot-config + device_manager): `ConfigDevice.unknown` is keyed by `serde_yaml_ng::Mapping` instead of `BTreeMap<String, serde_yaml_ng::Value>`, so a non-string YAML key (e.g. `1: x`) beside a known source loads and round-trips instead of failing the whole load; `format_unknown_keys` renders each key as YAML text. The missing-source error in both `device_manager::load_config` and `validate_all` now says "unrecognised setting(s)" instead of "source block", still naming the device and the keys; the expected error text in both crates' tests was updated. New test `non_string_yaml_key_beside_a_known_source_loads_and_round_trips`. pouncelot-config 38 passed, device_manager 115 passed. **15d2bfd** (O5 + O6, windowing): the single-texture pipeline construction moved out of `Renderer::create_from_device_queue` into private `create_single_texture_pipeline(device, format) -> (RenderPipeline, BindGroupLayout)`, used by both production and the GPU test, so the test cannot drift from what ships; production rendering is unchanged (same shader, bind group layout, pipeline settings and labels). The test now draws a 4x2 texture — the four primaries plus mid-range texels (128, 64, 200) — and asserts byte-for-byte readback of all of them; its no-adapter skip uses `log::warn!` instead of `eprintln!`. windowing lib tests under Xvfb :99, `--test-threads=1`: 559 passed (adapter present via `/dev/dri/renderD128`, so the GPU test ran for real).

- 2026-12-20: owner check passed on my-desktop with an AppImage built from dc8d11a (`/home/user/dev/pouncelot-9.1-test.AppImage`): capture card and GameStream feed work as before.

## Plan Change Log

- Review 1 (2026-12-20), finding O1: `next_frame_rgba` returned `Ok(None)` both for "no full-colour path" and for "no frame yet", so a full-colour source with no frame fell through to the NV12 and Video paths, and only `next_frame` could report no-frame or end of stream. Amended Design Notes: the method returns an outcome enum shaped like `RawNv12Outcome` (frame, no frame, not available, failed); "no frame" becomes `NoFrameYet`, or `EndOfStream` when `is_end_of_stream()`. Known-bad state avoided: a VNC/SPICE/RDP driver that must also implement `next_frame` and waits twice per cycle. Only the task-2 trait method and its caller change. KEEP: everything else in tasks 1-7, including the RGBA size check, `waits_for_frames`, `LatestFrameSender` and all tests.

## Review Triage Log

Pass 1 (lenses: quick, run three times: Opus, Qwen, Helium). Helium: no findings. Counts: medium 2, low 7, false 2.

| # | Source | Finding | Verdict | Route | Evidence / action |
|---|---|---|---|---|---|
| O1 | Opus | `next_frame_rgba` `Ok(None)` is ambiguous | medium | bad_plan | Design gap, see Plan Change Log; task-2 method re-derived |
| O2 | Opus | No test that the loop skips or keeps the 100 ms sleep | low | patch | Move the decision into a small function and test both rows |
| O3 | Opus | Window wake after a swap not tested | low | reject | Needs a live event loop; covered by inspection, as the plan allows |
| O4 | Opus | Non-string YAML key in a device now fails the load | low | patch | Flattened map keys must be strings; key the map by YAML value instead |
| O5 | Opus+Qwen | `eprintln!` in `windowing/src/renderer.rs` test | low | patch | AGENTS.md rule; use `log` or return quietly |
| O6 | Opus | GPU test copies the pipeline set-up and uses only 0/255 | medium | patch | `new_with_device_queue` needs a surface, so share a private pipeline builder between production and the test, and use mid-range values |
| O7 | Opus | `remote_editor.rs:657` `let … else` on `gamestream` | false | reject | Mutable data access in an editor the caller only opens for GameStream; the caller's kind decision is already an exhaustive match (`settings_panel.rs:1517`) |
| O8 | Opus | Every unknown key called a "source block" | low | patch | Say "unrecognised setting(s)" |
| O9 | Opus | Full-colour frames miss telemetry events | false | reject | The NV12 fast path skips them the same way; consistent with existing behaviour |
| Q1 | Qwen | Exit-condition comment still lists "renderer exit" (`main.rs` ~1671) | low | patch | Update comment |
| Q2 | Qwen | "blocking send() … never drops" comment (`main.rs` ~1159) | low | patch | Update comment |
| Q3 | Qwen | `waits_for_frames` doc says GameStream reports no-frame at once | low | patch | It waits 100 ms; say it stays `false` to keep its behaviour unchanged |

## Design Notes

- **Newest frame.** The sender keeps a clone of the receiver. On `Full` it takes the old frame out and sends again; there is only one producer, so this ends. It must wake the window after every send, also after a swap: the window may have drained the channel between the take and the send. Holding a receiver means `Disconnected` can no longer happen, so the thread ends through the shutdown flag, which is set as soon as the window loop returns. Update the comments that say otherwise.
- **`next_frame_rgba`** returns `RgbaOutcome { Frame(w, h, bytes), NoFrame, Unavailable, Failed(String) }`, default `Unavailable`, mapped in `capture_and_split_planes` exactly like `RawNv12Outcome`.
- **`waits_for_frames`** means "`NoFrame` is only returned after waiting for data". GameStream stays `false`, so its behaviour does not change.
- **Alpha** is the producer's job: the trait's documentation says tightly packed RGBA8 with alpha 255. Do not scan frames to check it.
- **`kind()`** returns `GameStream` when the block is present, else `Capture`. Validation still rejects both and neither.

## Verification

**Commands:**
- `make native-check` -- expected: no errors
- `make native-test` -- expected: all tests pass
- `grep -nE "gamestream\.is_(some|none)" cli_interface/src/*.rs windowing/src/*.rs device_manager/src/*.rs` -- expected: only test code and the source validations

**Manual checks (if no CLI):**
- The owner checks that a capture card and a GameStream feed still work.
