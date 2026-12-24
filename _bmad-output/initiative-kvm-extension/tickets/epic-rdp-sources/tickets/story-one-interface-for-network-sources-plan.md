---
title: 'One interface for network sources'
type: refactor
ticket: 1
created: '2026-12-23'
status: in-review
baseline_revision: 'ad9114dbb642c1ecc970817493c2f9e30abb5138'
route: full
route_source: auto
risk: high
review: quick
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: [AGENTS.md, _bmad-output/initiative-kvm-extension/tickets/epic-rdp-sources/epic-rdp-sources.md, _bmad-output/initiative-kvm-extension/proposal-connection-source-plugins.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** E11-REQ-01, E11-REQ-02, INV-1, INV-2, INV-4, INV-5

**Problem:** GameStream runs through its own slot, start and reconnect code; VNC and SPICE share a second path with SPICE and Incus exceptions inside the capture loop. The window code asks "which kind is it?" in many places. A fourth network source would need edits in all of them.

**Approach:** One `SourceDriver` interface for every network source, one reconnect path in the capture loop, and one `SourceCaps` struct that says what a source can do. The user sees no change.

## Boundaries & Constraints

**Always:**
- INV-1 — logins, keyring reads and network calls stay on the capture thread or a driver's own thread.
- INV-2 — input goes through the registry slot and its generation, as now.
- INV-4 — config files, slot keys, status texts and reconnect timing stay the same for every existing source.
- INV-5 — the CH9329 serial path is not touched beyond reading `caps()` where the kind was read.
- Existing tests keep their assertions. Only calls to moved or renamed code may change in them.
- Each task leaves all tests passing and is its own commit.

**Never:**
- No RDP code or config (11.2), runtime plugins, or merging the per-kind retry rules into one rule.
- No kind check hidden behind a new name: a capability describes behaviour and has a caller.
- No other clean-up on the way: the later list in `deferred-work.md` stays for after RDP.
- No change inside `vnc_client`, `spice_client`, `incus_client` or `gamestream_client`.

## I/O & Edge-Case Matrix

| ID | Scenario | State | Expected | Error handling |
|----|----------|-------|----------|----------------|
| REQ-01 A | Open | GameStream | Streaming at once, backoff reset, app list published | fps of the idle picture stays the source's own |
| REQ-01 B | Open | VNC, SPICE, Incus | Connecting until the first picture, then Streaming once | missing password parks; broken store retries |
| REQ-01 C | Backoff | session running | VNC resets at each frame; SPICE and Incus after 10 s; Incus also when the server answers | — |
| REQ-01 D | Session ends | GameStream | straight to the Reconnecting countdown, no other status first | unpaired host parks |
| REQ-01 E | Session ends | VNC, SPICE, Incus | the end's status, then retry or park | 3 quick SPICE losses or 2 short Incus sessions park |
| REQ-01 F | Counts of E | auto-reconnect / user picks source again / edit | kept / cleared / cleared | — |
| REQ-01 G | Password saved | session dead / running | restarts at once / not interrupted, next login refusal becomes one retry | — |
| REQ-01 H | App picked | GameStream, also while retrying | old app cancelled, new one opened; after 3 failures the configured app | list stays shown |
| REQ-01 I | App pick queued | VNC or SPICE retrying | pick ignored, retries go on, feed not parked | — |
| INV-4 J | Switch to a card that is in use | network source running | old source keeps playing, reason shown | — |
| INV-4 K | Switch to a network source | GameStream running | GameStream stopped before the new source opens | — |
| INV-4 M | Top bar | GameStream with a pinned codec / any other source | codec shown / nothing | — |
| INV-2 L | Reconnect with a key held | VNC, SPICE | released first; old input never arrives | — |

</frozen-after-approval>

## Code Map

Line numbers are from before task 1.

- `pouncelot-config/src/lib.rs:229` `SourceKind`, `:418` `input_slot_key` -- stay; per-kind matching is allowed here.
- `cli_interface/src/main.rs` -- `:372` `create_capture_for_feed`, `:662` `try_start_gamestream`, `:773` `try_start_vnc`, `:850` `start_incus`, `:915` `try_start_spice`, `:1036` `try_start_driver`, `:1177` and `:1298` the two reconnect loops, `:1396` `switch_capture_for_feed`, `:1660-2620` capture thread. State to replace: `network_feed`, `driver_error`, `driver_session_live`, `spice_session`, `incus_sessions`, `incus_waiting`.
- `cli_interface/src/driver_feed.rs` -- `DriverFeedAction` and the error-to-action tables are reused; `DriverErrorHandle`, `is_driver_*`, `is_spice_feed`, `session_is_live` go.
- `cli_interface/src/{spice_session,incus_wait,incus_feed,network_feed}.rs` -- timelines, Incus provider and GameStream session, reused as they are.
- `cli_interface/src/{vnc_e2e,spice_e2e,incus_e2e}.rs` -- existing end-to-end tests. They call `create_capture_for_feed` with `DriverErrorHandle`, so their set-up changes.
- `windowing/src/kvm_manager.rs:427-700,942`, `live_apply.rs:128-160,288,510-606,693-740`, `feed_menu.rs:30,132-150`, `window.rs:1647`, `remote_sink.rs:59` -- kind checks to replace.
- Stay by kind (editors and labels): `source_editor.rs`, `settings_panel.rs`, `*_editor.rs`, `sources_list.rs`, `welcome.rs`; also `device_manager/src/config.rs:120-215` (config validation).

## Tasks & Acceptance

**Execution** (one at a time; estimates include tests):
- [x] 1. `cli_interface/src/capture_loop.rs` -- `main.rs:287-2709` moves there word for word, with the smallest `use` and visibility changes; checked with `git diff --color-moved` -- ~2,400 moved lines, 0 changed logic, by script
- [x] 2. `pouncelot-config/src/source_caps.rs` -- `SourceCaps`, `ConfigDevice::caps()`, and a table test for card, GameStream, VNC, SPICE, Incus -- 2 files, ~150 lines
- [x] 3. `windowing/src/live_apply.rs`, `capture_loop.rs` and `main.rs` (audio only), `device_manager/src/config.rs:213` -- ask `caps()` -- ~120
- [x] 4. `windowing/src/kvm_manager.rs`, `remote_sink.rs` -- `TargetKind::Slot { key, dialect }` replaces Vnc and Spice; `Protocol` becomes `InputDialect` -- ~200, mostly renames
- [x] 5. `windowing/src/feed_menu.rs`, `live_apply.rs`, `window.rs` -- `FeedKind` becomes card or network with an optional address and codec; endpoint identity and address come from the config crate -- ~200
- [x] 6. `windowing/src/network_status.rs`, `overlay.rs` -- one new status, `Message { text, tone, request }`, so a driver brings its own words; `tone` picks the existing colours, `request` is the centred text. Existing statuses stay -- ~120
- [x] 7. capture-loop tests -- pin rows A, D, F, I, J, K as far as today's code can be driven; list what cannot be -- ~200
- [x] 8. `cli_interface/src/source_driver.rs` -- the trait, `Session`, `OpenContext`, and a scripted fake driver for tests -- ~200
- [x] 9. `cli_interface/src/vnc_feed.rs` -- VNC as a `SourceDriver` with unit tests; not used by the loop yet -- ~180
- [x] 10. `cli_interface/src/spice_feed.rs` -- SPICE direct, the same way, owning its timeline -- ~200
- [x] 11. `cli_interface/src/spice_feed.rs`, `incus_feed.rs` -- the Incus route, waiting status and short sessions -- ~150
- [x] 12. `cli_interface/src/drivers.rs`, `capture_loop.rs` -- `driver_for(device)`; the loop runs VNC, SPICE and Incus through the trait and their old state goes -- ~300, alone, not for Qwen
- [x] 13. `cli_interface/src/network_feed.rs` -- GameStream as a `SourceDriver`: apps, stop, and the stream audio of `sync_network_audio` with its silent placeholder, also built without the `audio` feature -- ~200
- [x] 14. `cli_interface/src/capture_loop.rs` -- GameStream through the trait; the second start and reconnect path goes; the state left over becomes one struct -- ~250, alone, not for Qwen
- [x] 15. fake-driver tests of the capture loop for every row of the matrix not yet covered -- ~250, two tasks
- [x] 16. `scripts/check-source-kinds.sh`, run by `make ci-local` -- fails on `SourceKind::` or a driver crate's name outside the allowed files -- ~40

**Acceptance Criteria:**
- E11-REQ-01: WHEN any network source is opened, watched, ended or reconnected, the capture loop shall reach it only through `SourceDriver`.
- E11-REQ-02: The check of task 16 shall find no kind check outside config, editors, labels and `drivers.rs` with its per-kind feed files.
- INV-4: All tests that pass on the baseline shall pass, on Linux and with `make check-windows` and `make check-macos`.
- INV-4: WHEN the owner tries one source of each kind, it shall show a picture, take keyboard and mouse, and reconnect as in v0.1.0.

## Implementation Notes

Small differences from v0.1.0, accepted:

- A command already waiting when a session ends is handled first, so the first wait can be "attempt 1, 1 s" where it was "attempt 2, 2 s".
- "Connecting" shows before the old session is stopped, and the sound of a stream goes away as soon as its session ends.
- The end of a test video ends the capture thread for every kind of source (tests only).
- A source that keeps its name and address but changes its protocol keeps its last reachability until the next check. The same goes for Incus sources, which are never checked. Two tests of `feed_menu.rs` that said otherwise were changed.

## Plan Change Log

- 2026-12-23, before building: the owner asked for a look at the whole project's structure first. Gemini Helium and Qwen studied it separately, then a party session. Added: the capture loop moves out of `main.rs` first (1), drivers bring their own status words (6), codec and stream audio named (5, 13), how a certificate is trusted. Everything else found is on the later list.
- 2026-12-24: tasks 7-15 landed as one commit. The new loop replaces both old paths at once, so the steps in between would have been code that was never used. A second commit holds the fixes of its review.

## Review Triage Log

- 2026-12-24, the capture loop, Gemini Helium and Opus: no serious change of behaviour, deadlock or new panic. Fixed: the time of a picture was taken before the wait for it, and several tests were missing. Left: one guard that cannot be reached, the order of two statuses, small allocations.
- 2026-12-24, the whole story, Opus (quick lens): three low findings, all fixed: the check of task 16 passed when git itself failed, the codec name was still read from the GameStream block in `live_apply.rs`, and the changed tests were not listed here.


## Design Notes

```rust
/// One per selected source. Lives across its reconnects, so retry counts sit inside it;
/// choosing the source again makes a new one, which is what clears them.
trait SourceDriver {
    fn open(&mut self, ctx: &OpenContext) -> Result<Session, DriverFeedAction>;
    fn on_frame(&mut self, now: Instant) -> SessionNews;
    fn on_idle(&mut self, now: Instant) -> SessionNews;   // Settled, or a status to show
    fn ended(&mut self, now: Instant) -> SessionEnd;      // retry or park, with an optional status
    fn stop(&mut self) {}                                 // GameStream has one session per process
    fn cancel_app(&mut self) {}
    fn audio(&self) -> Option<StreamAudio> { None }
}
struct Session { video: Box<dyn VideoCaptureProvider>, fps: u32, live_on_open: bool, apps: Option<AppList> }
```

- `open` reads the device from `ctx` each time, because a settings change can replace the list under a running session.
- `SourceCaps`: `local_device` (claim, presence, own audio and colour settings, no reconnect), `app_list`, `saved_password`, `reopen_on_kvm_switch`, `input` (`Serial`, `GameStream`, `Slot(InputDialect)`). Dialects are `Keysyms` and `Scancodes`; RDP can use the second.
- The three GameStream-only hooks are kept on purpose: without them the loop would have to ask for the kind.
- The trait lives in `cli_interface`, not the driver crates, which know nothing of our config, passwords or statuses. A new kind is then its crate, its config block, its editor and label, one feed file and one line in `drivers.rs`.
- Checked against IronRDP 0.19.0 / client 0.3.0: opens asynchronously, gives whole pictures, takes scancodes.
- Trusting a certificate (E11-REQ-04) needs no hook either. It follows the missing-password path: the unknown certificate ends the attempt, `ended` parks with a `Message` that asks the user, the editor shows the fingerprint and saves it, and the existing `RetrySource` command starts the source again. No connection waits on a question.
- `reopen_on_kvm_switch` means "the session settles its input when it opens".

## Verification

**Commands:**
- `make native-check && make native-test` -- expected: no failures, test count not below the baseline
- `make check-windows && make check-macos` -- expected: both link
- `make ci-local` -- expected: passes, including the kind check
- SPICE and Incus tests against a local QEMU (`#[ignore]`d ones) -- expected: all pass

**Manual checks:**
- Owner: one source of each kind (card, GameStream, VNC, SPICE or Incus): picture, typing, mouse, pull the network and see it return; on GameStream also switch app and hear sound.
