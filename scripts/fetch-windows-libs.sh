#!/usr/bin/env bash
# Downloads the Windows libraries named in windows-libs.lock, checks them and
# unpacks them into a cache folder. Installs nothing. Prints the folder.
set -euo pipefail

lock="$(cd "$(dirname "$0")" && pwd)/windows-libs.lock"
cache="${WINDOWS_LIBS_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/pouncelot-dev/windows-libs}"
mirror="https://repo.msys2.org/mingw/clang64"
# A change to the list or to this script unpacks a new folder.
id="$(cat "$lock" "$0" | sha256sum | cut -c1-16)"
root="$cache/$id"

if [ ! -f "$root/.complete" ]; then
    mkdir -p "$cache/packages"
    # Only what is missing; curl writes to .part so a cut-off file is not used.
    grep -v '^#' "$lock" | while read -r file _; do
        [ -f "$cache/packages/$file" ] || echo "$file"
    done | xargs -r -P 8 -I{} sh -c \
        'curl -sSfL --retry 3 -o "$1/$3.part" "$2/$3" && mv "$1/$3.part" "$1/$3"' \
        _ "$cache/packages" "$mirror" {} >&2
    (cd "$cache/packages" && grep -v '^#' "$lock" |
        awk '{print $2 "  " $1}' | sha256sum --check --quiet --strict) >&2

    # Unpack beside the final folder and rename, so a half-unpacked one is
    # never taken for a complete one.
    tmp="$(mktemp -d "$cache/unpack.XXXXXX")"
    trap 'rm -rf "$tmp"' EXIT
    grep -v '^#' "$lock" | while read -r file _; do
        tar --zstd -xf "$cache/packages/$file" -C "$tmp" \
            --exclude='.[A-Z]*' --exclude='clang64/share/doc' --exclude='clang64/share/man'
    done

    # The .pc files name the folder the packages were built for.
    libs="$tmp/clang64"
    sed -i "s#/clang64#$root/clang64#g" "$libs"/lib/pkgconfig/*.pc "$libs"/share/pkgconfig/*.pc
    # ffmpeg-sys-next compiles a small program for this computer with FFmpeg's
    # include folder. Give it one without the Windows C headers in it.
    mkdir "$tmp/ffmpeg-include"
    for lib in avcodec avdevice avfilter avformat avutil swresample swscale; do
        ln -s "../clang64/include/lib$lib" "$tmp/ffmpeg-include/lib$lib"
        sed -i "s#^includedir=.*#includedir=$root/ffmpeg-include#" "$libs/lib/pkgconfig/lib$lib.pc"
    done
    touch "$tmp/.complete"
    mv -T "$tmp" "$root"
    trap - EXIT
fi
echo "$root/clang64"
