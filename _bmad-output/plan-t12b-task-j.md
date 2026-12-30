---
title: 'T12b task J: "Connecting…" after the reconnect countdown (item 6.7)'
type: bugfix
ticket: ''
created: '2026-12-29'
status: in-progress
baseline_revision: '3ee396554adc9d84e193549976ea55b18c463d60'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: none
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  files:
    - AGENTS.md
    - _bmad-output/plan-t12b-auto-control.md
  patterns:
    - "capture_loop.rs owns every published NetworkFeedStatus during reconnect: the countdown loop publishes Reconnecting{attempt, retry_in_secs}, then open_session, then the attempt result"
    - "loop_tests.rs drives the loop with a scripted Fake driver; shown() dedups consecutive statuses, so each attempt now adds a Connecting between the countdown and the result"
  gotchas:
    - "open_session must stay untouched: the first open already gets Connecting from create_capture_for_feed, and the app-switch path publishes it itself; publishing inside open_session would double it and break exact-status tests"
    - "the window's lost-connection rule keys on network_streaming == Some(Streaming); Connecting must keep mapping to Some(false) exactly like Reconnecting"
---

<intent-contract>

## Intent

**Problem:** After the reconnect countdown, `reconnect` in `crates/cli_interface/src/feeds/capture_loop.rs` calls `open_session` without publishing anything, so "Reconnecting in 1s" stays on screen for the whole attempt — matrix row 6.7 asks for "Connecting…" the moment the attempt starts.

**Approach:** Publish `NetworkFeedStatus::Connecting` (plain, no attempt number) before every `open_session` call in `reconnect`, verify no driver republishes a stale countdown or hides a clear message, and prove the window's 5 s lost-connection rule treats `Connecting` like `Reconnecting` (it already does — a test now pins it).

</intent-contract>

## Implementation Notes

Per-driver check of what is published during and after an attempt (item 6.7 rule):

- **rdp** (`rdp_feed.rs`): `open()` publishes nothing itself; untrusted certificate / missing user park with `Message{...}`; `RdpProvider::connect` is non-blocking. Result status comes only from the attempt (loop publishes it). No own retry path. ✓
- **vnc** (`vnc_feed.rs`): `open()` publishes nothing; password/keyring failures park with `MissingPassword`/`StoreFailed`; connect non-blocking. No own retry path. ✓
- **spice** (`spice_feed.rs`): `connect_with_sound` non-blocking, publishes nothing in `open()`; `on_idle()` publishes the waiting status (`VmStopped`, …) and `Connecting` only when the console is still opening — never a countdown. ✓
- **incus** (`incus_feed.rs` `Opener::run` background thread, `incus_wait.rs`): its own wait loop republishes `VmStopped` (2 s), `VmPaused` (2 s), `ConsoleInUse` (10 s) while waiting for the VM/console; it never publishes a `Reconnecting` countdown, and the loop counts it as one open attempt (`live_on_open`). ✓
- **gamestream** (`gamestream_feed.rs`): full handshake in `open()` on the capture thread; publishes nothing there; only a missing pairing parks (`NotPaired`). On end, `end.status` is `None` — the loop's own countdown takes over. ✓

Capture cards: `reconnect` runs only for sources with a driver (`if let Some(driver) = &mut current.source.driver`); cards have `driver: None`, so they never reach the countdown nor the new publish. A lost card shows its capture-problem line ("comes back by itself"), which stays the card's message. Nothing to change.

Nothing may bring the countdown back during an attempt: the only publisher of `Reconnecting` is the countdown loop itself, and it exits before the attempt. A clear message (`Wrong password`, certificate, parked states) is published by the attempt result after the new `Connecting`, so it replaces "Connecting…" on screen — order is countdown → Connecting → result.

Window rule: `set_network_status` maps `network_streaming = status == Streaming`; `Connecting` → `Some(false)`, same as `Reconnecting`; `source_connected()` is false for both, so `lose_control`/`poll_control_connection` and the 5 s `kvm_lost_timeout_seconds` (default 5.0) behave identically. No code change; test added.

## Plan Change Log

## Review Triage Log

## Verification

Commands (in the build container, single-threaded, long output to a file):

- `cargo test -p cli_interface -- --test-threads=1` -- 221 passed, 0 failed (12 ignored);
  includes the new `reconnect_shows_connecting_while_the_attempt_runs` and the updated
  reconnect sequences (`shown()` no longer collapses the two waits, since a `Connecting`
  now sits between them).
- `cargo test -p windowing --lib -- --test-threads=1` -- 992 passed, 0 failed;
  includes the new `connecting_is_treated_like_reconnecting_when_the_source_is_lost`.
- `cargo check --all --all-targets` -- no new warnings; the remaining ones are
  pre-existing (gamestream_client `host.rs`, core_pipeline `lib.rs`/`frame_converter.rs`).