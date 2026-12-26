---
title: 'T4: own error type for video sources'
type: refactor
ticket: ''
created: '2026-12-26'
status: in-review
baseline_revision: '09877264ba780d4ced39bd5a917d5c6441cbdfaa'
route: full
route_source: auto
risk: medium
review: thorough
review_source: pinned
lenses_ran: [quick-helium, quick-qwen]
review_loop_iteration: 0
context:
  - _bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md
  - AGENTS.md
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** `VideoCaptureProvider::next_frame` (core_pipeline/src/lib.rs:53) returns `Result<Option<PoolBuffer>, ffmpeg::Error>`. Four crates — vnc_client, spice_client, rdp_client, cli_interface — depend on ffmpeg-next only to name that error. They never look inside it: no code in the workspace matches a variant, compares or searches the error text. Every error becomes a `String` at core_pipeline/src/lib.rs:729 and 838 and is then only logged, counted, or wrapped.

**Approach:** introduce `core_pipeline::CaptureError`, change the trait to it, drop the four ffmpeg-next dependencies, then (separately) move the two picture-placement helpers out of gamestream_client into windowing. Success: the four crates build without naming `ffmpeg-next`, and the same tests pass. Behaviour must not change: `Ok(None)` stays, and every log line keeps its exact text.

## Boundaries & Constraints

**Always:** INV-1 (no CH9329 configuration), INV-2 (Linux behaves as before), INV-3 (moves and changes never share a commit), INV-4 (nothing blocks the event loop). Log text is byte-identical. `Ok(None)` semantics stay. Existing tests keep passing; none is deleted. Test-only files end in `_tests.rs`; no `cargo fmt` on whole files.

**Never:** new retry behaviour, new variants no code uses, matching on the new error anywhere, removing the ffmpeg-next dependency from gamestream_client (it decodes with it), changing `new_ffmpeg*`/`from_config`/frame_converter signatures unless the compiler forces it.

</frozen-after-approval>

## Code Map

Line numbers are of 0987726.

- `core_pipeline/src/lib.rs` — the trait (:53), `FfmpegProvider` impl (:192-215, `?` on `send_packet`, `Err(e) => return Err(e)` at :205-207, `Eof => continue` at :205), `VideoCapture::next_frame` forwarder (:536-571), `capture_and_convert_rgb` (:728, `map_err(|e| e.to_string())` at :729, no caller outside this file), `capture_and_split_planes` (:768, `map_err` at :838). Constructors `new_ffmpeg*`/`from_config` (:240, :245, :275, :452) keep `ffmpeg::Error`. core_pipeline does NOT re-export ffmpeg (:4 is a private alias).
- `core_pipeline/src/v4l2_capture.rs` — the only impl that returns Err. Sites: :2162 `Unknown` (DQBUF ioctl fail; `dqbuf` itself returns `String`, logged at :2161), :2197/:2312/:2333/:2338 `InvalidData` (MJPEG decoder missing, retry dqbuf fail, retries exhausted, unknown format), :2659/:2688/:2699 `InvalidData` (NV12 buffer too small, zero-length planes). Helpers naming `crate::ffmpeg::Error`: :2398, :2533, :2646, :2797 (feed the trait); :2743 `next_frame_nv12_fast` feeds only `RawNv12Outcome::Failed` via `to_string` (:2374) — unaffected. Raw NV12 path (:2345ff, `Failed(String)` at :2358, :2374) is String-based and unaffected.
- `core_pipeline/src/mock_capture.rs:166` `MockVideoCapture` — always `Ok`. `benchmark.rs:245` uses `MockCaptureSource::next_frame` (:43, `MockCaptureError`) — NOT the trait, untouched. `benchmark.rs:292-313` wraps any `Err(String)` into `BenchmarkError::Capture("Frame capture failed at frame {}: {}")`.
- `gamestream_client/src/video.rs:305-343` — impl never returns Err (timeout/disconnect → `Ok(None)`, EOS flag); decode errors are logged inside `drain` (:161, :184) and never surface. Keeps ffmpeg-next (decoding, :23-26).
- `vnc_client/src/lib.rs:308`, `spice_client/src/provider.rs:224`, `rdp_client/src/lib.rs:153` — always `Ok(None)`; each has one `use ffmpeg_next as ffmpeg;` (:33, :17, :28) used only by the signature.
- `cli_interface/src/incus_feed.rs:290` — delegates to `Box<dyn Screen>` (`Screen: VideoCaptureProvider`, :118; only impl is SpiceProvider); `network_feed.rs:523` `IdleProvider` always `Ok(None)`; test impls `incus_feed.rs:439`, `loop_tests.rs:76` (uses `ffmpeg_next::Error` directly at :77). No ffmpeg in any tests/ dir, dev-dependency, bench or example of the four crates (checked).
- `cli_interface/src/capture_loop.rs:1156-1318` — the end consumer: `Ok(NoFrameYet)` → debug! + retry, not counted; `Ok(EndOfStream)` → exit or session-ended warn; `Err(e)` (:1305-1318) → `errors += 1`, `error!("CaptureThread ERROR (#{}): {}", current.errors, e)`, over 10 → `warn!("Too many consecutive errors, stopping capture thread")` + break, else sleep 100 ms. Only the Display text is seen.
- e2e tests panic with the text: `spice_e2e_tests.rs:56`, `vnc_e2e_tests.rs:527`, `incus_e2e_tests.rs:196`. `core_pipeline/tests/integration_test.rs:28,31` print `{:?}` — but of `new_ffmpeg` constructor errors, which stay `ffmpeg::Error`.
- Item B: `gamestream_client/src/input.rs` — `contain_fit` (:150-164, private, used only by the two functions), `video_draw_rect` (:166-190), `map_to_video_rect` (:189-216), tests (:315-417, 8 fns). Users: `windowing/src/forward_flow.rs:7,209`, `windowing/src/window.rs:9,3118`. Nowhere else (checked src, tests, docs). `windowing/src/gamestream_sink.rs:4-5` comment claims gamestream_client owns the letterbox mapping — goes stale. windowing already depends on gamestream_client (Cargo.toml:23) and keeps it for other input fns (:31-36).
- `scripts/check-source-kinds.sh` — scans cli_interface/windowing/device_manager/pouncelot-config for `SourceKind::` and source-crate paths. The new core_pipeline file is out of scope; after item B `window.rs` and `forward_flow.rs` use no source crate, so their entries can go (T6).

### Error differences

| place file:line | which error | what happens | test that covers it (or none) |
|---|---|---|---|
| core_pipeline/src/v4l2_capture.rs:2162 | `Error::Unknown` — DQBUF ioctl fail | `Err(String)` → capture_loop counts, logs | T1 (from the trait on; the V4L2 part needs a real card) |
| core_pipeline/src/v4l2_capture.rs:2197,2312,2333,2338 | `Error::InvalidData` — MJPEG decoder missing, retry dqbuf fail, retries exhausted, unknown format | same path | T1, as above |
| core_pipeline/src/v4l2_capture.rs:2659,2688,2699 | `Error::InvalidData` — NV12 buffer too small, zero-length planes | same path | T1, as above |
| core_pipeline/src/lib.rs:205 | decoder `Eof` inside `FfmpegProvider` | `continue`; never leaves the impl | none directly; :1303 covers the EOF outcome |
| cli_interface/src/capture_loop.rs:1305-1318 | any `Err(String)` | count, `error!` log, >10 in a row → warn + stop, 100 ms sleep | T1 |
| core_pipeline/src/benchmark.rs:308-313 | any `Err(String)` | `BenchmarkError::Capture` with the text | none |
| gamestream_client/src/video.rs:180-186 | decoder `Other{EAGAIN}`/`Eof`/other in `drain` | break, request IDR; never surfaces through the trait | video.rs:397,440,527,546 |
| (covered outcomes) | `Ok(None)` → NoFrameYet; end_of_stream → EndOfStream | retry / stop | lib.rs:1231,1251,1281,1303; mock_capture.rs:195 |

No code matches a variant or searches the text — the differences above differ in text only, never in behaviour.

### Text seen today

| level | exact text | place |
|---|---|---|
| error! | `V4L2 dequeue error: {}` (dqbuf's String) | v4l2_capture.rs:2161 |
| error! | `V4L2 dequeue error (fast path): {}` | v4l2_capture.rs:2357 |
| error! | `CaptureThread ERROR (#{}): {}` | capture_loop.rs:1307 |
| warn! | `Too many consecutive errors, stopping capture thread` | capture_loop.rs:1309 |
| warn! | `Feed {}: session ended ({}) — {}` | capture_loop.rs:1276 |
| info! | `Capture thread: end of stream after {} captures ({} sent), exiting` | capture_loop.rs:1299 |
| debug! | `Capture thread: no frame available (no signal?), retrying ({} captures, {} sent)` | capture_loop.rs:1247 |
| debug! | `No frame available (no signal?), will retry` | lib.rs:850 |
| debug! | `Capture source exhausted (end of stream) — stopping` | lib.rs:847 |
| error! | `GameStreamProvider: send_packet failed: {e}` / `decode error: {e}` (internal) | video.rs:161,184 |

**What `{}` at capture_loop.rs:1307 prints today: nothing, for FFmpeg's own errors.** `ffmpeg::Error` prints its codes (`Unknown`, `InvalidData`, `Eof`, ...) from a table that only `ffmpeg_next::init()` fills (its `util/error.rs`, `STRINGS`). Pouncelot never calls that: `init_ffmpeg()` (lib.rs:12) only registers devices; one integration test does. So the line reads `CaptureThread ERROR (#1): ` with an empty end, and the useful text is in the `error!` line before it. Only `Other { errno }` has text (`strerror`). This stays as it is here; better text is a behaviour change and goes to `_bmad-output/initiative-kvm-extension/deferred-work.md`.

## Design Notes

No code acts on a variant, so no named variants. The FFmpeg error is kept inside, private, so nothing is lost and the clients see no FFmpeg type:

```rust
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CaptureError(ffmpeg::Error);
```

- `Display` and `Debug` call the inner error's own `fmt`, at print time. Never copy the text when the error is made, and never write the texts by hand: both would change the log.
- `impl std::error::Error` (default `source`), `From<ffmpeg::Error>` for `?`. The type is `Copy`; making one allocates nothing.
- "No frame yet" is `Ok(None)` and end of stream is `is_end_of_stream()`: neither is an error, today or after.
- Rejected: a public `Ffmpeg(ffmpeg::Error)` variant (shows FFmpeg in the API again); own `Unknown`/`InvalidData` variants (nobody reads them, and `Other { errno }` would lose its text).
- A source cannot make a `CaptureError` without FFmpeg. None does today. The first one that must can turn the struct into an enum without touching the others.

## Tasks & Acceptance

One commit per bullet, in this order. Record the baseline test count first.

- [x] T1 commit, tests before the change (~90 lines):
  - `core_pipeline/src/lib.rs` tests: a provider whose `next_frame` gives a scripted `Err`. For `Unknown`, `InvalidData`, `Eof` and `Other { errno: EAGAIN }`, `capture_and_split_planes` returns `Err(text)` with `text == error.to_string()`: never `NoFrameYet`, never `EndOfStream`, also when `is_end_of_stream()` is true. Compare with `to_string()`, never with a fixed text (see "Text seen today"). The provider makes its error with `.into()` or a plain value, so that only its signature changes in T3.
  - `cli_interface/src/loop_tests.rs`: new `Video::Broken` with a counter. While it is set, `next_frame_rgba` gives `RgbaOutcome::Failed("scripted")`: the same `Err` arm of the loop, without an FFmpeg type (this crate loses FFmpeg in T4). Two tests: ten errors, then a picture, then ten errors, then a picture: the loop still runs and never opened the source again; eleven errors in a row: the capture thread ends.
- [x] T2 commit: new `core_pipeline/src/capture_error.rs` (~35 lines) + `mod` and `pub use` in lib.rs + inline test: for the four errors above `Display` and `Debug` equal those of the FFmpeg error, and `?` turns one into the other (~20 lines).
- [x] T3 commit: trait change — lib.rs:53 signature; `FfmpegProvider` (:193-215, `Err(e.into())` at :206; `Eof => continue` stays); `VideoCapture::next_frame` (:536); v4l2 impl (:2147) converting its 8 Err sites with `.into()` and the helper call sites (:2192-2194); the four clients' signatures (vnc lib.rs:309, spice provider.rs:225, rdp lib.rs:154, incus_feed.rs:291,440, network_feed.rs:524, loop_tests.rs:77) deleting their now-unused `use ffmpeg_next as ffmpeg;` lines; gamestream video.rs:306; core_pipeline test impls (lib.rs:1102,1208,1270; mock_capture.rs:166). Helpers at v4l2 :2398,:2533,:2646,:2743,:2797 keep `ffmpeg::Error`; convert at the trait boundary. ~35 lines across 11 files.
- [x] T4 commit: remove `ffmpeg-next = "9.1"` from vnc_client/Cargo.toml:42, spice_client/Cargo.toml:32, rdp_client/Cargo.toml:38, cli_interface/Cargo.toml:47, and the stale comments naming the reason (~10 lines). gamestream_client keeps both ffmpeg deps.
- [x] T5 commit (item B, pure move): new `windowing/src/video_rect.rs` with `contain_fit`, `video_draw_rect`, `map_to_video_rect` and their 8 tests cut verbatim from `gamestream_client/src/input.rs` (:150-216, :315-417); `mod video_rect;` in windowing/src/lib.rs; imports at forward_flow.rs:7 and window.rs:9 point at `crate::video_rect`; delete the moved code from input.rs. ~170 lines moved, bodies, comments and tests unchanged.
- [x] T6 commit, after the move (~6 lines): the module doc of input.rs (:11) and the comment in gamestream_sink.rs (:4-5) no longer name the moved functions; take `window` and `forward_flow` off the second list in `scripts/check-source-kinds.sh`, as they use no source crate any more. Then a commit that ticks 7.4 and 7.5 in the initiative file and adds the deferred item.

**Acceptance Criteria:**
- WHEN a capture error occurs, every log line is byte-identical to 0987726 (the new type prints what the FFmpeg error prints).
- WHEN a provider has no frame, `Ok(None)` still maps to NoFrameYet and the >10 error budget is unchanged.
- WHEN vnc_client, spice_client, rdp_client or cli_interface is built, no ffmpeg-next is compiled from their Cargo.toml.
- WHEN item B lands, the two functions exist only in windowing, all 8 moved tests pass in the new home, and `scripts/check-source-kinds.sh` passes.
- WHEN the work is done, `make native-check`, `make native-test`, `make ci-local`, `make check-windows`, `make check-macos` all pass and no test was deleted.

## Limit

The clients still get FFmpeg indirectly. The `Ok` payload of `next_frame` is `PoolBuffer` from pouncelot-types (src/frame.rs:100-126), which wraps an ffmpeg `Video` frame — any client calling `as_video()`/`from_video()` still names ffmpeg types, and pouncelot-types depends on ffmpeg-next (Cargo.toml:8). core_pipeline also exposes ffmpeg types through `VideoCapture`'s converter field and its `new_ffmpeg*`/`from_config` constructors, deliberately left alone here. Removing all of that would mean a format-agnostic frame type in pouncelot-types, touching every provider and the renderer — a much larger change. Not worth it now; candidate for a later item.

## How to build this

- Follow "Rules for every thread" and "Saving Opus usage" in the initiative file. Next step of `bmad-build`: `step-03-implement.md`.
- Qwen (`delegate_task`, provider `pi`, model `llama-swap/unsloth/Qwen4-35B-A3B-GGUF`, thinking `low`) builds, one task at a time, with exact places. Before every start check that it is free, in all threads and on its server; never cancel another thread's task. Tell it: no sudo, no installs, no push, no research, no whole-file reads. Check the diff and the tests after each task, then commit.
- The repository is public: no personal instructions, no computer names or addresses in plan, code or commit messages. Search the whole diff and all messages for them before asking for the push.
- Long output goes to a file; read the result line and the errors. `make ci-local` needs the image `pouncelot-build-public` on the owner's computer; the local `pouncelot-build` is old.
- At the end: BMad review of the whole branch by Gemini Helium (`antigravity`, `gemini-helium`) and Qwen (`medium`), asked above all about lost error differences. Check each finding in the code before acting.
- Report to the planning thread, starting with "T4:", only when stuck (or a task failed twice, the plan is wrong, a risky decision), when work and review are done and the OK is needed, and when merged (with the merge commit).
- Need the owner's own OK, asked for after the review: push, pull request, merge, windows on the desktop, capture card, real machine or VM. The planning thread's opinion is not permission.
- After the push: `gh workflow run build.yml -R antpk/pouncelot --ref refactor/source-errors -f only=macos`, as GitHub skips the Mac job on pull requests.

## Implementation Notes

- Tests: 2026 before, 2030 after (three of T1, one of T2), none deleted, 59 ignored as before.
- `make ci-local` ran with the image `pouncelot-build-public`.

## Plan Change Log

## Review Triage Log

Reviewers: Gemini Helium (high) and Qwen (medium), both on the whole branch. Both traced every error path and found no lost difference and no changed log text.

| finding | by | verdict | evidence, outcome |
|---|---|---|---|
| `gamestream_client/src/lib.rs:13` still names the letterbox helpers | both | low, patch | True. Comment fixed. |
| `test_capture_and_split_planes_error_keeps_its_text` compares empty texts for three of four errors | Helium | low, patch | True. The two tests now fill FFmpeg's table first, and one checks that no text is empty. |
| The title of the first test commit says "logged", but no test reads the log | Helium | low, patch | True. Title changed before the push. The log lines themselves are untouched in the diff. |
| `loop_tests.rs:589-590`: the wait for a new picture proves nothing | Qwen | false | Line 589 empties the queue while the loop sleeps 100 ms after the tenth error, so the wait needs a picture sent after the errors. |
| `capture_error.rs` has no newline at its end | Qwen | low, patch | True. Added. |

## Verification

**Commands:**
- `make native-check` -- expected: whole workspace compiles natively, no new warnings from the touched files
- `make native-test` -- expected: all tests pass single-threaded; T1/T2 tests pass
- `make ci-local` -- expected: clippy errors and all tests pass in the project image
- `make check-windows`, `make check-macos` -- expected: both link (v4l2 is Linux-only; the trait change touches shared crates)
- `scripts/check-source-kinds.sh` -- expected: passes
