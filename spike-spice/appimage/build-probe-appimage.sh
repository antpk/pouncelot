#!/usr/bin/env bash
# Throwaway (ticket 1): package spice-probe as a test AppImage the way
# scripts/build-appimage.sh packages pouncelot (binary built in a container,
# linuxdeploy run in the same container, appimagetool on the host).
#
# usage: build-probe-appimage.sh <variant> <image> [extra podman run args...]
#   variant  name used in the AppImage file name, e.g. stock or minimal
#   image    container image that has spice-client-glib (pkg-config) installed
# Environment: PKG_CONFIG_PATH / LD_LIBRARY_PATH are forwarded when set (for a
# custom spice-gtk build under /opt/spice-minimal).
set -euo pipefail
VARIANT=$1; IMAGE=$2; shift 2
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
HERE="spike-spice/appimage"
cd "$ROOT"
OUT="$HERE/out/$VARIANT"
APPDIR="$OUT/AppDir"
rm -rf "$OUT"; mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/icons/hicolor/scalable/apps"

ENVARGS=()
for v in PKG_CONFIG_PATH LD_LIBRARY_PATH; do [[ -n "${!v:-}" ]] && ENVARGS+=(-e "$v=${!v}"); done

echo "== build binary ($VARIANT)"
podman run --rm "${ENVARGS[@]}" "$@" \
  -v pouncelot-cargo-registry:/usr/local/cargo/registry:Z -v pouncelot-cargo-git:/usr/local/cargo/git:Z \
  -v "$ROOT":/app:Z -w /app/$HERE/viewer -e CARGO_TARGET_DIR=/app/$OUT/target \
  "$IMAGE" cargo build --release
cp "$OUT/target/release/spice-probe" "$APPDIR/usr/bin/"

cat > "$APPDIR/spice-probe.desktop" <<DESKTOP
[Desktop Entry]
Name=Spice Probe
Exec=spice-probe
Icon=spice-probe
Type=Application
Categories=Utility;
DESKTOP
cp assets/pouncelot.svg "$APPDIR/usr/share/icons/hicolor/scalable/apps/spice-probe.svg"

echo "== linuxdeploy ($VARIANT)"
podman run --rm "${ENVARGS[@]}" "$@" -v "$ROOT":/app:Z -w /app -e APPIMAGE_EXTRACT_AND_RUN=1 \
  "$IMAGE" tools/linuxdeploy --appdir "$OUT/AppDir" \
  --executable "$OUT/AppDir/usr/bin/spice-probe" \
  --desktop-file "$OUT/AppDir/spice-probe.desktop" --verbosity=1 2>&1 | tail -40

rm -f "$APPDIR/spice-probe.svg" "$APPDIR/.DirIcon"
cp assets/pouncelot.svg "$APPDIR/spice-probe.svg"; ln -s spice-probe.svg "$APPDIR/.DirIcon"
echo "== AppDir size: $(du -sh "$APPDIR" | cut -f1)"
echo "== appimagetool"
ARCH=x86_64 tools/appimagetool "$APPDIR" "spice-probe-$VARIANT-x86_64.AppImage" 2>&1 | tail -3
ls -l "spice-probe-$VARIANT-x86_64.AppImage"
