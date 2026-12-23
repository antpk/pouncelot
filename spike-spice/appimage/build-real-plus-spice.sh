#!/usr/bin/env bash
# Throwaway (ticket 1): measure what SPICE adds to the REAL pouncelot AppImage.
# Same steps as scripts/build-appimage.sh (binary already built into target/release
# by `make appimage`), plus `linuxdeploy --library <libspice-client-glib>` so the
# library and its dependencies are bundled as if the app linked it.
# usage: build-real-plus-spice.sh <variant> <image> <path-to-libspice-in-image>
set -euo pipefail
VARIANT=$1; IMAGE=$2; LIB=$3
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"; cd "$ROOT"
OUT=spike-spice/appimage/out/real-$VARIANT; rm -rf "$OUT"; mkdir -p "$OUT/AppDir/usr/bin" "$OUT/AppDir/usr/share/icons/hicolor/scalable/apps"
cp target/release/pouncelot "$OUT/AppDir/usr/bin/"
cat > "$OUT/AppDir/pouncelot.desktop" <<D
[Desktop Entry]
Name=Pouncelot
Exec=pouncelot
Icon=pouncelot
Type=Application
Categories=AudioVideo;Video;
D
cp assets/pouncelot.svg "$OUT/AppDir/usr/share/icons/hicolor/scalable/apps/pouncelot.svg"
podman run --rm -v "$ROOT":/app:Z -w /app -e APPIMAGE_EXTRACT_AND_RUN=1 "$IMAGE" tools/linuxdeploy \
  --appdir "$OUT/AppDir" --executable "$OUT/AppDir/usr/bin/pouncelot" --library "$LIB" \
  --desktop-file "$OUT/AppDir/pouncelot.desktop" --verbosity=1 >/dev/null 2>&1
rm -f "$OUT/AppDir/pouncelot.svg" "$OUT/AppDir/.DirIcon"; cp assets/pouncelot.svg "$OUT/AppDir/pouncelot.svg"; ln -s pouncelot.svg "$OUT/AppDir/.DirIcon"
ARCH=x86_64 tools/appimagetool "$OUT/AppDir" "$OUT/pouncelot-plus-spice-$VARIANT.AppImage" >/dev/null 2>&1
ls -l "$OUT/pouncelot-plus-spice-$VARIANT.AppImage"
echo "lib dir: $(du -sb "$OUT/AppDir/usr/lib" | cut -f1) bytes, $(ls "$OUT/AppDir/usr/lib" | wc -l) files"
