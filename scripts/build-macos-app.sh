#!/bin/bash
# Runs on a Mac. Builds Pouncelot.app in $POUNCELOT_DEV: scripts/build-macos-app.sh [--test]
# With --test the build is quicker (less optimised), and settings, log and Incus access stay in
# $POUNCELOT_DEV/app-home instead of the user's own folder.
# Signed only for this Mac ("ad hoc"); another Mac warns on the first start.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/.."
dev="${POUNCELOT_DEV:-$HOME/pouncelot-dev}"
target="${CARGO_TARGET_DIR:-$dev/target.noindex}"
test_home=
if [ "${1:-}" = --test ]; then
    export CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
    export CARGO_PROFILE_RELEASE_OPT_LEVEL=2
    test_home="$dev/app-home"
fi

spice="$("$here/build-macos-spice.sh" "$("$here/build-macos-libs.sh")")"
"$here/cargo-macos.sh" build --locked --release -p cli_interface
version="$(sed -n 's/^version = "\(.*\)"/\1/p' crates/cli_interface/Cargo.toml | head -1)"

app="$dev/Pouncelot.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$target/release/pouncelot" "$app/Contents/MacOS/pouncelot"
cp LICENSE "$app/Contents/Resources/Pouncelot-LICENSE.txt"
cp licenses/macos/NOTICE "$app/Contents/Resources/Libraries-NOTICE.txt"
cp -R "$spice/share/licenses" "$app/Contents/Resources/Libraries-licences"

icons="$(mktemp -d)/pouncelot.iconset"
mkdir "$icons"
for size in 16 32 128; do
    sips -z $size $size assets/pouncelot-128.png --out "$icons/icon_${size}x$size.png" >/dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/pouncelot.icns"

environment=
if [ -n "$test_home" ]; then
    environment="<key>LSEnvironment</key><dict><key>POUNCELOT_HOME</key><string>$test_home</string><key>INCUS_CONF</key><string>$test_home/incus</string></dict>"
fi
cat >"$app/Contents/Info.plist" <<TEXT
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Pouncelot</string>
<key>CFBundleIdentifier</key><string>io.github.pouncelot.Pouncelot</string>
<key>CFBundleExecutable</key><string>pouncelot</string>
$environment
<key>CFBundleIconFile</key><string>pouncelot</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSLocalNetworkUsageDescription</key><string>Pouncelot shows and controls the computers you add.</string>
</dict></plist>
TEXT
plutil -lint "$app/Contents/Info.plist" >/dev/null
codesign --force --sign - "$app"
otool -L "$app/Contents/MacOS/pouncelot" | tail -n +2 | awk '{print $1}' |
    grep -vE '^(/usr/lib|/System)/' && { echo "needs a library that is not part of macOS" >&2; exit 1; }
codesign --verify --strict "$app"
echo "$app"
