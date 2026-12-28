---
title: 'T8c: a lost capture card comes back by itself'
type: feature
ticket: ''
created: '2026-12-28'
status: ready-for-dev
baseline_revision: '6bd1ef99e3c510ad259a260d4e83a1485afe0fcb'
route: full
route_source: auto
risk: medium
review: thorough
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context:
  - _bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md
  - _bmad-output/plan-t5e-lost-capture-card.md
  - AGENTS.md
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** Item 4.17. A lost capture card stays lost until the user chooses it again (T5e).

**Approach:** While the chosen card is lost, the device monitor's thread watches its path. When a new device node appears there, the capture thread opens the card again, a few times if needed, with a limit for a loose cable.

**Success signal:** a scripted card that is unplugged and plugged in gives pictures again without any command; after a switch to another source it never does.

## Boundaries & Constraints

**Always:** only the card that is still the chosen source comes back, decided in the capture thread just before opening. One message at a time, unchanged between tries. While the card is away nothing repeats except one look at its path on each monitor pass (2 s). Sound by T5e's rules (the card's own device, never a microphone). Numbers are named constants. INV-1 (no CH9329 configuration).

**Never:** a second polling loop; taking another copy's claim or retrying after "in use"; any key or button sent; changes to control (6.5), network sources, Windows or macOS; fixing the start-up sound gap.

## I/O & Edge-Case Matrix

| ID | Scenario | Expected |
|----|----------|----------|
| A | Card lost, path gone, later plugged in | Comes back after a short wait; message goes |
| B | Unplugged and plugged in again before the loss is noticed (the monitor may have seen nothing, or said "back" first) | Comes back: the node is not the one that was opened |
| C | Card stops working, same node stays | Stays lost; the user chooses it, as today |
| D | As C, then unplugged and plugged in | Comes back |
| E | Card missing at start-up, or chosen while missing, then plugged in | Comes back |
| F | Another source chosen while the card is away; card plugged in | Nothing happens |
| G | Switch or settings apply while a return is waiting | The command wins; the return is dropped |
| H | Node is there, first opens fail, a later one works | Comes back; message unchanged until then |
| I | All tries fail, node still there | "Can't open NAME: …" once; a new plug-in tries again |
| J | Node goes away again during the tries | Message unchanged; waits for the next plug-in |
| K | Another copy holds the card | "in use" message, no more tries, lock not taken |
| L | Third automatic return within a minute is lost again | Stays lost, "keeps disconnecting" message, not watched |
| M | After L: the user chooses the card, or the returns are older than a minute | Counting starts again |
| N | Apply with an empty list, or removing the card, while it is away | Not watched any more |
| O | Failed switch to a missing card while another source runs | Old source goes on; nothing watched; the old "then choose it again" line |

## Settled numbers and texts

- `CARD_RETURN_TRIES = 3`; `CARD_RETURN_DELAY = 1 s` before each try (the node appears before the card is ready).
- `CARD_RETURN_LIMIT = 3` automatic returns within `CARD_RETURN_WINDOW = 60 s`. Only returns that worked count. The sliding minute is also the "stable time".
- Path gone: "NAME is not connected — plug it in and it comes back by itself"
- Stopped, path there: "NAME stopped working — plug it in again, or choose it again"
- Limit: "NAME keeps disconnecting — check its cable, then choose it again"
- Windows and macOS keep the old "not connected" text and never watch.

</frozen-after-approval>

## Design Notes

- **Why not the monitor's existing events:** its device list is built once at start (`build_registry`), so a card added or changed in the settings while running is never reported, and its events go by name to the window. So the monitor thread gets one more job instead: a `CardWatch`, one watched path.
- **`CardWatch`** (new `crates/device_manager/src/card_watch.rs`, cloneable, shared state behind one mutex): `watch(path, seen: Option<NodeId>)`, `clear()`, `take_returned() -> bool`, `check()`. `NodeId` = `(dev, ino)` of what the path points to (`NodeId::of(path)`, `None` when it is missing or not on unix). `check()` — called by the monitor thread on every pass — sets "returned" once when the node now exists and differs from `seen`; when the node is missing it remembers `None`. devtmpfs does not reuse inode numbers, so a new plug-in is always a new node: no timing is involved (B, C, D).
- **No events in flight:** the capture thread alone arms and clears the watch and only reads a flag, so nothing late can pull the user back.
- **Return in the idle state** of `spawn_capture_thread`: the flag starts a pending return (`next_try`, `tries`). Commands are drained first; any apply or in-range switch drops the return, clears the watch and the history. Just before opening, the command channel must be empty.
- `create_capture_for_feed` no longer clears the message itself; its two callers do. A return try therefore changes nothing on screen until it works. Its error says whether it was "in use".
- The `seen` node is read **before** the card is opened and kept with the open source; the lost path arms the watch with it. A failed start arms it only when the path is gone.
- Tests call `check()` themselves (a monitor pass) and pass a zero or a very long delay: no real waiting. The limit is a small type with `now` passed in.

## Code Map

- `crates/device_manager/src/monitor.rs` -- `DeviceMonitor::start` loop; add a `card_watch` field and `card_watch()`; `lib.rs` exports `CardWatch`, `NodeId`.
- `crates/cli_interface/src/feeds/capture_loop.rs` -- `Shared`, `Opened`, `create_capture_for_feed`, `switch_capture_for_feed`, `not_connected`, `lost_card_text`, `spawn_capture_thread` (idle state at the top of `'run`, startup open, lost path at the end).
- `crates/cli_interface/src/startup/capture_start.rs`, `main.rs` -- pass the monitor's watch in (the monitor starts first).
- `crates/cli_interface/src/tests/test_support.rs` (`TestLoop::start_with_card`), `tests/loop_tests.rs` (`cards` module: scripted card, `CardPath`; "plug in" must make a new node while the old inode is still in use).

## Tasks & Acceptance

**Execution:** one Qwen job each, tests first.
- [x] 1. `card_watch.rs`, `monitor.rs`, `lib.rs` -- `CardWatch` and `NodeId`, checked on each pass; unit tests.
- [x] 2. `capture_loop.rs`, `capture_start.rs`, `test_support.rs` -- preparation, no behaviour change: the setup value (watch, delay) into the loop, message clearing in the callers, "in use" told apart.
- [x] 3. `loop_tests.rs`, `capture_loop.rs` -- the return (A to K, N, O) and the two new texts.
- [ ] 4. `capture_loop.rs`, `loop_tests.rs` -- the limit (L, M).
- [ ] 5. Docs: tick 4.17, real-card list in 1.5, `deferred-work.md` if anything is left.

**Acceptance Criteria:**
- WHEN the chosen card gets a new device node while lost, the system shall open it without a command.
- WHILE the card is away, the system shall not log or redraw on its account.
- IF another source was chosen, THEN the system shall not open the card.

## Implementation Notes

- Explored and first drafted by Qwen (medium); the mechanism was replaced after checking it against the code.
- Task 3, check after the build: two additions were removed. The idle loop called `watch.check()` itself every 50 ms (a second poll; the tests for rows I and J now play the monitor instead). `switch_capture_for_feed` had an extra rejection for a missing path, added only because the scripted card opens any path (the row O test now makes that open fail).

## Plan Change Log

- 2026-12-28, building: the "comes back by itself" text is only for a card that is watched (the idle state). A rejected switch keeps the old "then choose it again" line, or it would promise a return that never happens (row O).

## Review Triage Log

## Verification

- The commands of `make ci-local`, `check-windows`, `check-macos`, `scripts/check-source-kinds.sh`; the new tests many times in a row.
