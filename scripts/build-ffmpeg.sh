#!/usr/bin/env bash
# Build the FFmpeg libraries that Pouncelot links, and dav1d for AV1 video.
#
# usage: build-ffmpeg.sh <prefix>
#
# Runs in the `libraries` stage of the Dockerfile. It needs a C compiler, make,
# nasm, meson, ninja, pkg-config, curl and the zlib development files.
#
# FFmpeg is built with its own code only: no other library is picked up just
# because it is installed, so the AppImage stays small and runs on more
# systems. These options and addresses are repeated in licenses/ffmpeg/NOTICE,
# which the AppImage ships: change them together.
set -euo pipefail

PREFIX=${1:?usage: build-ffmpeg.sh <prefix>}
FFMPEG=9.1
FFMPEG_SHA256=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
DAV1D=1.5.5
DAV1D_SHA256=ca96b1d0ba3f01f55de7231d775892b64994ba061aaeeaaa4f662a390b3abf9e

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
cd "$WORK"
curl -fsSL --retry 3 -o ffmpeg.tar.xz "https://ffmpeg.org/releases/ffmpeg-${FFMPEG}.tar.xz"
curl -fsSL --retry 3 -o dav1d.tar.xz "https://downloads.videolan.org/pub/videolan/dav1d/${DAV1D}/dav1d-${DAV1D}.tar.xz"
echo "${FFMPEG_SHA256}  ffmpeg.tar.xz
${DAV1D_SHA256}  dav1d.tar.xz" | sha256sum -c -
tar xf ffmpeg.tar.xz
tar xf dav1d.tar.xz

meson setup dav1d-build "dav1d-${DAV1D}" \
    --prefix="$PREFIX" --libdir=lib --buildtype=release --strip \
    -Denable_tools=false -Denable_tests=false
meson compile -C dav1d-build
meson install -C dav1d-build

export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig"
cd "ffmpeg-${FFMPEG}"
./configure --prefix="$PREFIX" --enable-shared --disable-static \
    --disable-programs --disable-doc --disable-autodetect \
    --enable-libdav1d --enable-zlib
make -j"$(nproc)"
make install

install -Dm644 COPYING.LGPLv2.1 "$PREFIX/share/licenses/ffmpeg/COPYING.LGPLv2.1"
install -Dm644 "../dav1d-${DAV1D}/COPYING" "$PREFIX/share/licenses/ffmpeg/COPYING.dav1d"
