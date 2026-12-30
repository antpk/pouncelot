#!/usr/bin/env bash
# Builds the Windows download on Linux: a zip with one folder that runs from
# anywhere, with nothing to install. See cargo-windows.sh for what it needs.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/windows}"
libs="$("$here/fetch-windows-libs.sh")"

"$here/cargo-windows.sh" build --locked --release -p cli_interface
exe="$CARGO_TARGET_DIR/x86_64-pc-windows-gnullvm/release/pouncelot.exe"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' crates/cli_interface/Cargo.toml | head -1)"
name="pouncelot-$version-windows-x86_64"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
folder="$work/$name"
mkdir -p "$folder/licenses"
cp "$exe" "$folder/"
"$here/windows-dlls.sh" "$exe" > "$work/dlls"
xargs -d '\n' cp -t "$folder" < "$work/dlls"
cp LICENSE "$folder/licenses/Pouncelot.txt"
cp -r "$libs/share/licenses" "$folder/licenses/libraries"
cp licenses/spice-gtk/NOTICE "$folder/licenses/spice-gtk.txt"
cat > "$folder/README.txt" <<'TEXT'
Pouncelot for Windows

See and control your other computers in one window.
For Windows 11. Windows 10 should work, but has not been tried.

Unpack the whole folder, then start pouncelot.exe.

Windows may say "Windows protected your PC", because this program is not
signed: choose "More info", then "Run anyway".

Sources: VNC, GameStream (Sunshine), SPICE, Incus and Windows Remote
Desktop (RDP). Capture cards do not work on Windows yet.

What a person has tried on Windows: VNC and GameStream pictures, and Incus
virtual machines with sound in a Windows 11 virtual machine. Not tried:
SPICE servers, RDP and GameStream sound.

For Incus, set up the Incus client on this computer first
(incus remote add). SPICE and RDP: connect only to machines you trust.

Settings and the log (pouncelot.log) are in %LOCALAPPDATA%\Pouncelot
To remove Pouncelot, delete this folder and that one.

Help: https://github.com/antpk/pouncelot
TEXT
sed -i 's/$/\r/' "$folder/README.txt"

rm -f "$name.zip"
python3 - "$work" "$name" <<'PY'
import pathlib, sys, zipfile
work, name = pathlib.Path(sys.argv[1]), sys.argv[2]
with zipfile.ZipFile(f"{name}.zip", "w", zipfile.ZIP_DEFLATED) as out:
    for path in sorted((work / name).rglob("*")):
        if path.is_file():
            out.write(path, path.relative_to(work))
PY
echo "$name.zip: $(du -h "$name.zip" | cut -f1), $(wc -l < "$work/dlls") DLLs"
