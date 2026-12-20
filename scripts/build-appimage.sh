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
  echo "❌ ERROR: Could not extract version from cli_interface/Cargo.toml"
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

# Copy binary directly (no intermediate staging dir)
cp "target/release/${BINARY_NAME}" AppDir/usr/bin/

# Create .desktop file
cat > AppDir/${BINARY_NAME}.desktop <<DESKTOP
[Desktop Entry]
Name=Pouncelot
Comment=Video processing application
Exec=${BINARY_NAME}
Icon=${BINARY_NAME}
Type=Application
Categories=Video;
StartupNotify=false
DESKTOP

# Create a simple SVG icon (AC-6: nice-to-have)
cat > AppDir/usr/share/icons/hicolor/scalable/apps/${BINARY_NAME}.svg <<'SVG'
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
  <rect width="256" height="256" rx="32" fill="#1a1a2e"/>
  <circle cx="128" cy="128" r="72" fill="#e94560"/>
  <text x="128" y="155" text-anchor="middle" fill="white" font-size="80" font-family="sans-serif" font-weight="bold">X</text>
</svg>
SVG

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
