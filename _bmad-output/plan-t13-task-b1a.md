---
title: 'T13 B1a: exclusive local socket pairs for Windows'
type: feature
ticket: '6.3 (epic-windows-app tickets 5 and 6)'
created: '2026-12-29'
status: built
baseline_revision: '16055f7'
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

**Problem:** The Windows Incus bridge (task B3) needs pairs of connected local TCP sockets that no other program on the computer can get into. Nothing like this exists in `incus_client` yet.

**Approach:** One new Windows-only module, `crates/incus_client/src/socket_pair.rs`, that binds two dual-stack IPv6 sockets exclusively (`SO_EXCLUSIVEADDRUSE`, never listening), lets them call each other on 127.0.0.1 (TCP simultaneous open), then verifies each is connected to the other and exchanges 16 random bytes each way from `ring`. `make_pairs(count, limit)` retries failed pairs with a 5 ms sleep until one shared deadline. This is task B1a of T13 part 2; the bridge uses it from task B3, so the module is `#[cfg(windows)]` with `#[allow(dead_code)]` for now.

</intent-contract>

## Implementation Notes

<!-- Agent-owned. Append-only during implementation. -->

Oneshot route: the invocation carries the full behaviour spec, the file list and the test cases, so this section starts with the working notes instead of an explanation of the route.

- Behaviour spec (binding): `bind_exclusive()` = socket2 IPv6 stream socket, `set_only_v6(false)`, then `SO_EXCLUSIVEADDRUSE`, then bind `[::]:0`, in that order; never listens; an `SO_EXCLUSIVEADDRUSE` failure is returned, never ignored. `call_each_other(a, b, deadline)`: both non-blocking, each connects to the other's port at `::ffff:127.0.0.1`, `WouldBlock` is normal, then `WSAPoll` for both, each wait at most the time left and at most 700 ms; errors and hang-ups are errors. `check(a, b, limit)`: peer/local port cross-check at the mapped loopback address first (`PermissionDenied` before anything is sent), then 16 random bytes each way from `ring::rand::SystemRandom` compared at the far end (mismatch = `PermissionDenied`); `limit` covers the WHOLE check — before every read set the read timeout to the time left (never zero), `TimedOut` when none is left; at the end blocking mode, no read timeout, `TCP_NODELAY` on both. `make_pairs` calls `check` with `min(300 ms, time left)`; one deadline for all pairs; a failed pair is dropped and retried with a 5 ms sleep until the deadline, then the last error is returned and all pairs made so far are dropped.
- `unsafe` only in two small functions (`setsockopt(SO_EXCLUSIVEADDRUSE)` and `WSAPoll`), each with a `// SAFETY:` comment. No raw-handle conversions; socket2 gives `std::net::TcpStream` via `.into()`. The S6 test may use `GetHandleInformation` (needs the `Win32_Foundation` feature) as its one unsafe.
- No `.unwrap()`/`.expect()`/`panic!`/panicking indexing outside tests, no `println!`, no logging of ports, addresses or random bytes.
- Tests S1, S3 (wrong partner, silent partner, slow partner), S4, S6; the random-number part of `check` is its own function taking two streams and a limit so tests can hand it streams whose far ends belong to the test. No test may depend on lucky timing.
- Learning reference (not to copy): the throwaway `pair.rs` in the thread scratchpad — `exclusive`, `tcp_dual`, `mapped`, `sim_pair`, `sim_once`, `wait_writable`, `nonce`, `finish`.
- Windows tests cannot run on this Linux computer; they are run on Windows afterwards by the thread (`scripts/test-windows.sh`). The Linux check only builds for Windows.

Differences from the spec, and why:

- `check` finishes with std's `TcpStream::set_nodelay`, not socket2's `set_tcp_nodelay` (the streams are already `TcpStream` by then; converting back to `socket2::Socket` would need a raw-handle conversion, which the rules forbid).
- Tests use `match` with `panic!` instead of `expect`/`unwrap_err` on `Result<SocketPair, _>`, so `SocketPair` does not need `Debug`; a derived `Debug` would print socket addresses, and the spec forbids logging addresses.
- `make_pairs` returns early for `count == 0` (not in the spec; without the guard the loop would run to the deadline trying to make "no" pairs).
- Added one test beyond S1/S3/S4/S6: `exchange_numbers_succeeds_on_a_real_pair`, the happy path of the split-out random-number function (the spec's tests only cover its failure paths).
- `wait_writable` and `poll_writable` also read `SO_ERROR` (`socket2::Socket::take_error`) after a wait, so a connect that ended in a reset is an error even when `WSAPoll` reports no `POLLERR`/`POLLHUP`; the fallback when `SO_ERROR` is empty is `ConnectionReset`.
- `Win32_Foundation` went into a `[target.'cfg(windows)'.dev-dependencies]` section, because only the S6 test needs it.

## Plan Change Log

## Review Triage Log

Review: none (pinned by the invocation); no lenses launched, no findings.

## Auto Run Result

Status: built

Summary: new Windows-only module `socket_pair` making pairs of exclusively bound local TCP sockets that call each other and verify each other with random numbers, with one shared deadline and retry; plus tests S1, S3, S4, S6.

Files changed:
- `crates/incus_client/src/socket_pair.rs` — the module: `make_pairs`, `bind_exclusive`, `call_each_other`, `check`, `exchange_numbers`; two small `unsafe` functions (`setsockopt(SO_EXCLUSIVEADDRUSE)`, `WSAPoll`), each with a SAFETY comment.
- `crates/incus_client/src/socket_pair_tests.rs` — tests S1, S3 (wrong/silent/slow partner), S4, S6 and the happy path of `exchange_numbers`.
- `crates/incus_client/src/lib.rs` — `#[cfg(windows)] #[allow(dead_code)] mod socket_pair;` with a note that the bridge takes it in task B3.
- `crates/incus_client/Cargo.toml` — `windows-sys` (WinSock) and `ring` for Windows; `Win32_Foundation` as a Windows dev-dependency for S6.
- `Cargo.lock` — only the two `incus_client` dependency additions; no package version changed (`cargo update --workspace --offline`).
- `_bmad-output/plan-t13-task-b1a.md` — this plan.

Verification performed:
- `CARGO_TARGET_DIR=$PWD/target/windows CARGO_PROFILE_DEV_DEBUG=0 scripts/cargo-windows.sh test --locked -p incus_client --no-run` — finished without errors; no warnings from the new files (the only warnings are pre-existing ones in `tests/fake_incus/mod.rs` and `tests/console.rs`).
- `make native-check` — Linux workspace check passes with `ring` added.
- `git diff --stat` against the baseline shows only the files listed above.
- The Windows tests were NOT run: this computer is Linux. The thread runs them on a Windows computer with `scripts/test-windows.sh`.

Residual risks:
- The S6 assumption that std creates non-inheritable sockets on Windows has not been measured here; if it fails, the test will say so on the Windows run.
- Simultaneous open on Windows 10 was not measured (said in the parent plan); a failure would surface as the pair-creation error path.

## Verification

**Commands:**
- `CARGO_TARGET_DIR=$PWD/target/windows CARGO_PROFILE_DEV_DEBUG=0 scripts/cargo-windows.sh test --locked -p incus_client --no-run` -- expected: builds without errors and without warnings from the new files (Windows tests themselves run later on a Windows computer, not here)
- `git diff --stat` -- expected: only `crates/incus_client/src/socket_pair.rs`, `crates/incus_client/src/socket_pair_tests.rs`, `crates/incus_client/src/lib.rs`, `crates/incus_client/Cargo.toml`, `Cargo.lock`, and this plan file
- `cargo update --workspace --offline` after the Cargo.toml edit -- expected: no package version changes (`git diff Cargo.lock` shows only the `incus_client` dependency additions)
