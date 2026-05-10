#!/usr/bin/env bash
# install-appimage-tools.sh — Download and install linuxdeploy + appimagetool
# Usage: bash scripts/install-appimage-tools.sh [--local]
#
# --local: Install into tools/ directory (portable, tracked in git)
# (default): Install into ~/.local/bin/ (per-user, not tracked)
#
# Prerequisites: wget, 7z (for extracting AppImages)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

LINUXDEPLOY_VERSION="1-alpha-20251107-1"
APPIMAGE_PLUGIN_VERSION="1-alpha-20250213-1"
ARCH="x86_64"
[[ "$(uname -m)" == "aarch64" ]] && ARCH="aarch64"

INSTALL_LOCAL=false
if [[ "${1:-}" == "--local" ]]; then
  INSTALL_LOCAL=true
fi

TOOLS_DIR="$PROJECT_ROOT/tools"
mkdir -p "$TOOLS_DIR"

echo "📦 Installing linuxdeploy tools (v${LINUXDEPLOY_VERSION})..."

# ── Download linuxdeploy ────────────────────────────────────────────
LINUXDEPLOY_URL="https://github.com/linuxdeploy/linuxdeploy/releases/download/${LINUXDEPLOY_VERSION}/linuxdeploy-${ARCH}.AppImage"
echo "  Downloading linuxdeploy..."
wget -qO "$TOOLS_DIR/linuxdeploy.AppImage" "$LINUXDEPLOY_URL"

echo "  Extracting linuxdeploy..."
# Clean previous extraction first (7z may fail with existing files)
rm -rf "$TOOLS_DIR/usr" "$TOOLS_DIR/plugins" "$TOOLS_DIR/linuxdeploy.desktop" "$TOOLS_DIR/linuxdeploy.png" "$TOOLS_DIR/.DirIcon" "$TOOLS_DIR/AppRun"
# 7z may report "Dangerous link path" errors for symlinks inside the AppImage,
# but the important binaries are still extracted. Ignore exit code.
7z x "$TOOLS_DIR/linuxdeploy.AppImage" -o"$TOOLS_DIR" -y > /dev/null 2>&1 || true
cp "$TOOLS_DIR/usr/bin/linuxdeploy" "$TOOLS_DIR/linuxdeploy"
chmod +x "$TOOLS_DIR/linuxdeploy"
rm -rf "$TOOLS_DIR/usr" "$TOOLS_DIR/plugins" "$TOOLS_DIR/linuxdeploy.desktop" "$TOOLS_DIR/linuxdeploy.png" "$TOOLS_DIR/.DirIcon" "$TOOLS_DIR/AppRun" "$TOOLS_DIR/linuxdeploy.AppImage"

# ── Download linuxdeploy-plugin-appimage ────────────────────────────
PLUGIN_URL="https://github.com/linuxdeploy/linuxdeploy-plugin-appimage/releases/download/${APPIMAGE_PLUGIN_VERSION}/linuxdeploy-plugin-appimage-${ARCH}.AppImage"
echo "  Downloading linuxdeploy-plugin-appimage..."
wget -qO "$TOOLS_DIR/plugin.AppImage" "$PLUGIN_URL"

echo "  Extracting appimagetool..."
PLUGIN_EXTRACT="$TOOLS_DIR/.plugin-extract-tmp"
rm -rf "$PLUGIN_EXTRACT"
mkdir -p "$PLUGIN_EXTRACT"
7z x "$TOOLS_DIR/plugin.AppImage" -o"$PLUGIN_EXTRACT" -y > /dev/null 2>&1 || true
# The appimagetool is at appimagetool-prefix/AppRun (a shell script wrapper)
# Copy the entire prefix directory so the wrapper can find its dependencies
cp -r "$PLUGIN_EXTRACT/appimagetool-prefix" "$TOOLS_DIR/appimagetool-prefix"
chmod +x "$TOOLS_DIR/appimagetool-prefix/AppRun"
# Create a simple wrapper script
cat > "$TOOLS_DIR/appimagetool" <<'WRAPPER'
#!/usr/bin/env bash
exec "$(dirname "$0")/appimagetool-prefix/AppRun" "$@"
WRAPPER
chmod +x "$TOOLS_DIR/appimagetool"
rm -rf "$PLUGIN_EXTRACT" "$TOOLS_DIR/plugin.AppImage"

# ── Create symlink in ~/.local/bin if not --local ──────────────────
if [[ "$INSTALL_LOCAL" == false ]]; then
  mkdir -p "$HOME/.local/bin"
  ln -sf "$TOOLS_DIR/linuxdeploy" "$HOME/.local/bin/linuxdeploy"
  ln -sf "$TOOLS_DIR/appimagetool" "$HOME/.local/bin/appimagetool"
  echo "  Symlinked to ~/.local/bin/"
fi

# ── Verify ──────────────────────────────────────────────────────────
echo ""
echo "✅ Installed:"
echo "   $TOOLS_DIR/linuxdeploy"
echo "   $TOOLS_DIR/appimagetool"
"$TOOLS_DIR/linuxdeploy" --version
# appimagetool doesn't support --help/--version flags; just verify it's executable
[[ -x "$TOOLS_DIR/appimagetool" ]] && echo "   appimagetool: OK"
