# Research: what stops Pouncelot on Windows and macOS (2026-12-23)

Method: reading the code at 15abf5a, `cargo tree --target`, and the public package indexes. **Nothing has been compiled for another system yet**: this machine has only the Linux Rust target. "Blocks" below means "will not compile, by reading"; the first real compile will add to the list.

## Blockers per crate

| Crate | Windows | macOS | What it is |
|---|---|---|---|
| pouncelot-config, pouncelot-types, remote_input, vnc_client | none found | none found | types and vnc_client need FFmpeg on the target |
| input_forwarder | none found | none found | `serialport` supports both |
| core_pipeline | `v4l2_capture.rs`: `std::os::unix`, open flags, mmap, poll, ioctl | `SYS_ioctl` | One module. Everything outside reaches it through `VideoCaptureProvider`, except `cli_interface/src/main.rs:49` (`TargetSpec`, `V4l2Controls`) and `:3346` (`query_device_modes`, `flatten_modes`) |
| device_manager | `claims.rs` (flock), `app_paths.rs` (getuid, kill, folder modes), `secret_store.rs` (file modes) | none found | Public signatures are already neutral |
| gamestream_client | `identity.rs` (file modes) | none found | |
| moonlight_sys | `build.rs` links `pthread` and `m`, not `ws2_32` and `winmm` | none found | The C library itself supports both; expat and OpenSSL are found with pkg-config |
| incus_client | compiles through its stub, does nothing | none found, untested | tokio has no Unix socket listener on Windows |
| spice_client | none found | none found | Needs GLib, GStreamer and spice-gtk on the target. SPICE opens one connection per channel |
| windowing | `window.rs:5236` uses winit's Wayland extension without a gate | same | Restart, shortcut inhibit and monitor name already have other-system branches |
| cli_interface | `main.rs:3651` uses `signal_hook::iterator`, which does not exist on Windows | none found | |

Tests with ungated Unix code: `device_manager/src/{lib,monitor,config,app_paths,secret_store}.rs`, `gamestream_client/src/identity.rs:376`, `cli_interface/tests/carry_over.rs:72`, `incus_client/tests/bridge.rs:8`.

`core_pipeline/src/benchmark.rs:194` (a default feature) also opens V4L2, through `VideoCapture::new_v4l2`.

`windowing` lists `glib` as a dependency, but its source never names it.

## Compiles, but does the wrong thing

- Passwords: Secret Service (D-Bus) only. Windows has Credential Manager, macOS has Keychain. `keyring-core`, already used, has a store crate for each: `windows-native-keyring-store` 1.1.0, `apple-native-keyring-store` 1.0.3.
- The Secret Service crates compile everywhere, so without a gate the default store fails with a D-Bus error on Windows and macOS.
- Private files (password file, GameStream key): protected by Unix modes, which Windows lacks. `dirs::config_dir()` on Windows is the *roaming* folder, which company networks copy to a server.
- Settings folder: `config.yaml` goes to `~/.config`, but keys and passwords go to `dirs::config_dir()`. On Linux that is the same folder. On Windows and macOS it would be two.
- Capture card list, serial port list, sound card matching: read `/dev/v4l/by-id`, `/dev/serial/by-id`, `/proc/asound`, `/sys`.
- `incus_client/files.rs` finds the home folder through `HOME`, which Windows does not set. Incus 7.2 and later reportedly keep their settings in `%APPDATA%\incus` there (from the review, check it in 2.6).
- Without a local socket the Incus source retries for ever with "a local socket could not be made" (`incus_wait.rs`), instead of saying it is not supported.
- `claims.rs` turns only `/` into `_` for lock names; Windows device paths hold more forbidden characters, and callers carry on unclaimed after the error.
- `device_manager/src/device.rs:70` reads Unix error numbers, which mean other things on Windows.
- `input_forwarder/src/error.rs:95` gives Linux group advice for serial errors.
- Tests hide the real settings with `XDG_CONFIG_HOME`, which `dirs` ignores on Windows and macOS: **run there today, some tests would touch the real settings.**
- `/tmp` as a fallback: `window.rs:4540`, `cli_interface/src/main.rs:3579`, `cli_interface/src/lib.rs:60`.
- System shortcuts (Alt+Tab, Win, Cmd) are not grabbed.

## Libraries on each system

| | FFmpeg 9.x | spice-gtk | Notes |
|---|---|---|---|
| Linux image today | 9.x (libavcodec 63) | 0.43, own build | OpenSSL 4.1.1, GLib 2.90 |
| Windows, MSYS2 (UCRT64 and CLANG64) | 9.1 | 0.43 | OpenSSL 4.1.1, GLib 2.90.3: nearly the same set as the Linux image. MSYS2's spice-gtk also pulls in GTK, USB and smartcard parts |
| Windows, MSVC with vcpkg | not checked | no ready package known | We would have to build GLib, GStreamer and spice-gtk with MSVC |
| macOS, Apple Silicon, Homebrew | 9.1 | 0.43 | Ready-made packages |
| macOS, Intel, Homebrew | no package | no package | Intel is Tier 3 since September 2026: everything compiles from source, and Homebrew ends Intel support in or after September 2027 |
| macOS, Intel, MacPorts | newest port seen is 8.1.4 | 0.43 port | No FFmpeg 9 port found |

**The owner's Mac mini is an Intel Mac on macOS 15.8.2.** A program built for `aarch64-apple-darwin` does not run on it. `x86_64-apple-darwin` does, and also runs on Apple Silicon while Rosetta lasts. Apple dropped Intel from macOS 27, and Rust lists the Intel target as Tier 2.

## Is "VNC and GameStream first" right?

Yes.
- They need no capture API, no kernel driver and no USB hardware. VNC needs only FFmpeg; GameStream adds OpenSSL, expat and Opus.
- V4L2 is the biggest missing piece in behaviour, but **not** a big obstacle to compiling: it is one module behind an interface that already exists.
- SPICE costs little extra on Windows, because MSYS2 has the same version we use. It is the hardest library on an Intel Mac.
- Incus works over Unix sockets, so macOS should get it with SPICE. Windows needs another way to carry the connection.
- Capture cards need new code per system. FFmpeg has input devices for both (`dshow`, `avfoundation`); whether they are fast enough is unknown.

## How to build and test each target

| Target | From this workstation | Needs something of the owner's |
|---|---|---|
| Windows, `x86_64-pc-windows-gnullvm` | Full compile and link should be possible with the clang and lld this workstation already has, plus the Rust target and MSYS2's CLANG64 files unpacked in a cache folder. Rust 1.95 ships this target | Running it: the `w11` VM on my-incus-host (stopped now). Speed and graphics need a real PC |
| Windows, `-gnu` | Same idea, but Rust's target uses the old C runtime (msvcrt) and MSYS2's UCRT64 the new one. Mixing them is asking for trouble | as above |
| Windows, `-msvc` | Needs Microsoft's SDK and libraries we would build ourselves | as above |
| macOS, either processor | Only crates without C code can be checked. The rest compiles C against Apple's SDK, which is licensed for Apple hardware | A Mac, over SSH, or a GitHub macOS runner |

### Result of story 1.1 (2026-12-23): yes, everything links

`make check-windows` compiles and links the whole workspace, `pouncelot.exe` and all test programs included. No code of our own failed to compile; every problem was in finding libraries. What happened when it ran is below. A full build takes about a minute on this workstation. `make check-macos` passes for `pouncelot-config`, `remote_input`, `input_forwarder` and `device_manager`. A deliberate Linux-only call in `device_manager` fails both.

What each build script needed (`scripts/cargo-windows.sh` and `scripts/windows-tools/`):

| What | Problem | Answer |
|---|---|---|
| MSYS2 packages | 188 with all dependencies | 146 pinned with checksums in `scripts/windows-libs.lock`, without GTK, Vala, Graphviz and the compilers. 250 MB to download, 1.3 GB unpacked |
| pkg-config | The `.pc` files name `/clang64` | The fetch script rewrites them |
| ffmpeg-sys-next | Its check program for this computer picks up Windows' C headers | A folder with only FFmpeg's headers, named in FFmpeg's `.pc` files |
| bindgen | `windows.h` pulls in clang's AMX headers; the type written for them does not compile | Their include guards are defined beforehand |
| clang | This computer has no Windows compiler runtime | A resource folder that pairs clang's headers with MSYS2's runtime, under both names of the target |
| cmake crate | Uses `cc` when there is a toolchain file, and retries forever when the resource compiler differs from its own guess | The toolchain file names the compilers, and the wrappers carry the usual mingw names |
| moonlight_sys | Linked `pthread` and `m` | `ws2_32` and `winmm` on Windows |

The programs need 141 of the DLLs, 174 MB (`scripts/windows-dlls.sh` lists them). A smaller FFmpeg would cut most of that; epic 2 decides.

### First run on Windows (2026-12-23, `w11` VM, Windows 11, software graphics)

- The app starts, draws the welcome page through DirectX 12 (the VM has no Vulkan driver) and closes cleanly.
- `scripts/test-windows.sh user@host` builds the tests, copies them over SSH and runs them. First run: 1651 passed, 45 failed. After stories 2.9 and 2.10 none fail.
- One real fault: Windows wakes a sleeping program every 15.6 ms, which held a 60 fps VNC source at about 33. A VNC session now asks for 1 ms.
- Story 1.2's open question is settled: a lock taken with `File::try_lock` works between two openers with write or read access. But a locked file cannot be read, so "in use" does not name the other process on Windows.
- GameStream (story 2.3): paired with a Sunshine host and showed its 1080p60 HEVC desktop. The release build decodes all 60 frames a second and draws about 30 on software graphics, using 3 of the VM's 4 cores. Sound started but nobody listened; control was not tried. Speed on a real graphics card is still unknown.
- Fault found while streaming: each frame was drawn inside the message that announced it, so when drawing was slower than the source, input and the close button waited behind a growing queue. On Windows the message now only asks for a redraw. Linux has the same code and could queue up in the same way on very slow graphics; not changed.
- Fault found on both systems: a source that failed at once could report it before the window was listening, which left a black window without the password request. The capture thread now waits for the window.
- When the session drops frames it asks the host for a key frame each time, about 40 a second on a slow computer. Worth limiting; not changed.
- Private files (story 2.10) carry an access list for the user, SYSTEM and administrators from the moment they are created. Helium and Opus both reviewed it. Left as it is: a Samba share set to `nt acl support = no` can report a list it does not keep.

GitHub runners: the repository is private, so minutes come from the account's monthly allowance. Third-party price lists give about $0.010 a minute for Windows and $0.062 for macOS; check GitHub's own page before relying on this. GitHub retires its last Intel macOS runner (`macos-15-intel`) in autumn 2027.

## Reviews

Reviewed 2026-12-23 by Helium (platform facts) and Opus (fit with the code). Their findings are worked into this file and the tickets.

## Sources

- https://docs.brew.sh/Support-Tiers and https://brew.sh/2026/09/13/homebrew-7.0.0/
- https://formulae.brew.sh/api/formula/spice-gtk.json (and `ffmpeg`, `glib`), read 2026-12-23
- https://repo.msys2.org/mingw/ucrt64/ and `/clang64/` package indexes, read 2026-12-23
- https://ports.macports.org/api/v1/ports/ffmpeg8/ and `/ffmpeg9/`, read 2026-12-23
- https://blog.rust-lang.org/2025/08/19/demoting-x86-64-apple-darwin-to-tier-2-with-host-tools
- https://github.blog/changelog/2025-09-19-github-actions-macos-13-runner-image-is-closing-down/
- https://runs-on.com/github-actions/pricing/
