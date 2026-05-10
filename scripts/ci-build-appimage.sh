#!/usr/bin/env bash
# ci-build-appimage.sh — Build AppImage for CI (GitHub Actions)
#
# This script is designed to run on a GitHub Actions runner where:
# - Docker is available (not podman)
# - No pre-installed linuxdeploy/appimagetool
# - The project Dockerfile has already been built
#
# Steps:
#   1. Build Rust binary inside the project container
#   2. Download linuxdeploy + appimagetool to tools/
#   3. Assemble AppImage on the runner

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

# ── Version extraction ──────────────────────────────────────────────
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

BINARY_NAME="project-x"
APPIMAGE_NAME="${BINARY_NAME}-${VERSION}-${ARCH}.AppImage"

# ── Step 1: Build release binary inside container ───────────────────
echo "🔨 Building release binary in container..."
if ! docker build -t project-x-build .; then
  echo "❌ ERROR: docker build failed"
  exit 1
fi

if ! docker run --rm -v "$(pwd)":/app:Z project-x-build cargo build --release --bin "${BINARY_NAME}"; then
  echo "❌ ERROR: cargo build failed"
  exit 1
fi

# ── Step 2: Download linuxdeploy + appimagetool ─────────────────────
echo "📥 Downloading linuxdeploy + appimagetool..."
TOOLS_DIR="$PROJECT_ROOT/tools"
mkdir -p "$TOOLS_DIR"

# Download linuxdeploy (stable release)
LINUXDEPLOY_URL="https://github.com/linuxdeploy/linuxdeploy/releases/download/stable/linuxdeploy-${ARCH}.AppImage"
LINUXDEPLOY="$TOOLS_DIR/linuxdeploy"

if [[ ! -x "$LINUXDEPLOY" ]]; then
  curl -fsSL "$LINUXDEPLOY_URL" -o "$LINUXDEPLOY"
  chmod +x "$LINUXDEPLOY"
fi

# Extract appimagetool from linuxdeploy AppImage
APPIMAGETOOL="$TOOLS_DIR/appimagetool"
if [[ ! -x "$APPIMAGETOOL" ]]; then
  # Extract appimagetool binary from linuxdeploy AppImage
  7z x "$LINUXDEPLOY" -o"$TOOLS_DIR/" appimagetool >/dev/null 2>&1 || \
    cp "$LINUXDEPLOY" "$APPIMAGETOOL" && chmod +x "$APPIMAGETOOL"
  chmod +x "$APPIMAGETOOL"
fi

# ── Step 3: Clean previous artifacts ────────────────────────────────
rm -rf AppDir/ "${APPIMAGE_NAME}"

# ── Step 4: Create AppDir structure ─────────────────────────────────
echo "📁 Creating AppDir structure..."
mkdir -p AppDir/usr/bin
mkdir -p AppDir/usr/share/applications
mkdir -p AppDir/usr/share/icons/hicolor/scalable/apps

# Copy binary
cp "target/release/${BINARY_NAME}" AppDir/usr/bin/

# Create .desktop file
cat > AppDir/${BINARY_NAME}.desktop <<DESKTOP
[Desktop Entry]
Name=Project X
Comment=Video processing application
Exec=${BINARY_NAME}
Icon=${BINARY_NAME}
Type=Application
Categories=Video;
StartupNotify=false
DESKTOP

# Create SVG icon
cat > AppDir/usr/share/icons/hicolor/scalable/apps/${BINARY_NAME}.svg <<'SVG'
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
  <rect width="256" height="256" rx="32" fill="#1a1a2e"/>
  <circle cx="128" cy="128" r="72" fill="#e94560"/>
  <text x="128" y="155" text-anchor="middle" fill="white" font-size="80" font-family="sans-serif" font-weight="bold">X</text>
</svg>
SVG

# ── Step 5: Bundle dependencies with linuxdeploy ────────────────────
echo "📦 Deploying dependencies with linuxdeploy..."
if ! "$LINUXDEPLOY" \
  --appdir AppDir \
  --executable AppDir/usr/bin/${BINARY_NAME} \
  --desktop-file AppDir/${BINARY_NAME}.desktop \
  --verbosity=1; then
  echo "❌ ERROR: linuxdeploy failed — dependency deployment incomplete"
  exit 1
fi

# ── Step 6: Create AppImage ─────────────────────────────────────────
echo "📦 Creating AppImage..."
# Use --appimage-extract-and-run to avoid FUSE requirement
if ! APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGETOOL" AppDir "${APPIMAGE_NAME}"; then
  echo "❌ ERROR: appimagetool failed"
  exit 1
fi

# ── Cleanup ─────────────────────────────────────────────────────────
rm -rf AppDir/

echo "✅ AppImage created: ${APPIMAGE_NAME}"
echo "   Size: $(du -h "${APPIMAGE_NAME}" | cut -f1)"
