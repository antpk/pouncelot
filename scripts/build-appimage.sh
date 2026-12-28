#!/usr/bin/env bash
# build-appimage.sh — Build a self-contained AppImage for pouncelot
# The Rust binary is built inside the container (which has all build deps).
# The AppImage is assembled on the host using linuxdeploy + appimagetool.
#
# Prerequisites on the host:
#   - Run: bash scripts/install-appimage-tools.sh  (downloads linuxdeploy + appimagetool)
#   - patchelf (for rpath fixing) — brew install patchelf or apt install patchelf
#
# Usage: bash scripts/build-appimage.sh

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

# ── Version extraction ──────────────────────────────────────────────
# Use cargo metadata for robustness — avoids grep fragility
VERSION=$(cargo metadata --no-deps --format-version 1 2>/dev/null \
  | python3 -c "
import sys, json
pkgs = json.load(sys.stdin).get('packages', [])
for p in pkgs:
    if p['name'] == 'cli_interface':
        print(p['version'])
        break
")
if [[ -z "$VERSION" ]]; then
  echo "❌ ERROR: Could not extract version from crates/cli_interface/Cargo.toml"
  exit 1
fi
echo "📦 Building AppImage v${VERSION}"

# ── Architecture detection ──────────────────────────────────────────
ARCH=$(uname -m)
[[ "$ARCH" == "x86_64" ]] || [[ "$ARCH" == "aarch64" ]] || {
  echo "❌ ERROR: Unsupported architecture: $ARCH (expected x86_64 or aarch64)"
  exit 1
}

BINARY_NAME="pouncelot"
APPIMAGE_NAME="${BINARY_NAME}-${VERSION}-${ARCH}.AppImage"

# ── Locate tools ────────────────────────────────────────────────────
TOOLS_DIR="$PROJECT_ROOT/tools"
LINUXDEPLOY="$TOOLS_DIR/linuxdeploy"
APPIMAGETOOL="$TOOLS_DIR/appimagetool"

if [[ ! -x "$LINUXDEPLOY" ]]; then
  echo "❌ ERROR: linuxdeploy not found at $LINUXDEPLOY"
  echo "   Run: bash scripts/install-appimage-tools.sh"
  exit 1
fi
if [[ ! -x "$APPIMAGETOOL" ]]; then
  echo "❌ ERROR: appimagetool not found at $APPIMAGETOOL"
  echo "   Run: bash scripts/install-appimage-tools.sh"
  exit 1
fi

# ── Step 1: Build release binary inside container ───────────────────
echo "🔨 Building release binary in container..."
if ! podman run --rm -v "$(pwd)":/app:Z pouncelot-build cargo build --release --bin "${BINARY_NAME}"; then
  echo "❌ ERROR: cargo build failed"
  exit 1
fi

# ── Step 2: Clean previous artifacts ────────────────────────────────
rm -rf AppDir/ "${APPIMAGE_NAME}"

# ── Step 3: Create AppDir structure ─────────────────────────────────
echo "📁 Creating AppDir structure..."
mkdir -p AppDir/usr/bin
mkdir -p AppDir/usr/share/applications
mkdir -p AppDir/usr/share/icons/hicolor/scalable/apps
# The SPICE library's GLib and GStreamer must not load host-system plugins
# inside the AppImage: appimage_env points them at this empty folder. An
# empty folder survives appimagetool — squashfs keeps it.
mkdir -p AppDir/usr/lib/pouncelot-no-plugins

# Copy binary directly (no intermediate staging dir)
# The Dockerfile sets this target folder.
cp "target/container/release/${BINARY_NAME}" AppDir/usr/bin/

# Create .desktop file
cat > AppDir/${BINARY_NAME}.desktop <<DESKTOP
[Desktop Entry]
Name=Pouncelot
Comment=View and control capture cards and remote machines
Exec=${BINARY_NAME}
Icon=${BINARY_NAME}
Type=Application
Categories=AudioVideo;Video;
StartupNotify=false
StartupWMClass=${BINARY_NAME}
DESKTOP

# Install the real icons: the full mark for scalable apps, the face-only
# mark for the small fixed sizes where the full mark is unreadable.
cp assets/pouncelot.svg AppDir/usr/share/icons/hicolor/scalable/apps/${BINARY_NAME}.svg
for size in 16x16 22x22 24x24; do
  mkdir -p AppDir/usr/share/icons/hicolor/${size}/apps
  cp assets/pouncelot-face.svg AppDir/usr/share/icons/hicolor/${size}/apps/${BINARY_NAME}.svg
done

# ── Step 3b: Licence texts ──────────────────────────────────────────
# The SPICE library and FFmpeg are LGPL: ship their licences, where their source is and how it
# was built. The texts come from the image that built the library.
echo "📄 Adding the SPICE library's licence..."
mkdir -p AppDir/usr/share/licenses/spice-gtk
cp licenses/spice-gtk/NOTICE AppDir/usr/share/licenses/spice-gtk/
if ! podman run --rm -v "$(pwd)":/app:Z -w /app pouncelot-build \
  cp /opt/spice-gtk/share/licenses/spice-gtk/COPYING \
     /opt/spice-gtk/share/licenses/spice-gtk/COPYING.spice-common \
     AppDir/usr/share/licenses/spice-gtk/; then
  echo "❌ ERROR: the build image has no SPICE library — run: make build"
  exit 1
fi
mkdir -p AppDir/usr/share/licenses/ffmpeg
cp licenses/ffmpeg/NOTICE AppDir/usr/share/licenses/ffmpeg/
if ! podman run --rm -v "$(pwd)":/app:Z -w /app pouncelot-build \
  bash -c 'cp /opt/ffmpeg/share/licenses/ffmpeg/* AppDir/usr/share/licenses/ffmpeg/'; then
  echo "❌ ERROR: the build image has no FFmpeg licence — run: make build"
  exit 1
fi

# ── Step 4: Bundle dependencies with linuxdeploy ────────────────────
echo "📦 Deploying dependencies with linuxdeploy (inside the build container)..."
# Run linuxdeploy in the same image that linked the binary, so the bundled
# libraries are the exact ones it was built against. Running it on the host
# bundled the host's libraries instead, and that AppImage crashed in ld.so
# on the target (SteamOS). linuxdeploy is a static binary under tools/.
if ! podman run --rm -v "$(pwd)":/app:Z -w /app -e APPIMAGE_EXTRACT_AND_RUN=1 \
  pouncelot-build tools/linuxdeploy \
  --appdir AppDir \
  --executable AppDir/usr/bin/${BINARY_NAME} \
  --desktop-file AppDir/${BINARY_NAME}.desktop \
  --verbosity=1; then
  echo "❌ ERROR: linuxdeploy failed — dependency deployment incomplete"
  exit 1
fi

# ── Step 4a: Check that it still runs on older systems ──────────────
# The AppImage uses the glibc of the computer it runs on. GLIBC_LIMIT is the
# one of the Dockerfile's base image.
GLIBC_LIMIT=2.35
echo "🔎 Checking that nothing needs a glibc newer than ${GLIBC_LIMIT}..."
while read -r file; do
  need=$(objdump -T "$file" 2>/dev/null | sed -n 's/.*GLIBC_\(2\.[0-9]*\).*/\1/p' | sort -V | tail -1)
  if [[ -n "$need" && "$(printf '%s\n' "$need" "$GLIBC_LIMIT" | sort -V | tail -1)" != "$GLIBC_LIMIT" ]]; then
    echo "❌ ERROR: $file needs glibc $need"
    exit 1
  fi
done < <(find AppDir/usr/bin AppDir/usr/lib -type f)

# ── Step 4b: Pin the AppDir root icon ───────────────────────────────
# linuxdeploy copies one of the installed icons to the AppDir root (and
# .DirIcon); with several same-named icons it may pick the face-only one.
# Force the full mark so the AppImage always shows the right icon. `set -e`
# stops the build if any of these fails.
rm -f AppDir/${BINARY_NAME}.svg AppDir/.DirIcon
cp assets/pouncelot.svg AppDir/${BINARY_NAME}.svg
ln -s "${BINARY_NAME}.svg" AppDir/.DirIcon

# ── Step 5: Create AppImage ─────────────────────────────────────────
echo "📦 Creating AppImage..."
if ! "$APPIMAGETOOL" AppDir "${APPIMAGE_NAME}"; then
  echo "❌ ERROR: appimagetool failed"
  exit 1
fi

# ── Cleanup ─────────────────────────────────────────────────────────
rm -rf AppDir/

echo "✅ AppImage created: ${APPIMAGE_NAME}"
echo "   Size: $(du -h "${APPIMAGE_NAME}" | cut -f1)"
