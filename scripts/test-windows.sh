#!/usr/bin/env bash
# Builds the tests for Windows, copies them to a Windows computer over SSH and
# runs them there: scripts/test-windows.sh user@host
# Uses only the folder pouncelot-test in that user's home folder.
set -euo pipefail

host="${1:?usage: test-windows.sh user@host}"
here="$(cd "$(dirname "$0")" && pwd)"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$here/../target/windows}" CARGO_PROFILE_DEV_DEBUG=0
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

"$here/cargo-windows.sh" test --locked --workspace --no-run \
    --message-format json-render-diagnostics > "$work/build.json"
mkdir "$work/tests"
jq -r 'select(.executable != null) | .executable' "$work/build.json" |
    xargs -d '\n' cp -t "$work/tests"
"$here/windows-dlls.sh" "$work"/tests/*.exe > "$work/dlls"

ssh "$host" 'powershell -NoProfile -Command "New-Item -ItemType Directory -Force pouncelot-test\tests | Out-Null; Remove-Item pouncelot-test\tests\*.exe; (Get-ChildItem pouncelot-test\tests).Name"' |
    tr -d '\r' > "$work/there"
# The DLLs are large and rarely change: only the missing ones are sent.
while read -r dll; do
    grep -qxF "$(basename "$dll")" "$work/there" || cp "$dll" "$work/tests/"
done < "$work/dlls"
tar -C "$work" -cf - tests -C "$here" run-tests.ps1 | gzip -1 |
    ssh "$host" 'tar -xzf - -C pouncelot-test'
ssh "$host" 'powershell -NoProfile -ExecutionPolicy Bypass -File pouncelot-test\run-tests.ps1'
