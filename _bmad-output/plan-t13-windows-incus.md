---
title: 'T13: Incus virtual machines from Windows'
type: feature
ticket: '6.3 (epic-windows-app tickets 5 and 6)'
created: '2026-12-29'
status: draft
baseline_revision: '9264ed5'
route: full
route_source: pinned
risk: high
review: thorough
review_source: pinned
lenses_ran: []
followup_review_recommended: false
review_loop_iteration: 0
context:
  - '_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md'
  - '_bmad-output/initiative-windows-macos/initiative-windows-macos.md'
  - 'AGENTS.md'
---

Part 1 (the experiment, ticket 5) is done; part 2 (the bridge, ticket 6) waits for the owner.

## Intent

**Problem:** Incus gives each SPICE channel as a websocket over HTTPS; spice-gtk wants a socket. On Linux and macOS a private Unix socket carries it. On Windows there is only a stub.

**Hard requirement:** no other program on the computer, also of another user, may use the connection, not even between listen and connect. A foreign program gets no data; the real connection still works or fails with a clear message.

## Recommendation

**Two TCP sockets on the loopback interface that call each other. None of them ever listens.** For every SPICE channel Pouncelot:

1. makes two dual-stack sockets, not inheritable by child programs, sets `SO_EXCLUSIVEADDRUSE`, and binds each to a free port on all addresses. Nobody can then bind these ports, over IPv4 or IPv6;
2. lets each call the other's port on 127.0.0.1 at the same time (TCP "simultaneous open");
3. sends a new random number each way and compares it. Only a pair that passes is used;
4. hands one end to spice-gtk through its `open-fd` signal and carries the other over the websocket.

A failed pair is closed and made again, for at most about 2 seconds on the `spice-glib` thread; then the source ends with a clear message and the usual retry.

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
| Time for one pair (middle / slowest 1%) | 0.46 / 0.64 ms | 0.46 / 0.65 ms | 0.82 / 1.7 ms | 0.41 / 0.63 ms |
| Speed | 1.5 GB/s | same sockets | 6.7 GB/s | 1.6 GB/s |
| Foreign programs that got a connection | about 12,500 | 0 | about 8,200 | **0** |
| Bytes they received | 0 | 0 | 0 | 0 |
| Under the flood | 16 of 16 worked, slow (0.56 s, up to 1.5 s); some runs timed out | 88 of 88 | **2 of 100** ("queue was full") | **66 of 66** |
| Something to attack | a port, briefly | a port, briefly | a file, for programs of the same user | nothing |

The flood: three programs that know our ports and connect as fast as they can, while we wait 40 ms on purpose between the steps. More speed than 1.6 GB/s has no use here.

### Findings

1. **spice-gtk can take a ready socket for each channel** (`spice_session_open_fd(-1)`, then the `open-fd` signal). Its own Unix path support is switched off on Windows. There is no way to give it a stream that is not a socket.
2. **Windows really connects two sockets that call each other.** 4,000 of 4,000 pairs worked; also with a pause of 1 and 1.8 s between the two calls. With 3 s it fails, and is made again.
3. **Same address and port is no proof.** Bound to 127.0.0.1 only, even with `SO_EXCLUSIVEADDRUSE`, another program could bind the same port on `0.0.0.0` or `[::]` and connect to our first socket *as if it were our second one*. The random number exposed it each time; the address check alone would have accepted it. This holds for a listening pair too.
4. **Bound on all addresses, IPv4 and IPv6 together, nothing works any more.** A second program tried 24 things at each of three moments (both bound, one calling, connected): connect, bind and listen on five kinds of address, with and without `SO_REUSEADDR`, and connecting as one of us. All refused. IPv4 alone was not enough: `[::]` still got through. Microsoft documents this rule: a dual-stack socket bound to all addresses reserves the port in both, and an exclusive one refuses every later bind ([Using SO_REUSEADDR and SO_EXCLUSIVEADDRUSE](https://learn.microsoft.com/en-us/windows/win32/winsock/using-so-reuseaddr-and-so-exclusiveaddruse)).
5. **A program in the middle** would need a second connection with the same two addresses and ports as ours while ours is alive. Windows refused that in every try. Together with the random number this closes the case.
6. **No leaks.** 300 quick sessions (ended at once, after some milliseconds, or after the first picture): all 75 that waited got their picture; handles 570 → 536, threads 17 → 15, no sockets left.
7. **Windows Firewall:** it asks when a program listens. Ours does not. The number of firewall rules did not change. Whether a question appears on the desktop could not be seen over SSH.

## Windows 10 and 11

- The exclusive bind and the dual-stack rule are documented since Windows Vista, so Windows 10 should behave the same. Two sockets that call each other are part of TCP itself, but **no document says how Windows 10 handles it on loopback, and it was not tried there.**
- If it failed there, the source would show the clear message; nothing would be open to others.
- A Unix socket would need Windows 10 version 1803 or newer.

## Not tested

- Windows 10; Windows 11 on ARM; other builds.
- A foreign program of *another user*. The attackers ran as the same user, with administrator rights, which Windows gives at least as much.
- The window of `pouncelot.exe` on a desktop: start, end, and how it looks. Needs a desktop session.
- Security programs that look into local connections (virus scanners, VPN filters).
- A system where an administrator has switched off repeated connection attempts (`MaxSynRetransmissions`).
- The server ending the console during a session. The existing bridge tests for this must run on Windows in part 2.

## Risks

1. **An unusual use of TCP.** A filter program could dislike it. Then: clear message, no picture. A listening pair as a second try is possible, but would bring back something to attack; not recommended without a real case.
2. **Administrators can always look in** (debugger, packet capture on loopback). True for every way, also on Linux.
3. **The socket's owner.** spice-gtk closes the socket it was given. If it refuses it, we must close it, and never twice.
4. **spice-gtk may have a moment** between taking the number and using it where an end would lose the socket (`channel_reset` forgets it without closing). Found by reading; 300 quick ends did not show it. The leak test stays.
5. **Linux and macOS** share the bridge's code. They keep their Unix socket; only the part that carries a connection is shared.

## How big is the bridge?

About 700 lines, more than half of them tests, in 6 tasks for Qwen. No new package: `socket2` and `ring` (through `rustls`) are already used.

| Task | Files | Lines |
|---|---|---|
| B1 The pair: make, check, make again, time limit | `incus_client/src/socket_pair.rs` (new) | 200 |
| B2 The bridge's carrying part takes any stream; no change of behaviour | `incus_client/src/bridge.rs` | 100 |
| B3 Bridge on Windows: a channel source instead of a path | `bridge.rs`, `lib.rs` | 150 |
| B4 SPICE takes ready sockets | `spice_client` `target.rs`, `session.rs` | 120 |
| B5 The feed uses it; message when no pair can be made | `incus_feed.rs`, `incus_wait.rs` | 80 |
| B6 Settings page, README table, `docs/configuration.md` | | 50 |

The pair's code needs a few direct Windows calls (`unsafe`): one file, reviewed by the thread itself.

## Cases for part 2

| ID | Input | Expected |
|---|---|---|
| S1 | Pair, nobody else there | Both ends connected to each other; random numbers match |
| S2 | A foreign program binds, listens or connects at any step | Refused by Windows; it gets no connection; our pair works |
| S3 | The first socket is connected to somebody else | Random number check fails; both closed; made again |
| S4 | No pair within the time limit | Source ends with a clear message; normal retry |
| S5 | During everything | None of our sockets is ever in the state "listening" |
| S6 | Child programs | Do not inherit either end |
| C1 | All channels | Each its own pair and its own websocket; picture, pointer, keys, sound |
| C2 | Server refuses a channel, or ends the console | As on Linux (O7, O10) |
| C3 | Source ended while channels open; 100 times | No socket, handle or thread left; last keys released as on Linux (O8) |
| C4 | spice-gtk refuses the socket | We close it, once |
| L1 | Linux, macOS | Same socket path, same tests, unchanged |
