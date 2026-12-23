#!/bin/bash
# Runs cargo on a Mac with the libraries of build-macos-libs.sh and
# build-macos-spice.sh, for example:
# scripts/cargo-macos.sh test --workspace. Uses the Rust in $POUNCELOT_DEV if
# there is one, otherwise the Rust in PATH.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
export POUNCELOT_DEV="${POUNCELOT_DEV:-$HOME/pouncelot-dev}"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"
libs="$("$here/build-macos-libs.sh")"
spice="$("$here/build-macos-spice.sh" "$libs")"

if [ -d "$POUNCELOT_DEV/cargo/bin" ]; then
    export CARGO_HOME="$POUNCELOT_DEV/cargo" RUSTUP_HOME="$POUNCELOT_DEV/rustup"
    PATH="$CARGO_HOME/bin:$PATH"
fi
export PATH="$libs/bin:$PATH"
# Spotlight skips folders whose names end in .noindex.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$POUNCELOT_DEV/target.noindex}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}"
# Only our own .pc files: Homebrew's must not be found.
export PKG_CONFIG_LIBDIR="$libs/lib/pkgconfig:$spice/lib/pkgconfig:$spice/share/pkgconfig" PKG_CONFIG_PATH=
# GLib and SPICE are static too, and need what their .pc files call private.
export SYSTEM_DEPS_LINK=static
export OPENSSL_DIR="$libs" OPENSSL_STATIC=1
BINDGEN_EXTRA_CLANG_ARGS="-isysroot $(xcrun --show-sdk-path)"
export BINDGEN_EXTRA_CLANG_ARGS
if [ "${1:-}" = test ]; then
    # Tests must stay away from the real settings.
    export POUNCELOT_HOME="$POUNCELOT_DEV/test-home"
fi
exec cargo "$@"
