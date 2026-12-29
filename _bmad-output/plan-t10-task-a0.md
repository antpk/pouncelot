---
title: 'T10 task A0: gst_block.rs — the microphone elements leave the GStreamer registry'
type: task-plan
plan: _bmad-output/plan-t10-spice-sound.md
task: A0
created: '2026-12-29'
status: built
baseline_revision: '57a127d3777b0d958e8e44cc79ff6c3f47454078'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/plan-t10-spice-sound.md
  - AGENTS.md
warnings: []
deferred: []
---

# Task A0 — the GStreamer block (`gst_block.rs`)

Matrix rows G1 and G2 of `_bmad-output/plan-t10-spice-sound.md`, and points
1-4 of "What the spice-gtk 0.43 source says".

## Intent

spice-gtk can open the microphone by itself (found by reading, not
reproduced): when the guest agent offers volume sync, `channel-main.c`
calls `spice_audio_get` whatever `enable-audio` says, and that builds its
own GStreamer audio; to read the system volume it starts a recording
pipeline from `autoaudiosrc` (`spice-gstaudio.c`). No setting stops that
path, so the two elements `autoaudiosrc` and `autoaudiosink` are removed
from GStreamer's registry, in memory, before any session can start.
Without them the volume pipeline fails cleanly (point 3), and the display
channel already initialises GStreamer on every session (point 4), so no
registry-cache write is added.

## Files

- `crates/spice_client/src/gst_block.rs` (new) — `#[link(name = "gstreamer-1.0")]
  extern "C"` declarations (opaque pointers as `*mut c_void`),
  `remove_elements`, `pub(crate) block_spice_audio`, and the tests. No new
  crate, no build.rs: GStreamer is already linked through spice-gtk (checked:
  `pkg-config --print-requires spice-client-glib-2.0` lists gstreamer-1.0 in
  the build image; the Windows library lock carries gstreamer too;
  `Gst-1.0.gir` gives `gst_registry_lookup_feature`
  `transfer-ownership="full"`, so the caller unrefs what lookup returned).
- `crates/spice_client/src/lib.rs` — declare `mod gst_block;` (private,
  `#[allow(unsafe_code)]` like `surface`).
- `crates/spice_client/src/glib_thread.rs` — `thread_body`: call
  `block_spice_audio()` once, after the log handler is installed and before
  the handshake is sent, so no session can start before it. The thread runs
  once per process, so two sessions starting together both wait for it.

## Behaviour

- `remove_elements(names: &[&CStr]) -> bool`: `gst_init_check` with null
  argc/argv and a real error pointer; on failure one `log::warn!` line with
  the error text, `glib::ffi::g_error_free`, return false. Then per name:
  lookup; if not null, `gst_registry_remove_feature` and unref the returned
  reference. A missing name is not an error. Nothing panics, no environment
  variable is changed, the registry cache file is never written (never
  `gst_update_registry`).
- `block_spice_audio()` calls `remove_elements` with
  `[c"autoaudiosrc", c"autoaudiosink"]`.

## Tests (written first, seen failing)

Test-only externs `gst_element_factory_find` and `gst_element_factory_make`
(declared in the test module); no test ever starts a pipeline or changes an
element's state; `remove_elements(&[])` initialises GStreamer before any
`factory_find`.

- G1a: after init, remove `fakesink` — `factory_find` and `factory_make`
  give null for it, and `factory_make(c"queue")` is still not null (unref
  it). Both live in `coreelements`, which the build image has; if `queue`
  is missing, print the reason and return.
- G1b: `block_spice_audio()` — `factory_find` gives null for `autoaudiosrc`
  and `autoaudiosink` (neither is made before the call). For each of
  `jpegdec`, `vp8dec`, `avdec_h264`, `vp9dec`: if it could be found before
  the call, it can still be found after; if none exists, `eprintln!` why
  that part is skipped.
- G2: calling `block_spice_audio()` twice does not panic.

## Verification

**Commands** (run in the build image through the scratchpad `in-image.sh`
helper, repo at `/app`):

- `cargo test --locked -p spice_client --lib -- --test-threads=1` -- expected:
  every test passes (117 passed before the change, plus the new ones).
- `cargo clippy --locked -p spice_client --all-targets` -- expected: no new
  warnings in the changed code.

## Implementation Notes

- Linking checked before writing code: `pkg-config --print-requires
  spice-client-glib-2.0` in the build image lists gstreamer-1.0 (1.20.3),
  and `scripts/windows-libs.lock` carries gstreamer 1.28.10, so the
  `#[link(name = "gstreamer-1.0")]` declarations resolve everywhere the
  crate builds. No new crate, no build.rs.
- `gst_registry_lookup_feature` returns a reference the caller owns:
  `Gst-1.0.gir` (image) gives it `transfer-ownership="full"` (line 55442).
  A C probe compiled in the image confirmed the whole sequence: init with
  null argc/argv, lookup fakesink, remove, unref — fakesink gone,
  `queue` still found, no crash.
- Tests first: with the removal loop stubbed out (init only), one run gave
  `119 passed; 1 failed` — the G1a test failed exactly as intended; the
  three "never used" warnings for the registry externs disappeared with
  the final loop. Final run: `120 passed; 0 failed` (117 before + 3 new).
- Clippy `--all-targets`: no warning in `spice_client`; the warnings in
  the output belong to other crates' existing backlog (AGENTS.md).
- The build image's GStreamer carries only `coreelements` (no
  plugins-base/good), so in the test image `autoaudiosrc`/`autoaudiosink`
  and all four decoders are absent: G1b's null checks pass vacuously
  there and its decoder part prints why it skips; G1a carries the real
  removal proof. On a system with the plugins (a native build on a desktop)
  the decoder assertions are live. (The review later found that another
  test removed the elements first; G1b moved to `tests/gst_elements.rs`.)
- `thread_body` ignores the `bool` result on purpose: a GStreamer that
  cannot start is logged (one `log::warn!`) and the thread and the session
  go on — a sound fault never ends a session.

## Plan Change Log

## Review Triage Log

## Auto Run Result

Status: built

- Summary: `autoaudiosrc` and `autoaudiosink` are removed from GStreamer's
  registry, in memory, once per process on the spice-glib thread, after
  the log handler is installed and before the handshake — so no session
  can start before the block. spice-gtk's own volume-sync audio pipeline
  then fails cleanly without them (parent plan, points 1-4).
- Files changed:
  - `crates/spice_client/src/gst_block.rs` (new) — the extern
    declarations, `remove_elements`, `pub(crate) block_spice_audio`,
    tests for G1 and G2.
  - `crates/spice_client/src/lib.rs` — private `mod gst_block` with
    `#[allow(unsafe_code)]`; the `surface` comment updated.
  - `crates/spice_client/src/glib_thread.rs` — `thread_body` calls
    `block_spice_audio()` before the handshake.
- Review: none, no lenses launched (pinned by the invocation).
- Verification: in the build image, `cargo test --locked -p spice_client
  --lib -- --test-threads=1` → 120 passed, 0 failed (red run first:
  119/1 with the stub); `cargo clippy --locked -p spice_client
  --all-targets` → exit 0, no warning in `spice_client`.
- Residual risks: the decoder part of G1b cannot prove itself in the
  build image (no decoder installed; the test prints why it skips).
  `check-windows`/`check-macos` not run here — the change adds no new
  dependency and gstreamer is in both library sets; the owner's
  verification run covers them.