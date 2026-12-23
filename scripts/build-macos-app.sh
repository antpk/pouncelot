#!/bin/bash
# Runs on a Mac. Builds Pouncelot.app in $POUNCELOT_DEV: scripts/build-macos-app.sh [--test]
# With --test the build is quicker (less optimised), and settings and log stay in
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

"$here/cargo-macos.sh" build --locked --release -p cli_interface
version="$(sed -n 's/^version = "\(.*\)"/\1/p' cli_interface/Cargo.toml | head -1)"

app="$dev/Pouncelot.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$target/release/pouncelot" "$app/Contents/MacOS/pouncelot"
cp LICENSE "$app/Contents/Resources/Pouncelot-LICENSE.txt"

icons="$(mktemp -d)/pouncelot.iconset"
mkdir "$icons"
for size in 16 32 128; do
    sips -z $size $size assets/pouncelot-128.png --out "$icons/icon_${size}x$size.png" >/dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/pouncelot.icns"

# An app has no terminal, so its log goes to a file.
cat >"$app/Contents/MacOS/start" <<TEXT
#!/bin/bash
home="${test_home:-\$HOME/Library/Application Support/pouncelot}"
${test_home:+export POUNCELOT_HOME="\$home"}
mkdir -p "\$home"
export RUST_LOG="\${RUST_LOG:-info}"
exec "\$(dirname "\$0")/pouncelot" "\$@" 2>"\$home/pouncelot.log"
TEXT
chmod +x "$app/Contents/MacOS/start"

cat >"$app/Contents/Info.plist" <<TEXT
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Pouncelot</string>
<key>CFBundleIdentifier</key><string>io.github.pouncelot.Pouncelot</string>
<key>CFBundleExecutable</key><string>start</string>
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
codesign --force --sign - "$app/Contents/MacOS/pouncelot"
codesign --force --sign - "$app"
otool -L "$app/Contents/MacOS/pouncelot" | tail -n +2 | awk '{print $1}' |
    grep -vE '^(/usr/lib|/System)/' && { echo "needs a library that is not part of macOS" >&2; exit 1; }
echo "$app"
