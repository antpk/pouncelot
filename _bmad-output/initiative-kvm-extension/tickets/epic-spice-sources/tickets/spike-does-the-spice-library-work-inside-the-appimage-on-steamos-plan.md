---
title: "Does the SPICE library work inside the AppImage on SteamOS?"
type: spike
ticket: 1
created: "2026-12-21"
status: built
---

# Spike 1 — spice-client-glib inside the AppImage

Branch `spike/spice-appimage-steamos`. Throwaway code and recipes are in
`spike-spice/appimage/` (not a workspace member; no production crate touched,
no CH9329 code involved, so INV-5 holds).

## Verdict

- **Clean-container step: GO.** A test AppImage built in the `pouncelot-build` container with linuxdeploy
  showed a real SPICE picture (SeaBIOS text, 720x400) in a clean Arch container that had no
  GLib, GTK, GStreamer, libsoup, libxml2, ICU or SPICE libraries. Both the stock distro build and the custom
  minimal build passed. Exit code 0, PNG written.
- **Size: small.** The real AppImage already ships GLib, GIO, ICU (32 MB), libxml2, OpenSSL, libjpeg, pixman and
  more, so SPICE adds little: **+4.7 MB** with the stock Arch `spice-gtk`, **+2.7 MB** with the minimal build
  (details below).
- **Leaving out USB, smartcard and folder sharing: yes, by building spice-gtk ourselves** with meson options
  off. Removing their libraries from a stock build is not possible, because `libspice-client-glib` links them
  directly (the loader fails at start).
- **SteamOS step: GO (2026-12-21, owner approved).** `spice-probe-minimal-x86_64.AppImage` ran on my-desktop
  (SteamOS 3.10.3, glibc 2.44) against `qemu-system-x86_64 -spice port=5930,disable-ticketing=on -vga qxl` on
  my-workstation and wrote a real 720x400 picture (SeaBIOS/iPXE text, `results/steamos-minimal.png`), exit 0. It
  passed both plain and with the isolation variables set (`GIO_MODULE_DIR` empty, `GST_PLUGIN_*` at `/nonexistent`,
  `GST_REGISTRY_1_0` in /tmp). libdrm came from the host as expected. The connection went through an ssh tunnel
  (my-workstation's ufw blocks port 5930); that changes nothing for the library test. Test files removed afterwards;
  the user's install and config were not touched.

Recommendation: adopt the minimal custom build. It costs one extra Dockerfile stage but shrinks the added
size by 43% and removes about a dozen LGPL/GPL-licensed or security-relevant libraries (USB, smartcard, PC/SC,
NSS, SQLite, phodav, libsoup) from the shipped set.

## Sizes

All numbers from the same container image family (Arch archive snapshot 2026-12-16, glibc 2.44).

| Build | AppImage (bytes) | Added vs. real | `usr/lib` (bytes) | Libraries |
| --- | ---: | ---: | ---: | ---: |
| Real pouncelot (`make appimage`) | 86,161,912 (83 MiB) | — | 210,661,092 | 158 |
| Control: real binary re-packed by my script, no SPICE | 86,157,816 | -4 KB (script check) | 210,661,092 | 158 |
| Real + **stock** spice-gtk 0.43 (Arch package) | 90,823,160 | **+4.66 MB** | 223,316,085 | 184 (+26) |
| Real + **minimal** spice-gtk 0.43 (custom build) | 88,816,120 | **+2.65 MB** | 218,663,265 | 171 (+13) |
| Probe only, stock | 30,558,712 | n/a | 75,668,130 | 60 |
| Probe only, minimal | 10,455,544 | n/a | 26,030,577 | 34 |

"Real + SPICE" was made with the project's steps (binary from `make appimage`, linuxdeploy in the build
container) plus `--library libspice-client-glib-2.0.so.8`, which bundles the library and its dependencies as
if pouncelot linked it (`build-real-plus-spice.sh`). Not run, because nothing links SPICE yet.

The proposal's "68 libraries, about 82 MB" counted everything the library needs. Most of that (glib, ICU, libxml2,
OpenSSL, jpeg, pixman, lz4, systemd, ...) is already in the AppImage, so only the delta matters.

Added libraries, stock (26 files): GStreamer (core, base, app, audio, video, tag, allocators), orc, spice-client-glib,
libsoup3, phodav, NSS/NSPR, SQLite, libusbredir (host and parser), libcacard, PC/SC, SASL, json-glib, libudev,
libdw/libelf. Largest: SQLite 1.7 MB, GStreamer core 1.6 MB, NSS 1.4 MB, spice 1.2 MB, orc 1.1 MB.

Added libraries, minimal (13 files): GStreamer (7 files, 4.1 MB), orc 1.1 MB, spice-client-glib 1.4 MB,
json-glib, libudev, libdw, libelf. GStreamer plus orc is about 5.3 MB uncompressed, most of what is left.

## What was left out, and what could not be

Custom spice-gtk 0.43 meson options (source tarball from spice-space.org, sha256 checked):

```
-Dgtk=disabled -Dwebdav=disabled -Dusbredir=disabled -Dsmartcard=disabled -Dpolkit=disabled
-Dlibcap-ng=disabled -Dsasl=disabled -Dopus=disabled -Dintrospection=disabled -Dvapi=disabled
-Dwayland-protocols=disabled -Degl=disabled -Dgtk_doc=disabled   (builtin-mjpeg stays on)
```

- **Off and working:** USB redirection (libusb, usbredir), smartcard (libcacard, PC/SC, NSS, NSPR, SQLite),
  folder sharing (phodav, libsoup, libxml2), the GTK widget, PolicyKit, libcap-ng, Opus, SASL (Kerberos).
  `Session::set_enable_usbredir(false)` and `set_enable_smartcard(false)` still compile and run; the library keeps
  stub entry points, so the Rust bindings link unchanged.
- **Cannot be turned off in 0.43:** GStreamer. `meson.build` requires gstreamer-1.0/base/app/audio/video
  unconditionally (audio playback and video-stream decoding). Dropping it needs a patch that stubs
  `channel-display-gst.c` and `spice-gstaudio.c`. That would save about 5.3 MB uncompressed (maybe 1.5 to 2 MB in the
  AppImage) but means carrying a patched LGPL library. Not worth it now; revisit only if size matters.
- **Cannot be done by excluding libraries from a stock build:** the stock `libspice-client-glib` has hard `NEEDED`
  entries for libcacard, libusbredir*, libphodav, libsoup and libusb. Deleting libcacard/usbredir/phodav/pcsclite from
  the AppDir made the probe fail at start with `libcacard.so.0: cannot open shared object file` (exit 127).
- **Not tested:** SASL off means a server that demands SASL login would be refused. QEMU/Incus/Proxmox use
  ticket passwords or TLS, so this is judged acceptable; the epic only asks for password, TLS and CA.
- Opus off: audio is out of scope for the epic anyway. `Session::set_enable_audio(false)` is used.

## Build recipe

Prerequisites (as in the task): `git submodule update --init --recursive`, `bash scripts/install-appimage-tools.sh --local`,
`make build` (creates `pouncelot-build`), rootless podman, no sudo, no host packages. All commands from the repo root.

1. Build image with the custom spice-gtk (stage added on top of `pouncelot-build`; takes a few minutes):

   ```
   podman build -t pouncelot-build-spice-minimal -f spike-spice/appimage/Dockerfile.minimal spike-spice/appimage
   ```

   It installs `spice-protocol glib2-devel meson ninja python-pyparsing` from the pinned Arch snapshot, downloads
   `spice-gtk-0.43.tar.xz` (sha256 `cee26e5b…3203b`), builds it with the options above into `/opt/spice-minimal`
   (`--libdir=lib --buildtype=release --strip`; `PATH` needs `/usr/bin/core_perl` for `pod2man`), stores the licence
   texts in `/opt/spice-minimal/share/licenses/`, and sets
   `ENV PKG_CONFIG_PATH=/opt/spice-minimal/lib/pkgconfig LD_LIBRARY_PATH=/opt/spice-minimal/lib`.
   The distro `spice-gtk` package is deliberately not installed in this image.
   (Stock variant for comparison: `Dockerfile.spice`, which just does `pacman -S spice-gtk spice-protocol`.)
2. Build and package the probe: `spike-spice/appimage/build-probe-appimage.sh minimal pouncelot-build-spice-minimal`.
   It does what `scripts/build-appimage.sh` does: `cargo build --release` in the container (the probe crate is
   `spike-spice/appimage/viewer`, deps `glib 0.22`, `spice-client-glib 0.8`, `png 0.18`), then
   `tools/linuxdeploy --appdir … --executable … --desktop-file …` in the same container with
   `APPIMAGE_EXTRACT_AND_RUN=1`, then `tools/appimagetool` on the host. **No special linuxdeploy flags, no plugins and
   no `patchelf` were needed**: linuxdeploy follows the `NEEDED` chain through `LD_LIBRARY_PATH` and rewrites rpaths to
   `$ORIGIN`. Output: `spice-probe-minimal-x86_64.AppImage`.
3. Clean-container test: start `qemu-system-x86_64 -display none -spice port=5930,addr=127.0.0.1,disable-ticketing=on -vga qxl`,
   build the clean image (`podman build -t spice-clean -f spike-spice/appimage/Dockerfile.clean …`: `archlinux:base`
   with `glib2 icu libxml2` removed with `pacman -Rdd`, because the base image ships glib2) and run
   `spike-spice/appimage/run-clean-test.sh <appimage> out.png` (`--network host`, `APPIMAGE_EXTRACT_AND_RUN=1`).
   Result picture: `spike-spice/appimage/results/clean-container-minimal.png`.
4. For the real app: the same Dockerfile stage goes into the project `Dockerfile` (or a child image used by all
   targets), and `build-appimage.sh` needs no new flags; linuxdeploy bundles the library because the binary links it.
   `real-minimal`/`real-stock` were produced with `build-real-plus-spice.sh`, which adds `--library` to simulate that.

Env vars worth setting in the real app, before GLib or GStreamer start (Rust `std::env::set_var` early in `main`, or a
custom AppRun): `GIO_MODULE_DIR` pointing at an empty directory, and `GST_PLUGIN_SYSTEM_PATH_1_0`/`GST_PLUGIN_PATH_1_0`
pointing at nothing, plus `GST_REGISTRY_1_0` in a writable place. The probe also ran fine with all of these set
(`/nonexistent` values). They keep host GIO modules and GStreamer plugins, which are built against another GLib/GStreamer
version, out of the process. Without them it still worked in the clean container, but a SteamOS host with its own
plugins was not tried.

## Licence note

**Owner decision (2026-12-21):** shipping the LGPL licence text plus a notice naming spice-gtk 0.43, its source URL and build options is enough; the source archive does not have to travel with the AppImage. Keep the Dockerfile stage in the repo as the build instructions.

- spice-gtk (`libspice-client-glib`) is **LGPL-2.1-or-later**; its bundled `spice-common` is also LGPL-2.1+; the
  keycode tables come from keycodemapdb (BSD/GPL-2, generated tables only). Shared linking inside an AppImage keeps the
  libraries replaceable by the user, which is what the LGPL asks for.
- The AppImage must ship: the LGPL-2.1 text (`/opt/spice-minimal/share/licenses/spice-gtk-COPYING.LGPL-2.1`, from the
  tarball's `COPYING`), the spice-common licence, a notice naming spice-gtk 0.43 with the upstream source URL
  (`https://www.spice-space.org/download/gtk/spice-gtk-0.43.tar.xz`) and the exact meson options. Because we build it
  ourselves, keep the Dockerfile stage in the repository as the corresponding build instructions; with no source
  patches, nothing beyond the upstream tarball needs to be published. This is a reading of the LGPL, not legal advice; the owner should confirm
  whether a link is enough or the source must travel with the AppImage. Put them in `usr/share/licenses/` of the AppDir and in the app's About text.
- The same notice duty applies to the other LGPL libraries that arrive with it: GLib/GIO/GObject (already shipped),
  GStreamer (new, LGPL-2.1+), json-glib (new, LGPL-2.1+), libudev/libsystemd (LGPL-2.1+), libdw/libelf from elfutils
  (Arch lists GPL-3.0-or-later; upstream dual-licences the libraries LGPL-3 or GPL-2, so check before shipping),
  liborc (BSD). OpenSSL is Apache-2.0 and already shipped. The existing AppImage already carries many LGPL/GPL libraries
  (FFmpeg and its dependencies); check whether it has a notice file today, none was found while doing this spike.

## Open risks

1. **my-desktop not tested.** The clean container is Arch `archlinux:base` (glibc 2.44), not SteamOS. The real
   AppImage already needs glibc 2.44 (the pouncelot binary and FFmpeg use `GLIBC_2.43/2.44` symbols); SPICE adds only
   `GLIBC_2.43` (libglib, liborc), so it raises no floor. Still to do, with the owner: run the test AppImage on
   my-desktop next to the working install (it must not replace it; use a different path and a throw-away config).
2. **libdrm is host-provided.** `libgstallocators` needs `libdrm.so.2`, which linuxdeploy deliberately does not bundle
   (excludelist). The clean container has no libdrm, so the test supplied it from the build image via `LD_LIBRARY_PATH`.
   SteamOS has it (Mesa depends on it) and the real AppImage already relies on the host libdrm (libavutil, libavdevice and libva-drm in the AppDir all link it), so this
   adds no new requirement; still worth confirming on SteamOS.
3. **GStreamer plugins and host skew.** No GStreamer plugins were present in the clean container and a picture still
   arrived (builtin MJPEG plus raw QXL surfaces). A server that insists on H.264/VP8/VP9 streams might not look right
   without plugins; the client only advertises codecs it can create, so the server should fall back to MJPEG, but a video
   heavy guest was not tried. On SteamOS, host plugins could load into the bundled GStreamer; use the env vars above.
4. **Stock build only:** it depends on host `libusb-1.0.so.0`, which linuxdeploy did not bundle. The clean image happens to
   have it (the minimal build does not need it). Another reason to use the minimal build.
5. **Not covered by this spike:** TLS port with a CA file (spike earlier passed with system libs; this uses the bundled
   OpenSSL 4), password login, running the library on a background thread, input, the Incus route, mouse and pointer
   channel, reconnect. Epic stories 4, 2 and 5 cover them.
6. **Image maintenance:** the custom build lives in our image, so security updates of spice-gtk are on us (0.43 pinned by
   sha256). The package route would track the Arch snapshot instead. Both link the Arch snapshot's GLib, so a snapshot bump
   rebuilds everything anyway.
7. **Native builds (`native-*`, my-workstation)** and CI need `libspice-client-glib` too. CI runs in the project image, so it
   is covered once the stage is in the `Dockerfile`; native builds would need the distro's `spice-gtk` (stock), which links
   the same API. `cargo` on my-desktop is not used (podman targets only), unchanged.
8. **Rename:** `scripts/build-appimage.sh` and the file names change in `_bmad-output/plan-rename-pouncelot.md`; the
   recipe above only adds a Dockerfile stage and uses no names that the rename touches. The probe AppImage is named
   `spice-probe-*`.

## Files

- `spike-spice/appimage/viewer/` — the probe (`spice-probe <spice://host:port> <out.png> [secs]`).
- `spike-spice/appimage/Dockerfile.spice`, `Dockerfile.minimal`, `Dockerfile.clean` — images (stock, custom, clean test).
- `spike-spice/appimage/build-probe-appimage.sh`, `build-real-plus-spice.sh`, `run-clean-test.sh` — recipes.
- `spike-spice/appimage/results/clean-container-minimal.png` — the picture from the clean container.
- Untracked, ignored: AppImages at the repository root of this worktree
  (`spice-probe-minimal-x86_64.AppImage` 10.5 MB, `spice-probe-stock-x86_64.AppImage` 30.6 MB, and the real
  `pouncelot-0.1.0-x86_64.AppImage` 86.2 MB baseline) and `spike-spice/appimage/out/` (AppDirs, 1.4 GB).

## Still to do (not done here)

- ~~Run the probe on my-desktop~~ done 2026-12-21, see Verdict.
- ~~Decide minimal vs stock~~ **Owner decision 2026-12-21: minimal custom build.** Story 10.4 adds the Dockerfile stage. gst stub patch only if size matters.
- Wider Linux compatibility (glibc 2.44 floor from the Arch build base) is a future, unplanned epic; the owner expects it. Keep the spice-gtk build a self-contained Dockerfile stage so it can move to another base image.
