<img src="assets/pouncelot.svg" alt="" width="96" align="right">

# Pouncelot

*Every machine, one window.*

Pouncelot — say "pounce a lot" — shows your other computers in one window and lets you control them with your keyboard and mouse. It runs on Linux, Windows and macOS.

| Source | Linux | Windows | macOS |
|---|---|---|---|
| VNC (also a Mac's Screen Sharing) | yes | yes | yes |
| GameStream (streaming from a PC that runs Sunshine) | yes | yes, sound not tested | yes |
| SPICE virtual machines | yes | not tested | yes |
| Incus virtual machines | yes | yes | yes |
| Windows machines over Remote Desktop (RDP) | yes | not tested | not tested |
| Capture cards and webcams | yes | no | no |

A computer on a capture card is controlled through a CH9329 USB keyboard and mouse adapter (alpha, Linux only). Pouncelot only sends input and leaves the adapter's own settings alone.

Pouncelot was called Project X until December 2026.

## What It Does

- **See many machines** — capture cards, VNC, GameStream, SPICE, Incus and Windows Remote Desktop in one list; a stopped Incus VM has a **Start VM** button, a paused one a **Resume VM** button
- **Switch at once** — number keys, Tab, the feeds list (`F2`), or a second window
- **Take control** — hold Right Ctrl, or both mouse buttons (configurable), and your keyboard and mouse go to the machine you are watching
- **Stay out of the way** — a window without a frame, low delay, and automatic reconnects for network sources

![How Pouncelot works: pictures come from your other computers, keyboard and mouse go back](assets/diagram-overview.svg)

More pictures and details are in [Architecture](docs/architecture.md).

### What it looks like

**Every source in one list.** Press `F2`, choose one, pounce.

![The list of sources under the top bar, with capture cards and a network source](docs/images/sources.png)

**The first start.** Tick your capture cards and add other computers.

![The welcome screen with two capture cards and a Sunshine computer](docs/images/welcome.png)

**Settings.** Press `F12`; nothing needs to be edited by hand.

![The settings page of a paired gaming PC](docs/images/settings.png)

These are drawn by the app itself, with made-up computers.

> **Windows (RDP):** needs Remote Desktop switched on, which the Home editions do not have. Before the first login you check and trust the machine's certificate in the settings. While you are connected, the machine's own screen is locked. Trust only machines you know: the RDP library sets no limit on how much memory a hostile server can use.

> **SPICE:** connect only to servers you trust. The SPICE library Pouncelot uses is not hardened against hostile servers.

## Downloads

Take the file for your system from the [newest release](https://github.com/antpk/pouncelot/releases/latest).

| System | File | How to start it |
|---|---|---|
| Linux (Ubuntu 22.04, Debian 12, Fedora or newer; SteamOS) | `pouncelot-*-x86_64.AppImage` | `chmod +x` the file, then open it. If nothing happens, run it with `--appimage-extract-and-run` |
| Windows 11 (Windows 10 should work, but has not been tried) | `pouncelot-*-windows-x86_64.zip` | Unpack the whole folder, then open `pouncelot.exe` |
| macOS 13 or newer, Apple processor | `pouncelot-*-macos-arm64.zip` | Unpack it and move Pouncelot to Applications, then see below |

The downloads are not signed, so Windows and macOS warn the first time:

- **Windows:** choose **More info**, then **Run anyway**.
- **macOS:** open Pouncelot once and close the warning. Then go to **System Settings > Privacy & Security**, scroll down and choose **Open Anyway**. macOS also asks whether Pouncelot may find devices on the local network: allow it, or your other computers cannot be reached.

SPICE and Incus virtual machines have sound too; it has been heard once, from a Windows VM. Sound over RDP has been heard from a Windows 11 virtual machine. For that sound, Pouncelot also announces Windows' device redirection channel, with nothing shared on it.

macOS was tried by hand on an Intel Mac; the download for Apple processors has only been built and tested automatically. So far, capture cards work only on Linux, SPICE is not tested on a real Windows computer, and Incus on Windows has only been tried in a Windows 11 VM.

If something goes wrong, `pouncelot.log` helps. Its first line names the version and the system, so a bug report can say which build it is about. Each start replaces it, so copy it before you open Pouncelot again. It is in `%LOCALAPPDATA%\Pouncelot` on Windows and in `~/Library/Application Support/pouncelot` on macOS.

## First steps

1. Start Pouncelot. The welcome screen lets you tick the capture cards it found and add other computers (Sunshine, VNC, SPICE or Windows) and Incus virtual machines.
2. Choose **Save and start**.
3. Press `F12`, or click **Settings** in the top bar, to add or change sources later.

Every setting can also be edited by hand, see [Configuration](docs/configuration.md).

## Controls

While control (KVM) is active, keys go to the remote machine instead of Pouncelot.

| Control | Action |
|---|---|
| Hold `Right Ctrl` (default) | Start/stop controlling the active source (`input.kvm_gesture`: `hold_right_ctrl`, `hold_mouse_buttons`, or `triple_right_ctrl`). Hold time is `input.kvm_hold_seconds` (default `1.0` s). Right Ctrl counts only when no other key is already held. |
| Hold `Esc` or `Q`, then let go | Quit after the countdown (`input.kvm_hold_seconds`). A tap only shows the hint — or leaves full screen (`Esc`). |
| `Ctrl+Enter` | Press the **Start VM** or **Resume VM** button while it is on screen. |
| `F` | Toggle full screen (`input.fullscreen_key`). Double-clicking an empty part of the top bar also toggles it. |
| `F2` | Toggle the feeds list (also lets you open a source in a new window). A click outside the list closes it. |
| `C` in the feeds list | Take control by itself when you pick the selected source (on or off). |
| `F3` | Toggle the apps list (GameStream feeds only). |
| `F12` | Toggle the settings panel. |
| `1`–`9` | Switch to that source. Which key does what can be changed in `input.numeric_keys`. |
| `Tab` / `Shift+Tab` | Next / previous feed. |
| `Ctrl+S` | Save a screenshot as `pouncelot-screenshot-<timestamp>.png`. |
| `Ctrl+C` | Quit immediately (when the window has focus and control is off). |

**Take control on a pick:** mark a source with the keyboard-and-mouse button in the feeds list, with `C`, or with **Take control when I pick this source** in its settings. Picking it then starts control as soon as its picture is there. [Details](docs/configuration.md#taking-control-on-a-pick).

**Top bar buttons:** active feed name (`F2`), **Control** (with gesture hint; only on controllable sources), **Apps** (`F3`, GameStream only), **Settings** (`F12`), **Full screen** (`F`), and **Quit**.

**Frame rate:** switch on **Show frame rate** under **Settings > Display** to see at the bottom left how many new pictures per second the active source sends. 0 is normal while its picture stands still.

## Known Issues

- **A capture card that keeps disconnecting:** an unplugged card comes back by itself when you plug it in again. After three returns within a minute it stays away; check the cable and choose it again. Network sources reconnect by themselves.
- **Settings without an effect:** `input.edge_detection` (all but `sensitivity`), `input.pulse_confirmation`, `pipeline.buffer_count` and `pipeline.latency_target_ms` are accepted and some appear in the settings, but nothing uses them yet.

## Troubleshooting

- **No capture cards listed:** Check `pouncelot --list-devices` and `ls -la /dev/v4l/by-id/`, make sure the HDMI input is active, and confirm your user is in the `video` group.
- **Window does not open:** On Linux, make sure X11 or Wayland is running. On macOS, allow local network access if remote computers cannot be reached.
- **Logs:** Run from a terminal with `RUST_LOG=debug`, or check `pouncelot.log` in `%LOCALAPPDATA%\Pouncelot` (Windows) or `~/Library/Application Support/pouncelot` (macOS).
- **Config error at startup:** Check the error message (or `pouncelot.log`). Most sections reject unknown keys, and `devices[]` entries require exactly one of `by_id`, `gamestream`, `vnc`, `spice` or `rdp`.
- **Testing without hardware:** Run with `POUNCELOT_MOCK=1`.

## Building it yourself

```bash
# 0. Get the code, with the library it includes
git clone --recurse-submodules https://github.com/antpk/pouncelot.git
cd pouncelot

# 1. Build the container image (one-time, needs make and Podman, takes a while)
make build

# 2. Get the packaging tools (one-time, needs wget and 7z)
bash scripts/install-appimage-tools.sh --local

# 3. Build the AppImage and open it (needs cargo, python3 and objdump)
make appimage
./pouncelot-*-x86_64.AppImage
```

These steps are for Linux. [Building and developing](docs/building.md) covers native Linux, Windows and macOS builds.

## More to read

| Guide | What is in it |
|---|---|
| [Configuration](docs/configuration.md) | Every setting, and where the files are |
| [Command line](docs/command-line.md) | Options, environment variables, benchmark |
| [Capture cards](docs/capture-cards.md) | Picture formats, and how to find your card |
| [Building and developing](docs/building.md) | Native Linux, Windows and macOS builds, tests, packaging |
| [Architecture](docs/architecture.md) | How it works inside, and what is in which folder |

## Meet the cats

| <img src="assets/pouncelot.svg" alt="Woodsy, a black and white cat with a bow tie" width="128"> | <img src="assets/cat-link.svg" alt="Link, a brown striped cat" width="128"> | <img src="assets/cat-emma.svg" alt="Emma, a brown and orange cat" width="128"> |
|:---:|:---:|:---:|
| **Woodsy** | **Link** | **Emma** |
| Says hello, and pounces from one machine to the next. Always dressed for work. | Makes the connection. Will sit on the cable until it works. | Turns up when something goes wrong. Was nowhere near it. |

All three are real cats, and all three are in the app.

## How it was built

Pouncelot started in April 2026 as a small capture card viewer for Linux. The commits show the way from there, with their original dates. The plans, reviews and decisions are in [`_bmad-output/`](_bmad-output/).

The history was cleaned before it was published: names and addresses of private computers are replaced, for example by `my-desktop`. Commit IDs and pull request numbers in old texts therefore lead nowhere.

## Thank you

Pouncelot stands on the work of many others. Thank you to everyone behind:

- **Pictures and sound:** [FFmpeg](https://ffmpeg.org), [dav1d](https://code.videolan.org/videolan/dav1d), [ffmpeg-next](https://github.com/zmwangx/rust-ffmpeg), [Opus](https://opus-codec.org), [cpal](https://github.com/RustAudio/cpal)
- **The other computers:** [Moonlight](https://moonlight-stream.org) and its moonlight-common-c, [Sunshine](https://github.com/LizardByte/Sunshine), [SPICE](https://www.spice-space.org) and spice-gtk, [vnc-rs](https://github.com/HsuJv/vnc-rs), [IronRDP](https://github.com/Devolutions/IronRDP), [Incus](https://linuxcontainers.org/incus/), and [kvm-serial](https://github.com/sjmf/kvm-serial), whose work helped us understand the CH9329 adapter
- **The window:** [wgpu](https://wgpu.rs), [winit](https://github.com/rust-windowing/winit), [egui](https://www.egui.rs)
- **Everything underneath:** [Rust](https://www.rust-lang.org), [Tokio](https://tokio.rs), [rustls](https://github.com/rustls/rustls), [OpenSSL](https://www.openssl.org), [GLib](https://docs.gtk.org/glib/) and [GStreamer](https://gstreamer.freedesktop.org)
- **Building and packing:** [Podman](https://podman.io), [MSYS2](https://www.msys2.org), [LLVM](https://llvm.org), [linuxdeploy](https://github.com/linuxdeploy/linuxdeploy) and [AppImage](https://appimage.org)

The full list is in the `Cargo.toml` files and [`Cargo.lock`](Cargo.lock).

**And the AI agents.** Most of the code, tests and plans here were written by them:

- **Claude** (Opus and Sonnet, by Anthropic) planned, wrote and reviewed much of it.
- **Qwen** (by Alibaba), running on a graphics card at home through [Pi](https://pi.dev), wrote many of the smaller pieces.
- **Gemini** (by Google) reviewed the work and checked this README.
- The [BMad Method](https://github.com/bmad-code-org/BMAD-METHOD) kept them all on the same plan.

The commits name most of the helpers. A human had the ideas, made the decisions, tested it all on real machines and said "text looks really small" when it did.

*We hallucinated together, and then we ran the tests.*

## Licence

GPL-3.0 or later, see [LICENSE](LICENSE). Pouncelot includes [moonlight-common-c](https://github.com/moonlight-stream/moonlight-common-c), which is under the GPL-3.0. The licences of the other libraries inside the downloads are in [`licenses/`](licenses/).
