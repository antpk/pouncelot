# Proposal: connection sources as built-in drivers

Status: v4, 2026-12-20. The SPICE spike is done and passed. RDP, the SPICE driver section and the spike results were added after the Helium review, so Helium has not seen them. Reviewed by Gemini Helium (approve with changes); its main findings were checked against the code and are folded in. Approved by the owner on 2026-12-20 and turned into tickets: epics 9 (VNC), 10 (SPICE and Incus) and 11 (RDP) under `tickets/`. Where they differ, the tickets win. Only the spike is built.

## The question

We want more source types: VNC servers, virtual machines on Incus, and Windows machines over RDP. Should each connection type be a plugin?

## Recommendation

Yes to the separation, no to runtime-loaded plugins.

- Each connection type becomes a **driver**: its own crate in this workspace, compiled into the one AppImage, behind a common interface.
- No shared libraries (`.so`) loaded at runtime. Rust has no stable ABI, we ship one AppImage, nobody else writes drivers, and `panic = "abort"` means a plugin crash would take the app down anyway.
- If third-party drivers are ever wanted, run them as separate processes. Do not design for that now.

## What exists today

- Video is already behind a trait: `VideoCaptureProvider` (`core_pipeline/src/lib.rs:48`). V4L2 and GameStream both implement it.
- Input is already behind a trait: `InputSink` (`windowing/src/input_sink.rs:42`), with relative and absolute mouse. Keys are passed as physical `KeyCode`.
- Everything else is hard-wired. Roughly 60 places (counted by hand, so approximate) branch on "capture card or GameStream", 17 of them in `cli_interface/src/main.rs`. Five modules are GameStream-only.
- Config has no kind field. `ConfigDevice` is a capture card if `by_id` is set and a network feed if `gamestream` is present (`project-x-config/src/lib.rs:224`). An unknown block such as `vnc:` is silently ignored, then fails with a misleading "missing feed source" error.
- The renderer can draw RGBA (an empty `uv_plane` means `y_plane` holds RGBA), but **a source cannot supply it**. `extract_yuv420p` (`core_pipeline/src/lib.rs:489`) rejects every format except NV12, YUYV422 and YUV420P. VNC and SPICE need this fixed first.
- When a source has no new frame, the capture loop sleeps 100 ms (`cli_interface/src/main.rs:1452`). On a still VNC screen that can add up to 100 ms before a keypress shows.
- `TargetKind::of_state` treats any enabled target with no serial port as GameStream (`windowing/src/kvm_manager.rs:430`). A VNC target would be misidentified.

## Incus is a place, not a protocol

Incus VM consoles speak **SPICE**, not VNC. The console is opened through the Incus API (`POST /1.0/instances/{name}/console`, type `vga`, TLS client certificate), and each SPICE channel is carried over its own websocket. So there are two separate concepts:

- **Transport driver**: how pixels and input travel. V4L2+CH9329, GameStream, VNC, SPICE, RDP.
- **Finder**: where sources are discovered and how to reach them. Examples: Incus (list VMs, then open SPICE), Proxmox (list VMs, then open VNC), Sunshine hosts.

A finder is an "Add source" helper that also supplies the connection. It is not another video type. This is a naming boundary only: no `Finder` trait until a second finder exists.

## Proposed interface

1. **Kind**: `ConfigDevice::kind() -> SourceKind<'_>` with variants `Capture`, `GameStream(&cfg)`, `Vnc(&cfg)`, later `Spice(&cfg)` and `Rdp(&cfg)`. YAML stays backward compatible (one optional block per kind). Call sites use exhaustive `match`, so the compiler lists every place a new kind must be handled. An unrecognised source block gets a clear message that names it. Do not use `deny_unknown_fields` on `ConfigDevice`: an older build would then refuse a newer `config.yaml`.
2. **Capabilities**: a plain struct per kind, for questions such as "absolute mouse?", "audio?", "app list?", "needs device claim?", "auto-reconnect?". UI and reconnect code ask this instead of asking "is it GameStream?". Extract this after VNC works, not before.
3. **Open**: `open(cfg, ctx) -> SourceSession { video: Box<dyn VideoCaptureProvider>, status events }`, run on the capture thread as today.
4. **Input ownership**: this is the hard part. `GameStreamSink::new()` works without a session because moonlight's input is process-global. A VNC or SPICE sink belongs to one connection, which the capture thread owns and may reconnect. The window creates the sink with a bounded channel and the driver's connection thread drains it, under these rules:
   - Every message carries a connection number. Messages from an earlier connection are dropped, so an old key press can never land on a new connection.
   - While offline, the sink refuses new presses instead of queuing them, and the window is told.
   - On every new connection the driver releases all keys and buttons before reading any input.
   - `queue_load()` reports real numbers, so motion leaves room for releases. The four must-deliver calls return `Err(SinkError::Full)` when refused, as the `InputSink` contract requires.
   - Tests: drop the connection with Ctrl held; drop it mid-drag; switch source with a release still pending.

## Pipeline changes VNC and SPICE both need

- An RGBA path on `VideoCaptureProvider`, like the existing NV12 fast path, with no colour conversion. Going through YUV would also blur text.
- The driver keeps the full screen image and applies partial updates to it. Only whole frames go to the one-slot frame channel, because that channel drops frames. A full 4K RGBA frame is about 33 MB, so limit the rate and skip unchanged frames.
- No 100 ms sleep for sources that already wait for data themselves. Waiting inside `next_frame` is not enough alone, because the loop still sleeps after each empty wait.
- Store the target kind explicitly instead of inferring it from an empty serial path.

## VNC driver

- Library: `vnc-rs` 0.6.1 (MIT/Apache-2.0, released 2026-11-12). Raw, Tight, ZRLE, CopyRect; password and Apple login; resize. Frames limited to 8,294,400 pixels (exactly 3840x2160).
- It needs `tokio`. Keep a current-thread runtime inside the driver's own thread.
- Gaps: no TLS/VeNCrypt, and no QEMU raw-scancode extension.
- Keyboard: VNC wants X11 keysyms, we have physical `KeyCode`. First version maps as a US layout. Other layouts need the scancode extension, or layout-aware mapping.
- Mouse: absolute only. The window sends both relative and absolute moves on each cursor event, so the VNC sink must ignore relative motion but keep its button state.
- Security: password login is weak and traffic is unencrypted. Show a warning, recommend LAN/VPN/SSH tunnel only, and never log the password.

## SPICE driver

A general SPICE driver, not an Incus one. The driver speaks SPICE; a **route** only decides how its channels are connected:

- **Direct**: any SPICE server by host and port, with optional password, TLS port and CA certificate.
- **Incus**: channels opened through the Incus API with the client certificate already trusted on this machine.
- Later, if wanted: `.vv` connection files, which Proxmox and others hand out.

Config is one `spice:` block holding either `host`/`port`/`tls_port` or `incus: { remote, instance }`, never both. Nothing outside the Incus route may assume Incus.

### Spike results, 2026-12-20

Library: **`spice-client-glib` 0.8.0** (bindings to C spice-gtk). Each Incus picture was compared with Incus's own screenshot of the same VM.

| Test | Result |
| --- | --- |
| Linux VM booting, through the Incus API | Pass: firmware logo, boot loader, then desktop. First picture about 2 s after connecting. Compared pictures identical to the reference |
| Key press | Pass: typed "a" into the search box |
| Running Windows 11 VM, 2216x1104, view only | Pass: identical to the reference |
| Direct SPICE with password (local QEMU) | Pass; wrong password is refused with a clear auth error |
| Direct SPICE over TLS (local QEMU) | Pass; wrong CA is refused with a clear TLS error |

**`spice-client` 0.2.0 (pure Rust) is rejected.** It crashed on the first picture in a debug build. With overflow checks off it showed one wrong picture at the wrong size, then stopped, and key presses timed out.

Not tested: mouse, sound, clipboard, reconnecting, frame rate and delay, running the library on a background thread, and the AppImage.

Costs and notes:

- Frames arrive as 32-bit `xRGB` in a full screen image the library maintains, with change notifications. This needs the RGBA path below plus a red/blue swap.
- Keys are PC scancodes, so there is no keyboard-layout guessing.
- The library needs a GLib main loop on its own thread.
- Packaging is the main remaining risk. The library pulls in 68 shared libraries, about 82 MB uncompressed including some the AppImage already carries. The biggest is 32 MB of ICU data. Prove it on SteamOS early, and consider building spice-gtk without USB, smartcard and folder sharing.
- The Incus route needs an open control websocket for the whole session, plus one websocket per SPICE channel.
- Working spike code: `spike-spice/` (throwaway, not a workspace member).

## RDP driver

- Library: IronRDP (`ironrdp` 0.19.0, `ironrdp-client` 0.3.0, both 2026-12-19, MIT/Apache-2.0, pure Rust, actively maintained). `ironrdp-client` is a library that does not depend on a window toolkit.
- Good fit: it keeps a full RGBA screen image, takes raw keyboard scancodes (so no layout guessing), has a `release_all`, and supports Windows login (NLA), audio output, clipboard and resizing.
- Needs: `tokio`, like VNC. Windows usually presents a self-signed certificate, so pin it on first use, as we do for GameStream hosts.
- Still changing: both crates are pre-1.0, so pin exact versions.
- Limits: works only once Windows is running with Remote Desktop enabled, and Windows Home cannot host it. On desktop Windows, connecting over RDP locks the machine's own screen, so a SPICE view of the same VM then shows the lock screen.
- RDP does not replace SPICE. SPICE is for boot and repair, RDP is for everyday use.

## Order of work

1. ~~**SPICE spike**~~: done and passed, see the SPICE driver section.
2. **Groundwork**: the pipeline changes above, plus the `SourceKind` enum. No behaviour change for existing sources.
3. **VNC view-only**, then **VNC input** with the reconnect tests. First target: the owner's Mac (built-in Screen Sharing, Apple login).
4. **SPICE driver**: packaging check on SteamOS first, then the direct route, then the Incus route and VM picker.
5. **Extract the shared driver interface** (capabilities, `open`, generic reconnect) from the working kinds.
6. **RDP driver**, built on that interface. It is also the test of the interface: if RDP still needs edits all over the app, the interface is wrong.

Changed from v1: the spike moved first, and the big refactor moved after real drivers exist, so it is shaped by them instead of guesses. Only the small `SourceKind` part stays early, because it makes the compiler list the places to handle.

## Alternatives to SPICE for Incus VMs

- VNC or Sunshine server inside the guest: no Incus code at all, but no boot, BIOS or login-failure view, and needs guest networking.
- QEMU VNC via `raw.qemu`: reuses the VNC driver and shows boot, but opens a port on the Incus host, and Incus documents `raw.*` as liable to break. Untested next to Incus's built-in SPICE display.

## Decided by the owner (2026-12-20)

- Incus VMs must be visible while booting, so a guest-only server (Sunshine, VNC or RDP inside the VM) is not enough.
- The Mac is the first VNC target.
- RDP is in scope, for Windows machines. The Windows VM runs Pro with Remote Desktop enabled.
- SPICE must work with any SPICE server, not only Incus.

## Open questions

- Settled 2026-12-20: passwords live in the system keyring by default, with a separate private file as an option. Details are in epic 9.
- Should one machine with two routes (SPICE for boot, RDP for use) be one entry with a switch, or two entries? Start with two.
