# moonlight_sys

Raw FFI bindings to the vendored [moonlight-common-c](https://github.com/moonlight-stream/moonlight-common-c)
library (GameStream protocol, pairing, RTSP). This crate builds the C
sources statically with CMake in `build.rs` and exposes the generated
bindings from `moonlight-common-c/src/Limelight.h` at the crate root.

There are no safe wrappers here — those live in the `gamestream_client`
crate (a later story).

## Vendored sources

`moonlight-common-c` is a git submodule pinned to a specific commit:

```sh
git submodule update --init --recursive   # or: make submodules
```

`build.rs` fails with an actionable message if the submodule directory is
empty.

## Native dependencies

Building natively (host, or the `project-x-build` container) requires:

- `cmake` (3.13+)
- a C compiler (`clang` is used by bindgen; `gcc` links the result)
- `openssl` (development files — the crypto backend, `USE_MBEDTLS=OFF`)
- `expat` (XML parsing in the vendored library)
- `opus` (needed later by the audio path; installed for parity)
- `git` (submodule checkout)

On Arch Linux: `pacman -S cmake clang openssl expat opus git`.

## Build behavior

- `BUILD_SHARED_LIBS=OFF`, `USE_MBEDTLS=OFF`, `CMAKE_BUILD_TYPE=Release`
  are passed to CMake; the `moonlight-common-c` target (which pulls in the
  `enet` fork) is built.
- The static libs (`libmoonlight-common-c.a`, `libenet.a`) are linked with
  `rustc-link-lib`, plus `ssl`, `crypto`, `expat`, `pthread`, `m` probed via
  pkg-config / emitted directly.
- Bindings are regenerated whenever `moonlight-common-c/CMakeLists.txt`,
  `moonlight-common-c/enet/CMakeLists.txt`, or
  `moonlight-common-c/src/Limelight.h` change.

### Note on C source changes

`build.rs` only reruns on the triggers above (CMakeLists/headers). CMake's
own incremental build picks up `.c` file changes when it does run, but to
force a full refresh after deep C source edits:

```sh
cargo clean -p moonlight_sys
```

## License

GPL-3.0-or-later, like the rest of this workspace once moonlight-common-c
is linked (see the root `LICENSE` and decision D1 in the epic plan).