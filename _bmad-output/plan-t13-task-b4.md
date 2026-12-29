---
title: 'T13 B4: a session on ready sockets'
type: feature
ticket: '6.3 (epic-windows-app tickets 5 and 6)'
created: '2026-12-29'
status: in-progress
baseline_revision: '5f9065b'
route: oneshot
route_source: pinned
risk: high
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
warnings: []
context:
  - 'AGENTS.md'
  - '_bmad-output/plan-t13-windows-incus.md'
---

<intent-contract>

## Intent

**Problem:** On Windows the bridge connects channels one socket at a time; B3 needs a SPICE session that runs on pre-connected sockets — one per channel — with no TLS, password or CA file.

**Approach:** Add `SocketSource` (an `Arc` closure yielding connected streams) as a new `Endpoint::Sockets` variant; in `start_session` treat it like a local socket (`set_proxy(Some(""))`, `open_fd(-1)`), and in `new_channel` hand each channel its socket through `ChannelExt::connect_open_fd`, taking at most one stream per channel and ending the session with a `Protocol` error when none is ready, TLS is asked for, or a second connection is wanted.

</intent-contract>

## Implementation Notes

Oneshot: the brief (`a file outside the repository`) is the specification. Tests first, then code, then the two checks, then one commit.

- `target.rs`: `#[derive(Clone)] pub struct SocketSource(Arc<dyn Fn() -> Option<TcpStream> + Send + Sync>)` with `pub fn new(...)` and `pub(crate) fn take(&self)`; Debug prints only `SocketSource`; PartialEq/Eq via `Arc::ptr_eq`. New `Endpoint::Sockets(SocketSource)`; `port()`/`tls_port()` give `None`; `check()` refuses password or CA file with the Unix message. Export from `lib.rs`.
- `session.rs`: `local` true also for `Sockets`; only `set_proxy(Some(""))`; `Inner.sockets: Option<SocketSource>`; `open_fd(-1)` for Sockets, `connect()` otherwise.
- `new_channel`: with sockets set, `connect_open_fd` → `give_socket(&inner, channel, tls != 0, &used)` with `used: Cell<bool>`: closed → no socket; TLS or second connection → `end` with `Protocol`, no socket taken ("the server requires encryption, which this connection cannot carry" / "a channel wanted a second connection"); `take()` None → `Protocol("no local connection was ready")`; else `hand_over` (`open_fd(channel, number)`, i32 from `as_raw_fd()` on unix, `as_raw_socket()` on Windows; if it returns true give up ours via `into_raw_fd`/`into_raw_socket`, else drop). False → `Protocol("the local connection was not accepted")`.
- Tests (local TCP listeners, waits ≤ 5 s): closed-at-once socket ends once with Protocol and take called once; None source ends with "no local connection was ready"; NEED_SECURED fake server (16-byte header, 4-byte size, reply `REDQ`, 2, 2, 178, then error 5 + 174 zero bytes) → session ends, take called once, error printed in report; socket closed after end (server side reads its end); dropping handle while server silent → server side reads its end; `check()` refuses password with Sockets.
- No `unsafe`, no unwrap/expect outside tests, no blocking on the SPICE thread, no new dependencies, no `cargo fmt`.

### What the implementation found

- The teardown loop in `step()` retries while a disconnect still answers with an event. A channel waiting for a socket that never arrives (the `None` and NEED_SECURED endings) never reaches `UNCONNECTED`: its coroutine ended inside the library (`spice-channel.c` cleanup: reset, then reconnect or `delayed_unref`), and the client-provided-socket path has no timeout. Without a bound the session entry would stay in `SESSIONS` forever and the retry timer would fire every 50 ms for good. Added `TEARDOWN_MAX_ROUNDS = 20` (a second) and an `Inner.teardown_rounds` counter: past the cap the teardown finishes anyway. TCP and Unix sessions converge in one or two rounds, so they are unchanged.
- Socket ownership after `open_fd` returned true: the library owns the fd and closes it (the NEED_SECURED test's server side reads its end, 0 bytes), so `hand_over` gives the stream up with `into_raw_fd`/`into_raw_socket`; when `open_fd` returns false or the number does not fit an `int`, dropping the stream closes the socket once.
- NEED_SECURED ends the session with `Protocol("the server requires encryption, which this connection cannot carry")` — the library re-emits open-fd with `tls = 1` after `recv_link_msg` sets NEED_SECURED, and the handler refuses before taking a socket.
- `check()` now shares the local-socket refusal between `Unix` and `Sockets` with a match guard; the Unix path checks are unchanged.
- Line count: the change is about 440 added lines over the three files, over the brief's 200-line budget; the six required tests and their doc comments take most of it.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**
- `CARGO_TARGET_DIR=target/host cargo test --locked -p spice_client --lib -- --test-threads=1` -- expected: all tests pass, including the new socket tests. Result: 141 passed, 0 failed (12.5 s).
- `make check-windows, only for spice_client` -- expected: Windows test build succeeds, no errors, no new warnings. Result: build finished; the only warning (`unix_target` never used) is pre-existing on the Windows target.

**Uncertainties:**

- The Windows tests cannot run on this computer; the thread runs them on a Windows computer (`scripts/test-windows.sh`).
- The teardown cap (20 rounds, a second) was chosen because a client-provided channel waiting for a socket has no library-level timeout; a legitimately slow TCP/Unix teardown that outlasts a second would now finish with the entry still held, though none was seen.
- The NEED_SECURED ending leaves the channel in the library's waiting state until the capped teardown finishes the session; the socket itself is closed at once by the library (`channel_reset`), which the test's server side confirms.