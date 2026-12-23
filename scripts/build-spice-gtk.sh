#!/usr/bin/env bash
# Build the SPICE client library (libspice-client-glib) that Pouncelot links.
#
# usage: build-spice-gtk.sh <prefix>
#
# Runs in the `spice-gtk` stage of the Dockerfile. It uses nothing specific to
# one distribution, so the stage can move to another base image: it needs
# meson, ninja, python-pyparsing, pod2man, a C compiler, curl, and the
# development files of glib2, gstreamer (core, base), json-glib, openssl,
# pixman, libjpeg and lz4. spice-protocol, which is only headers, is fetched
# here because distributions carry older ones.
#
# The distribution's own spice-gtk is not used: it links USB redirection,
# smartcard, folder sharing and Kerberos libraries that Pouncelot never uses
# (spike 10.1). No source is patched. These options and the source address are
# repeated in licenses/spice-gtk/NOTICE, which the AppImage ships: change them
# together.
set -euo pipefail

PREFIX=${1:?usage: build-spice-gtk.sh <prefix>}
VERSION=0.43
SHA256=cee26e5b2d22909f35b40a94398d1e863ca3962ee46494ca97aab206abc3203b
PROTOCOL=0.14.5
PROTOCOL_SHA256=baf58449f6e89d19f475899ad5fb9196fdc46c03cc53233f4e39cf2978f9cff7
URL="https://www.spice-space.org/download/gtk/spice-gtk-${VERSION}.tar.xz"

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
cd "$WORK"
curl -fsSL --retry 3 -o spice-gtk.tar.xz "$URL"
echo "${SHA256}  spice-gtk.tar.xz" | sha256sum -c -
curl -fsSL --retry 3 -o spice-protocol.tar.xz \
    "https://www.spice-space.org/download/releases/spice-protocol-${PROTOCOL}.tar.xz"
echo "${PROTOCOL_SHA256}  spice-protocol.tar.xz" | sha256sum -c -
tar xf spice-protocol.tar.xz
meson setup protocol-build "spice-protocol-${PROTOCOL}" --prefix="$PREFIX"
meson install -C protocol-build
export PKG_CONFIG_PATH="$PREFIX/share/pkgconfig"

tar xf spice-gtk.tar.xz
cd "spice-gtk-${VERSION}"

meson setup build \
    --prefix="$PREFIX" --libdir=lib --buildtype=release --strip \
    -Dgtk=disabled -Dwebdav=disabled -Dusbredir=disabled -Dsmartcard=disabled \
    -Dpolkit=disabled -Dlibcap-ng=disabled -Dsasl=disabled -Dopus=disabled \
    -Dintrospection=disabled -Dvapi=disabled -Dwayland-protocols=disabled \
    -Degl=disabled -Dgtk_doc=disabled -Dlz4=enabled
meson compile -C build
meson install -C build

# The licence texts, for the AppImage (scripts/build-appimage.sh).
install -Dm644 COPYING "$PREFIX/share/licenses/spice-gtk/COPYING"
install -Dm644 subprojects/spice-common/COPYING \
    "$PREFIX/share/licenses/spice-gtk/COPYING.spice-common"
