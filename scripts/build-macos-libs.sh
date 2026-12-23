#!/bin/bash
# Runs on a Mac. Downloads what macos-libs.lock names, checks it, and builds the
# C libraries Pouncelot needs, as static libraries, into one folder. Needs only
# Apple's command line tools. Installs nothing outside that folder and prints it.
# FFmpeg holds only the decoders Pouncelot uses (no AV1: it is not offered yet).
set -euo pipefail

lock="$(cd "$(dirname "$0")" && pwd)/macos-libs.lock"
dev="${POUNCELOT_DEV:-$HOME/pouncelot-dev}"
downloads="$dev/downloads"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"
jobs="${POUNCELOT_JOBS:-2}"
# A change to the list or to this script builds a new folder.
id="$(cat "$lock" "$0" | shasum -a 256 | cut -c1-16)"
root="$dev/libs/$id"
work="$dev/libs-build/$id"

if [ -f "$root/.complete" ]; then
    echo "$root"
    exit 0
fi
mkdir -p "$downloads" "$root/bin" "$root/lib/pkgconfig" "$work"

grep -v '^#' "$lock" | while read -r file sum url; do
    if [ ! -f "$downloads/$file" ]; then
        curl -sSfL --retry 3 -o "$downloads/$file.part" "$url/$file"
        mv "$downloads/$file.part" "$downloads/$file"
    fi
    echo "$sum  $downloads/$file" | shasum -a 256 --check --quiet >&2
done

# unpack NAME: a fresh source folder $work/NAME.
unpack() {
    rm -rf "${work:?}/$1"
    mkdir "$work/$1"
    tar -xf "$downloads/$1"-[0-9]*.tar.* -C "$work/$1" --strip-components 1
}

export PATH="$root/bin:/usr/bin:/bin:/usr/sbin:/sbin"

tools() {
    unpack cmake
    rm -rf "$root/cmake"
    mv "$work/cmake/CMake.app/Contents" "$root/cmake"
    ln -sf ../cmake/bin/cmake "$root/bin/cmake"

    # One compiler call: its configure script takes many minutes on an old Mac.
    unpack pkgconf
    (cd "$work/pkgconf" && : >libpkgconf/config.h &&
        clang -O1 -w -DPKGCONFIG_IS_STATIC -DHAVE_STRLCPY=1 -DHAVE_STRLCAT=1 \
            -DHAVE_STRNDUP=1 -DHAVE_DECL_STRLCPY=1 -DHAVE_DECL_STRLCAT=1 \
            -DHAVE_DECL_STRNDUP=1 -DHAVE_DECL_REALLOCARRAY=0 -DHAVE_DECL_NL_LANGINFO_L=0 \
            -DPACKAGE_NAME='"pkgconf"' -DPACKAGE_VERSION='"3.0.11"' \
            -DPACKAGE_BUGREPORT='""' -DPERSONALITY_PATH='""' \
            -DPKG_DEFAULT_PATH="\"$root/lib/pkgconfig\"" \
            -DSYSTEM_LIBDIR='"/usr/lib"' -DSYSTEM_INCLUDEDIR='"/usr/include"' \
            -I. -Ilibpkgconf -Icli cli/*.c libpkgconf/*.c -o "$root/bin/pkgconf")
    ln -sf pkgconf "$root/bin/pkg-config"

    # Apple ships expat, but no .pc file for it.
    printf 'Name: expat\nDescription: the one in macOS\nVersion: 2.0\nLibs: -lexpat\n' \
        >"$root/lib/pkgconfig/expat.pc"
}

openssl() {
    unpack openssl
    (cd "$work/openssl" && ./config no-shared no-tests no-docs no-apps no-module \
        --prefix="$root" --libdir=lib --openssldir=/etc/ssl &&
        make -j"$jobs" && make install_sw)
}

ffmpeg() {
    if [ "$(uname -m)" = x86_64 ]; then
        unzip -qoj "$downloads"/nasm-*.zip '*/nasm' -d "$root/bin"
        chmod +x "$root/bin/nasm"
    fi
    unpack ffmpeg
    (cd "$work/ffmpeg" && ./configure --prefix="$root" --cc=clang \
        --disable-autodetect --disable-programs --disable-doc --disable-network \
        --disable-debug --disable-everything \
        --enable-decoder=h264,hevc,mjpeg,rawvideo --enable-parser=h264,hevc,mjpeg &&
        make -j"$jobs" && make install)
}

# The three do not need each other, so they run side by side.
pids=()
for part in tools openssl ffmpeg; do
    "$part" >"$work/$part.log" 2>&1 &
    pids+=("$part:$!")
done
failed=
for entry in "${pids[@]}"; do
    wait "${entry#*:}" || failed="$failed ${entry%%:*}"
done
if [ -n "$failed" ]; then
    echo "failed:$failed (logs in $work)" >&2
    exit 1
fi
touch "$root/.complete"
rm -rf "$work"
echo "$root"
