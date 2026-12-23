#!/usr/bin/env bash
# Runs cargo for Windows on Linux: scripts/cargo-windows.sh check --workspace
# Needs clang, lld, cmake, pkg-config and `rustup target add
# x86_64-pc-windows-gnullvm`; the Windows libraries come from
# fetch-windows-libs.sh. Nothing here affects a Linux build.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
libs="$("$here/fetch-windows-libs.sh")"
target=x86_64-pc-windows-gnullvm
var=x86_64_pc_windows_gnullvm
tools="$here/windows-tools"

export WINDOWS_LIBS="$libs"
# clang looks for its Windows runtime in its own resource folder, where this
# computer has none: pair clang's own headers with MSYS2's runtime. Build
# scripts name the same target in two ways.
clang_include="$(clang -print-resource-dir)/include"
resources="$libs/../clang-resources"
builtins="$(echo "$libs"/lib/clang/*/lib/windows/libclang_rt.builtins-x86_64.a)"
for triple in x86_64-w64-windows-gnu x86_64-pc-windows-gnu; do
    mkdir -p "$resources/lib/$triple"
    ln -sf "$builtins" "$resources/lib/$triple/libclang_rt.builtins.a"
done
ln -sfn "$clang_include" "$resources/include"

export "CC_$var=$tools/x86_64-w64-mingw32-gcc" "AR_$var=llvm-ar" "RANLIB_$var=llvm-ranlib"
export "CXX_$var=$tools/x86_64-w64-mingw32-g++"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER="$tools/x86_64-w64-mingw32-gcc"
# windows.h pulls in clang's AMX headers, and bindgen writes a type from them
# that Rust refuses. Defining their include guards skips them.
no_amx="$(sed -n 's/^#define \(__AMX[A-Z0-9_]*H\)$/-D\1/p' "$clang_include"/amx*.h | tr '\n' ' ')"
export "BINDGEN_EXTRA_CLANG_ARGS_$var=--target=x86_64-w64-mingw32 --sysroot=$libs $no_amx"
export "CMAKE_TOOLCHAIN_FILE_$var=$tools/toolchain.cmake"
# Only the Windows .pc files: this computer's own must not be found.
export "PKG_CONFIG_ALLOW_CROSS_$var=1" "PKG_CONFIG_PATH_$var="
export "PKG_CONFIG_LIBDIR_$var=$libs/lib/pkgconfig:$libs/share/pkgconfig"

sub="$1"
shift
exec cargo "$sub" --target "$target" "$@"
