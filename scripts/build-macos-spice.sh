#!/bin/bash
# Runs on a Mac. Builds the SPICE client library (libspice-client-glib) and what
# it needs, as static libraries, into one folder, and prints that folder.
# usage: build-macos-spice.sh <folder printed by build-macos-libs.sh>
# The SPICE options are those of build-spice-gtk.sh: change them together.
# Nothing here looks for plugins: GStreamer is built without its registry, and
# GLib's module folder is one that does not exist.
set -euo pipefail

libs="${1:?usage: build-macos-spice.sh <folder of build-macos-libs.sh>}"
lock="$(cd "$(dirname "$0")" && pwd)/macos-spice.lock"
dev="${POUNCELOT_DEV:-$HOME/pouncelot-dev}"
downloads="$dev/downloads"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"
jobs="${POUNCELOT_JOBS:-2}"
id="spice-$( (cat "$lock" "$0"; basename "$libs") | shasum -a 256 | cut -c1-16)"
root="$dev/libs/$id"
work="$dev/libs-build/$id"

if [ -f "$root/.complete" ]; then
    echo "$root"
    exit 0
fi
mkdir -p "$downloads" "$root/bin" "$root/lib/pkgconfig" "$root/share/licenses" "$work"

grep -v '^#' "$lock" | while read -r file sum url; do
    if [ ! -f "$downloads/$file" ]; then
        curl -sSfL --retry 3 -o "$downloads/$file.part" "$url/$file"
        mv "$downloads/$file.part" "$downloads/$file"
    fi
    echo "$sum  $downloads/$file" | shasum -a 256 --check --quiet >&2
done

export PATH="$root/bin:$libs/bin:/usr/bin:/bin:/usr/sbin:/sbin"
export PKG_CONFIG_LIBDIR="$root/lib/pkgconfig:$root/share/pkgconfig:$libs/lib/pkgconfig" PKG_CONFIG_PATH=
export PYTHONPATH="$root/python"

# The build tools, from their Python packages.
mkdir -p "$root/python"
for name in meson packaging pyparsing six ninja; do
    unzip -qo "$downloads/$name"-[0-9]*.whl -d "$root/python"
done
printf '#!/bin/sh\nexec /usr/bin/python3 -m mesonbuild.mesonmain "$@"\n' >"$root/bin/meson"
cp "$root"/python/ninja-*.data/scripts/ninja "$root/bin/ninja"
chmod +x "$root/bin/meson" "$root/bin/ninja"

# In macOS, but without .pc files.
sdk="$(xcrun --show-sdk-path)"
printf 'Name: libffi\nDescription: the one in macOS\nVersion: 3.4\nLibs: -lffi\nCflags: -I%s\n' \
    "$sdk/usr/include/ffi" >"$root/lib/pkgconfig/libffi.pc"
printf 'Name: zlib\nDescription: the one in macOS\nVersion: 1.2.12\nLibs: -lz\n' \
    >"$root/lib/pkgconfig/zlib.pc"

unpack() {
    rm -rf "${work:?}/$1"
    mkdir "$work/$1"
    tar -xf "$downloads/$1"-[0-9]*.tar.* -C "$work/$1" --strip-components 1
    # The licence texts, for the app (build-macos-app.sh).
    local text
    for text in COPYING LICENSE LICENSE.md LICENCE.md lib/LICENSE \
        subprojects/spice-common/COPYING; do
        if [ -f "$work/$1/$text" ]; then
            cp "$work/$1/$text" "$root/share/licenses/$1-$(echo "$text" | tr / -).txt"
        fi
    done
}

with_cmake() { # NAME SOURCE-SUBFOLDER OPTIONS...
    local name="$1" source="$1/$2"
    shift 2
    unpack "$name"
    cmake -S "$work/$source" -B "$work/$name/out" -G Ninja -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX="$root" -DCMAKE_INSTALL_LIBDIR=lib \
        -DBUILD_SHARED_LIBS=OFF -DCMAKE_POLICY_VERSION_MINIMUM=3.5 "$@"
    ninja -C "$work/$name/out" -j "$jobs" install
}

# with_meson NAME OPTIONS...: features not named are off.
with_meson() {
    local name="$1"
    shift
    meson setup "$work/$name/out" "$work/$name" --prefix="$root" --libdir=lib \
        --buildtype=release --default-library=static --wrap-mode=nodownload \
        -Dauto_features=disabled "$@"
    ninja -C "$work/$name/out" -j "$jobs" ${targets:-}
    meson install -C "$work/$name/out" --no-rebuild --tags devel,bin-devel
}

pcre2() {
    with_cmake pcre2 . -DPCRE2_BUILD_PCRE2GREP=OFF -DPCRE2_BUILD_TESTS=OFF \
        -DPCRE2_SUPPORT_JIT=OFF
}
jpeg() { with_cmake libjpeg-turbo . -DENABLE_SHARED=OFF -DWITH_TURBOJPEG=OFF; }
lz4() { with_cmake lz4 build/cmake -DLZ4_BUILD_CLI=OFF -DBUILD_STATIC_LIBS=ON; }
pixman() { unpack pixman && with_meson pixman; }
protocol() { unpack spice-protocol && with_meson spice-protocol; }
glib() { # its own library first; nothing else needs that one
    pcre2
    unpack glib
    unpack proxy-libintl
    rm -rf "$work/glib/subprojects/proxy-libintl-0.5"
    mv "$work/proxy-libintl" "$work/glib/subprojects/proxy-libintl-0.5"
    with_meson glib --force-fallback-for=intl -Dtests=false \
        -Dglib_debug=disabled -Dgio_module_dir=/var/empty/pouncelot-no-plugins
}
json() { unpack json-glib && with_meson json-glib -Dtests=false; }
gstreamer() {
    unpack gstreamer
    with_meson gstreamer -Dregistry=false -Dgst_parse=false -Dtracer_hooks=false \
        -Dgst_debug=false -Doption-parsing=false
}
gst_base() { unpack gst-plugins-base && with_meson gst-plugins-base; }
spice() {
    unpack spice-gtk
    # The one value it takes from a Linux header, for pictures shared as file
    # descriptors, which never come from another computer.
    mkdir -p "$work/linux/drm"
    echo '#define DRM_FORMAT_MOD_INVALID 0x00ffffffffffffffULL' >"$work/linux/drm/drm_fourcc.h"
    targets=src/libspice-client-glib-2.0.a with_meson spice-gtk \
        -Dgtk=disabled -Dwebdav=disabled -Dusbredir=disabled -Dsmartcard=disabled \
        -Dpolkit=disabled -Dlibcap-ng=disabled -Dsasl=disabled -Dopus=disabled \
        -Dintrospection=disabled -Dvapi=disabled -Dwayland-protocols=disabled \
        -Degl=disabled -Dgtk_doc=disabled -Dlz4=enabled -Dc_args="-I$work/linux"
}

# side_by_side PART...: parts that do not need each other. Stops on a failure.
side_by_side() {
    local part entry pids=() failed=
    for part in "$@"; do
        (set -e; "$part") >"$work/$part.log" 2>&1 &
        pids+=("$part:$!")
    done
    for entry in "${pids[@]}"; do
        wait "${entry#*:}" || failed="$failed ${entry%%:*}"
    done
    if [ -n "$failed" ]; then
        echo "failed:$failed (logs in $work)" >&2
        exit 1
    fi
}
side_by_side glib jpeg lz4 pixman protocol
side_by_side json gstreamer
side_by_side gst_base
side_by_side spice

touch "$root/.complete"
rm -rf "$work"
echo "$root"
