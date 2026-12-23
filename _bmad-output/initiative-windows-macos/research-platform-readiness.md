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
| spice_client | none found | none found | Needs GLib, GStreamer and spice-gtk on the target |
| windowing | `window.rs:5236` uses winit's Wayland extension without a gate | same | Restart, shortcut inhibit and monitor name already have other-system branches |
| cli_interface | `main.rs:3651` uses `signal_hook::iterator`, which does not exist on Windows | none found | |

`windowing` lists `glib` as a dependency, but its source never names it.

## Compiles, but does the wrong thing

- Passwords: Secret Service (D-Bus) only. Windows has Credential Manager, macOS has Keychain. `keyring-core`, already used, has a store crate for each: `windows-native-keyring-store` 1.1.0, `apple-native-keyring-store` 1.0.3.
- Private files (password file, GameStream key): protected by Unix modes, which Windows lacks.
- Settings folder: `config.yaml` goes to `~/.config`, but keys and passwords go to `dirs::config_dir()`. On Linux that is the same folder. On Windows and macOS it would be two.
- Capture card list, serial port list, sound card matching: read `/dev/v4l/by-id`, `/dev/serial/by-id`, `/proc/asound`, `/sys`.
- `incus_client/files.rs` finds the home folder through `HOME`, which Windows does not set.
- Screenshots fall back to `/tmp` (`window.rs:4540`).
- System shortcuts (Alt+Tab, Win, Cmd) are not grabbed.

## Libraries on each system

| | FFmpeg 9.x | spice-gtk | Notes |
|---|---|---|---|
| Linux image today | 9.x (libavcodec 63) | 0.43, own build | OpenSSL 4.1.1, GLib 2.90 |
| Windows, MSYS2 UCRT64 | 9.1 | 0.43 | OpenSSL 4.1.1, GLib 2.90.3: nearly the same set as the Linux image. MSYS2's spice-gtk also pulls in GTK, USB and smartcard parts |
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
| Windows, `x86_64-pc-windows-gnu` | Full compile and link in a separate podman image: Arch's MinGW compiler, the Rust target, and MSYS2's libraries unpacked as files | Running it: the `w11` VM on my-incus-host (stopped now). Speed and graphics need a real PC |
| Windows, `-msvc` | Needs Microsoft's SDK and libraries we would build ourselves | as above |
| macOS, either processor | Only crates without C code can be checked. The rest compiles C against Apple's SDK, which is licensed for Apple hardware | A Mac, over SSH, or a GitHub macOS runner |

GitHub runners: the repository is private, so minutes come from the account's monthly allowance. Third-party price lists give about $0.010 a minute for Windows and $0.062 for macOS; check GitHub's own page before relying on this. GitHub retires its Intel macOS runner in autumn 2027.

## Sources

- https://docs.brew.sh/Support-Tiers and https://brew.sh/2026/09/13/homebrew-7.0.0/
- https://formulae.brew.sh/api/formula/spice-gtk.json (and `ffmpeg`, `glib`), read 2026-12-23
- https://repo.msys2.org/mingw/ucrt64/ package index, read 2026-12-23
- https://ports.macports.org/api/v1/ports/ffmpeg8/ and `/ffmpeg9/`, read 2026-12-23
- https://blog.rust-lang.org/2025/08/19/demoting-x86-64-apple-darwin-to-tier-2-with-host-tools
- https://github.blog/changelog/2025-09-19-github-actions-macos-13-runner-image-is-closing-down/
- https://runs-on.com/github-actions/pricing/
