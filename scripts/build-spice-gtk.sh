#!/usr/bin/env bash
# Build the SPICE client library (libspice-client-glib) that Pouncelot links.
#
# usage: build-spice-gtk.sh <prefix>
#
# Runs in the `spice-gtk` stage of the Dockerfile. It uses nothing specific to
# one distribution, so the stage can move to another base image: it needs
# meson, ninja, python-pyparsing, pod2man, a C compiler, curl, and the
# development files of glib2, gstreamer (core, base), json-glib, openssl,
# pixman, libjpeg, lz4 and spice-protocol.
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
URL="https://www.spice-space.org/download/gtk/spice-gtk-${VERSION}.tar.xz"

# Arch keeps pod2man here, outside the default PATH.
export PATH="$PATH:/usr/bin/core_perl"

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
cd "$WORK"
curl -fsSL --retry 3 -o spice-gtk.tar.xz "$URL"
echo "${SHA256}  spice-gtk.tar.xz" | sha256sum -c -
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
