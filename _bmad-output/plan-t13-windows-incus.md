---
title: 'T13: Incus virtual machines from Windows'
type: feature
ticket: '6.3 (epic-windows-app tickets 5 and 6)'
created: '2026-12-29'
status: done
baseline_revision: '9264ed5'
route: full
route_source: pinned
risk: high
review: thorough
review_source: pinned
lenses_ran: [adversarial, edge-case-hunter, verification-gap]
followup_review_recommended: false
review_loop_iteration: 0
context:
  - '_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md'
  - '_bmad-output/initiative-windows-macos/initiative-windows-macos.md'
  - 'AGENTS.md'
---

Part 1 (the experiment, ticket 5) is done. **The owner approved part 2 (the bridge, ticket 6) on 2026-12-29**, built as recommended, with no listening socket as a second way. The owner checks the window on a Windows desktop before the merge.

## Intent

**Problem:** Incus gives each SPICE channel as a websocket over HTTPS; spice-gtk wants a socket. On Linux and macOS a private Unix socket carries it. On Windows there is only a stub.

**Hard requirement:** no other program on the computer, also of another user, may use the connection, not even between listen and connect. A foreign program gets no data; the real connection still works or fails with a clear message.

## Recommendation

**Two TCP sockets on the loopback interface that call each other. None of them ever listens.** Pouncelot keeps at most five SPICE channels, one of each kind. For each, **before SPICE starts** and on the thread that opens the console, it:

1. makes two dual-stack sockets, not inheritable by child programs, sets `SO_EXCLUSIVEADDRUSE`, and binds each to a free port on all addresses. Nobody can then bind these ports, over IPv4 or IPv6;
2. lets each call the other's port on 127.0.0.1 at the same time (TCP "simultaneous open");
3. checks on both sockets that each is connected to the other, then sends a new random number each way and compares it. Only a pair that passes is used;
4. when SPICE asks for a channel's socket (`open-fd` signal), hands it one ready end at once; the bridge's own thread opens the websocket and carries the other end, as on Linux. A second request for the same channel, or one for TLS, ends the session.

A failed pair is closed and made again, for at most 2 seconds for all five together. Then the console is closed again and the source shows a clear message, before any SPICE session exists. Nothing waits on the `spice-glib` thread. Pairs that are not needed are closed with the bridge.

**What keeps others out** is that the ports cannot be shared and nothing listens. The random number finds a wrong partner; alone it would not stop a program that sits in the middle and passes it on.

**Why not the ticket's first idea** (listen, connect, compare addresses): the experiment showed that comparing addresses proves nothing. See finding 3.

## What was measured

A Windows 11 VM (build 26200), 4 processors, over SSH; the fake Incus server ran inside the VM and passed the data to a small QEMU guest.

### Does plain SPICE work in the Windows build?

| Check | Result |
|---|---|
| Picture | yes, first picture after 0.2 s, colours right |
| Pointer, keys | yes, seen by the guest |
| Sound channel | yes, 48 kHz stereo arrives (data only, not played on a sound device) |
| Ending the source; ending the program | clean, exit code 0 (test program) |
| The real `pouncelot.exe` | connects to SPICE (main, display, cursor); **its window could not be tested** |

The window needs a desktop. Over SSH Windows has none, so making the drawing surface fails (`0x887A0022`) and wgpu ends the program. That says nothing about a normal start; it is open (see "Not tested"). No fault needed fixing for part 1.

### The four ways

| | Pair with a listening socket, checked | Same, Windows asks us about each caller first | Unix socket in a private folder | Two sockets that call each other |
|---|---|---|---|---|
| All 5 channels, picture, keys, pointer, sound | yes | yes | yes | yes |
| Time for one pair (middle / slowest 1%; runs of 2,000 or 4,000) | 0.46 / 0.64 ms | 0.46 / 0.65 ms | 0.82 / 1.7 ms | 0.48 / 0.5 to 20 ms |
| Speed | 1.5 GB/s | same sockets | 6.7 GB/s | 1.6 GB/s |
| Foreign programs that got a connection | about 12,500 | 0 | about 8,200 | **0** |
| Bytes they received | 0 | 0 | 0 | 0 |
| Pairs made during the flood | 16 of 16, but slow (0.56 s, up to 1.5 s) and only after a fix: at first the flood kept it busy for ever | 88 of 88, after the same fix | **2 of 100** ("queue was full") | **69 of 69** |
| Something to attack | a port, briefly | a port, briefly | a file, for programs of the same user | nothing |

The first three were stopped after this comparison; only the last was tested further. The flood: three programs that know our ports and connect as fast as they can, while we wait 40 ms on purpose between the steps. More speed than 1.6 GB/s has no use here.

### Findings

1. **spice-gtk can take a ready socket for each channel** (`spice_session_open_fd(-1)`, then the `open-fd` signal). Its own Unix path support is not built on Windows. There is no way to give it a stream that is not a socket.
2. **Windows really connects two sockets that call each other.** 4,000 of 4,000 pairs worked, in several runs. A pause on purpose between the two calls: 5 of 5 worked with 1 s, 5 of 5 with 1.8 s, 0 of 2 with 3 s (refused; normally the pause is microseconds).
3. **Same address and port is no proof.** Bound to 127.0.0.1 only, even with `SO_EXCLUSIVEADDRUSE`, another program could bind the same port on `0.0.0.0` or `[::]` and connect to our first socket *as if it were our second one*. The random number exposed it each time; the address check alone would have accepted it. This holds for a listening pair too.
4. **Bound on all addresses, IPv4 and IPv6 together, nothing works any more.** A second program tried 38 things at each of three moments (both bound, one calling, connected): connecting to us and binding our ports over 127.0.0.1, 127.0.0.2, 0.0.0.0, `[::1]`, `[::]` and mapped addresses, plain, with `SO_REUSEADDR` and with `SO_EXCLUSIVEADDRUSE`; then listening or connecting as one of us. None worked: 30 refused, 8 connection attempts got no answer. IPv4 alone was not enough: `[::]` still got through. Microsoft documents this rule: a dual-stack socket bound to all addresses reserves the port in both, and an exclusive one refuses every later bind ([Using SO_REUSEADDR and SO_EXCLUSIVEADDRUSE](https://learn.microsoft.com/en-us/windows/win32/winsock/using-so-reuseaddr-and-so-exclusiveaddruse)).
5. **A program in the middle** would need a second connection with the same two addresses and ports as ours while ours is alive. Windows refused that in every try. Together with the random number this closes the case.
6. **No leaks.** 300 quick sessions (ended at once, after some milliseconds, or after the first picture): all 75 that waited got their picture; handles 569 → 536, threads 17 → 16, no IPv4 or IPv6 socket of a pair left (the one that stays, before and after, is the fake server's own). In the pair test alone the handle count ends at 540 after 40 pairs and after 4,000, so it does not grow with use.
7. **Handing a socket over later leaks.** Making the pair on another thread while SPICE waits looked good, but every session that ended in between left a thread behind (25 → 346 after 300 sessions). Hence all pairs before the start.
8. **Windows Firewall:** it asks when a program listens. Ours does not. The number of firewall rules did not change. Whether a question appears on the desktop could not be seen over SSH.

## Windows 10 and 11

- The exclusive bind and the dual-stack rule are documented since Windows Vista, so Windows 10 should behave the same. Two sockets that call each other are part of TCP itself, but **no document says how Windows 10 handles it on loopback, and it was not tried there.**
- If it failed there, the source would show the clear message; nothing would be open to others.
- A Unix socket would need Windows 10 version 1803 or newer.

## Not tested

- Windows 10; Windows 11 on ARM; other builds.
- A foreign program of *another user*. The attackers ran as the same user, with administrator rights, which Windows gives at least as much.
- The window of `pouncelot.exe` on a desktop: start, end, and how it looks. Needs a desktop session.
- Callers from the network. Our ports are bound to all addresses, but nothing listens, so a call from outside should find nothing. This follows from TCP; it was not tried.
- Security programs that look into local connections (virus scanners, VPN filters).
- A system where an administrator has switched off repeated connection attempts (`MaxSynRetransmissions`).
- The server ending the console during a session. The existing bridge tests for this must run on Windows in part 2.

## Risks

1. **An unusual use of TCP.** A filter program could dislike it. Then: clear message, no picture. A listening pair as a second try is possible, but would bring back something to attack; not recommended without a real case.
2. **Administrators can always look in** (debugger, packet capture on loopback). True for every way, also on Linux.
3. **The socket's owner.** spice-gtk closes the socket it was given. If it answers "no", we close it, once. If the channel is already past connecting, it answers "yes" but does not take it (`spice-channel.c:2877`); one hand-over for each channel avoids that.
4. **spice-gtk may have a moment** between taking the number and using it where an end would lose the socket (`channel_reset` forgets it without closing). Found by reading; 400 quick sessions did not show it. The leak test stays.
5. **Linux and macOS** share the bridge's code. They keep their Unix socket; only the part that carries a connection is shared.

## How big is the bridge?

About 900 lines, more than half of them tests, in 7 tasks for Qwen. No package that Pouncelot does not already contain; `incus_client` itself gets `windows-sys` (Windows only) and `ring` in its `Cargo.toml`.

| Task | Files | Lines |
|---|---|---|
| B1 The pair: make, check, make again, one time limit for all | `incus_client/src/socket_pair.rs` (new), `Cargo.toml`; cases S1 to S6 | 200 |
| B2 The bridge's carrying part takes any stream; no change of behaviour | `incus_client/src/bridge.rs` | 100 |
| B3 Bridge on Windows: five ready pairs instead of a path; `wait_for_ends` too | `bridge.rs`; C2, C6 to C9 | 150 |
| B3b The existing bridge tests run on Windows | `incus_client/tests/bridge.rs`, `fake_incus` | 150 |
| B4 SPICE takes ready sockets, one for each channel, closes what is refused | `spice_client` `target.rs`, `session.rs` | 150 |
| B5 The feed uses it; message when no pair can be made (`ApiError::LocalSocket`, which tries again; not `Unsupported`, which stops) | `incus_feed.rs`, `spice_feed.rs`; C1, C3 | 100 |
| B6 Settings page, README table, `docs/configuration.md` | | 50 |

The pair's code needs a few direct Windows calls (`unsafe`): one file, reviewed by the thread itself.

## Cases for part 2

| ID | Input | Expected |
|---|---|---|
| S1 | Pair, nobody else there | Both ends connected to each other; random numbers match |
| S2 | A foreign program binds, listens or connects at any step | Refused by Windows; it gets no connection; our pair works |
| S3 | The first socket is connected to somebody else | Random number check fails; both closed; made again |
| S4 | Not all pairs within 2 s | The server is not asked; no SPICE session; clear message; normal retry |
| S5 | During everything | None of our sockets is ever in the state "listening" |
| S6 | Child programs | Do not inherit either end |
| C1 | All channels | Each its own pair and its own websocket; picture, pointer, keys, sound |
| C2 | Server refuses a channel, or ends the console | As on Linux (O7, O10) |
| C3 | Source ended while channels open; 100 times | No socket, handle or thread left; last keys released as on Linux (O8) |
| C4 | spice-gtk refuses the socket; the number does not fit its `int` | We close it, once; the session ends |
| C5 | A second `open-fd` for a channel, or one for TLS | No socket; the session ends with a message |
| C6 | The websocket of one channel cannot be opened | Our end closes, SPICE sees the loss; `Bridge::error()` keeps the first error (O10) |
| C7 | Sound or input not wanted | Its pair is closed with the bridge |
| C8 | The source ends while SPICE is just asking for a channel | No socket after the end began; nothing left over |
| C9 | SPICE asks after the server ended the console | No socket; `Bridge::error()` stays empty (O7) |
| L1 | Linux, macOS | Same socket path, same tests, unchanged |

## Decisions for part 2

- **One file for the `unsafe` Windows calls:** `incus_client/src/socket_pair.rs`, `#[cfg(windows)]`. Only two are needed: `setsockopt(SO_EXCLUSIVEADDRUSE)` and `WSAPoll`. Each says why it is sound. Everything else through `socket2` and `std`, whose sockets close themselves once on every early return.
- **Shape:** `make_pairs(count, limit) -> io::Result<Vec<SocketPair>>`, `SocketPair { ours, theirs }`, both `std::net::TcpStream`, blocking mode, `TCP_NODELAY`. One deadline for all pairs. Inside: `bind_exclusive()`, `call_each_other()`, `check()`.
- **The check:** `peer_addr` on both ends, then 16 random bytes from `ring::rand::SystemRandom` each way. Its own limit: 300 ms for the whole check, not for each read, so a partner that is silent or sends one byte at a time cannot hold it up.
- **Message when no pairs can be made (S4):** chosen in B5; plain language, says that Pouncelot tries again.
- **Tests:** the pair's tests are Windows only and run in a Windows 11 VM with `scripts/test-windows.sh`. GitHub runs the Linux tests and only builds for Windows; the final report lists which is which.
- **The foreign-program test** has a control: the same second program against a socket bound to 127.0.0.1 only must succeed in binding the port. Otherwise the test proves nothing. It binds and connects, and never listens, so that Windows Firewall has nothing to ask.
- **Order:** B1a pair and check (S1, S3, S4, S6), B1b foreign program (S2, S5), B2, B3, B3b, B4, B5, B6.

## B3: the bridge on Windows

- **Pairs first, then the console.** `open_console` makes the five pairs before it asks the server for anything. If that fails, the server has not been asked and nothing has to be closed: `ApiError::LocalSocket`.
- **`ChannelSockets`** (Windows only, `Clone`): what the SPICE driver gets instead of a path. `take() -> Option<TcpStream>` returns one ready end and starts carrying the other with the shared `spawn_channel`. Inside: `Arc<Mutex<Option<Ready>>>`; `Ready` holds the unused pairs and what `spawn_channel` needs (runtime handle, console, error, stage, running, chan_done).
- **`take()` gives nothing** when the pairs are used up, when `Bridge` has been dropped (`Ready` is gone), or when the stage is no longer `Run` (C8, C9). It never waits: the pairs are ready and the websocket is opened by the bridge's thread.
- **No gap at the end:** `take()` counts the channel up (`spawn_channel` does it) while it holds the lock. `Drop` first takes `Ready` out under the same lock, then moves the stage to `Finish`. So the end thread sees every channel, and Windows needs no `accept_done` (it stays `None`).
- **No circle:** `Ready` holds a runtime `Handle`, not the runtime; a forgotten `ChannelSockets` keeps nothing alive after the drop.
- **Unix:** `socket_path`, the folder and the accept loop stay `#[cfg(unix)]`, unchanged. The stub for other systems goes; `Bridge` exists on unix and on Windows.

## Log

- **B1a** Qwen (`plan-t13-task-b1a.md`), 817fb76. The thread's own reading found two faults that the tests had missed: the 300 ms counted for each read, and the check ran on non-blocking sockets, hidden by the second try. Tests first, then fixed.
- **B1b, B2** by the thread itself while Qwen was in use elsewhere. B1b has the control described above; it runs in a Windows 11 VM only.
- 2026-12-29: B1 to B3b done. The VM test found that `take()` started the channel outside the runtime (a panic), and my reading that the drop did not take the unused sockets out; both fixed, the second with a test that failed first (141 handles before, 238 after).
- 2026-12-29: The Incus client keeps its settings elsewhere since commit f843eaf2ae (2026-06-25, in 7.0.1 and later): `%AppData%\incus` on Windows, `~/Library/Application Support/incus` on macOS. Pouncelot looked only in `.config/incus`. Rule now: `INCUS_CONF`, else the new folder, else the old one when only that one holds a `config.yml`. The planning thread agreed to the same rule for macOS; Linux stays. Everything comes from the one folder and is only read.
- 2026-12-29: B4 by Qwen (`plan-t13-task-b4.md`), written for every system, so its tests also run on Linux. Qwen found that a channel without a socket keeps the teardown going for ever, and limited every teardown to one second. That would have changed TCP and Unix sessions too; now only a channel that was refused a socket is not waited for.
- 2026-12-29: B5 and B6 by the thread itself. `ApiError::Unsupported` is gone, nothing returns it any more. Message for S4: "Stream failed: Windows gave no private connection inside this computer, trying again". In the Windows VM: 43 sources one after the other against a real SPICE server, each with a picture, and no handle or thread stays open; the same with 23 sessions that end while they start.

## Reviews of the recommendation

**Gemini Helium (high), adversarial and edge-case lens, 2026-12-29.** Verdict: the core holds (no way in without administrator rights), the first text of the plan did not. Checked in the code and measured again:

| # | Finding | Decision |
|---|---|---|
| 1 | The socket's owner is not clear when spice-gtk refuses or forgets it | Right. One hand-over for each channel; C4, C5, risks 3 and 4 |
| 2 | Up to 2 s of waiting on the `spice-glib` thread for each channel | Right. All pairs are made before SPICE starts (tested) |
| 3 | A second request, TLS, and one failed channel were not described | Right. C5, C6 |
| 4 | The leak test did not count IPv6 sockets | Right. Counted now, test repeated: none left |
| 5 | Some numbers did not match the saved results | Right. Repeated and corrected |
| 6 | Addresses the attacker did not try; network callers | Added 127.0.0.2, `[::1]`, mapped addresses and exclusive binds; network callers stand under "Not tested" |
| 7 | The random number does not stop a program in the middle | Right. Said so under "What keeps others out" |
| 8 | "Port takeovers" of the listening ways are not explained | Only the discarded ways; most likely ports we had just given back |

**Qwen (medium), verification-gap and edge-case lens, 2026-12-29.** Verdict: sound.

| # | Finding | Decision |
|---|---|---|
| 1 | One TCP row stays after 300 sessions | The fake server's own listening socket, there before and after; said so |
| 2 | Pair times come from different runs | Header says so; the differences do not matter |
| 3 | A request during the end, or after the server's end, is no case | Right. C8, C9 |
| 4 | Opening the websocket when SPICE asks may block its thread | It does not: the bridge's thread opens it. Said so |
| 5 | Which error stands behind S4; `wait_for_ends`; `spice_feed.rs`; `Cargo.toml`; no task for the existing tests | Right. Added to the tasks |
| 6 | `sim_once` can hang, leak or return a wrong pair? | No finding |

## Review Triage Log

Final review of the whole branch at f873af9. Helium (high) and Qwen (medium), each with the lenses adversarial, edge cases and verification gaps.

### Helium

Main question: "No, not without administrator or kernel-level rights", with every step from bind to the end looked at.

| # | Finding | Verdict and what was done |
|---|---|---|
| 1 | After `LocalSocket` on Windows the console counts as half open for 12 s, though the server was not asked | medium, patched: no wait on Windows |
| 2 | An empty `APPDATA` gives the folder `incus` in the current folder | low, patched |
| 3, 18 | The message names a folder that is looked up a second time after the list | low, rejected: only a text, and it differs only if the setup changes in the same millisecond |
| 4 | The random numbers are written without a time limit | low, patched: the limit now covers writing too |
| 5 | A new `config.yml` that cannot be read lets the old folder win | low, rejected: needs both folders and wrong rights; the rule of the planning thread is "really holds a `config.yml`" |
| 6 | The 5 ms sleep can pass the 2 s limit | low, rejected: 5 ms |
| 7 | `WSAPoll` before Windows 10 version 2004 does not report a failed connect | low, rejected: each wait ends after 700 ms and is tried again, as planned |
| 8 | The own address is not compared, only the partner's | low, rejected: nothing comes of it |
| 9 | A channel that had a socket and asks again after the end is not waited for | false: a channel that asks for a socket runs nothing any more; the NEED_SECURED test shows that its session goes away |
| 10 | `take()` can still give a socket between "ended" and "cut" | false: the cut follows at once and ends that channel too |
| 11 | No full stop in the message; the comment does not name `APPDATA` | comment patched; no full stop on purpose, it would look like a part of the path |
| 12 | `take()` uses up a pair when it fails, without a log line | low, rejected: the session ends with its own message |
| 14, 19 | Two texts promise more than the tests do | patched: lower limit in the test, 127.0.0.2 and `::ffff:0.0.0.0` in the attack test |
| 15 | No test notices when the random numbers are not compared | high, patched: new test with one wrong bit in each direction, and a control |
| 16 | The leak test counts nothing on macOS | medium, patched: counts files there |
| 17 | A test expects `%AppData%` to end in `Roaming` | medium, patched |
| 20 | No test for: the order in S4, a refused hand-over (C4), a second request (C5), a request after the end (C8) | C5 and C8 patched with a test. S4 and C4 cannot be provoked without a way into the code only for tests; both read by the thread |
| 21 | The posing program closes its socket before the test looks at it | low, patched: it stays connected |

### Found by the thread while fixing

The bridge test `input_arrives_while_pictures_wait` failed on Windows after many good runs: the last input was lost. Windows resets a TCP connection that is closed with unread bytes, and the other end loses what it has not read yet; Unix sockets do not. For a person: a key that stays pressed in the VM after the source ends. **high, patched:** on ready sockets the session first ends only the sending of the inputs channel and waits, for at most 300 ms, until the bridge has read everything and closes (`finish_sending`). The bridge closes its end before it waits for the server's answer. Test `u4_...` fails without the fix; the bridge test passed 40 times in a row on Windows, before it failed in the first or second round. TCP and Unix sessions end as before.

### Qwen

Read 94234e8, so also the fix above. Main question: "No, not even for a moment, on the steps this branch controls."

| # | Finding | Verdict and what was done |
|---|---|---|
| M1 | The only test of `finish_sending` needs QEMU, so GitHub does not run it | medium, patched: `the_sending_ends_before_the_ready_socket_closes` runs everywhere |
| L1 | The drop of the handle waits 300 ms and can return before a slow end is done | low, patched as a comment: it takes a few milliseconds, and the end goes on by itself |
| L2 | If the server reads nothing for about a second while the source closes, the last input can be lost | low, rejected: the same limits as on Linux (O8) |
| L3 | `socket_open` in `carry` has no effect | false: after the first failed write nothing more is written (`&&`) |
| L4 | A debug line names the Incus folder, so the home folder | false for this branch: older than it, debug level, local log |
