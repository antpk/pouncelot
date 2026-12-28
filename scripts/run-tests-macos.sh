#!/bin/bash
# Runs on a Mac, after `scripts/cargo-macos.sh test --workspace --no-run` wrote
# its messages to a log: scripts/run-tests-macos.sh LOG. Runs the test programs
# named there, three at a time, each single-threaded with five minutes at most
# and away from the real settings. Logs go to $POUNCELOT_DEV/logs.
set -uo pipefail

dev="${POUNCELOT_DEV:-$HOME/pouncelot-dev}"
source="$(cd "$(dirname "$0")/.." && pwd)"
export logs="$dev/logs" homes="$dev/test-home" source
rm -rf "$logs" "$homes"
mkdir -p "$logs" "$homes"

run_one() {
    name="$(basename "$1")"
    # The package folder is where cargo would start it: found by its name.
    folder="$(cd "$source" && ls -d */tests/"${name%-*}.rs" crates/*/tests/"${name%-*}.rs" 2>/dev/null | head -1 | cut -d/ -f1-2)"
    folder="${folder#crates/}"
    [ -n "$folder" ] || folder="$(cd "$source" && ls -d "${name%-*}" "crates/${name%-*}" "$(echo "${name%-*}" | tr _ -)" "crates/$(echo "${name%-*}" | tr _ -)" 2>/dev/null | head -1)"
    [ -n "$folder" ] || folder="crates/cli_interface" # pouncelot
    mkdir -p "$homes/$name"
    cd "$source/$folder" || exit 1
    POUNCELOT_HOME="$homes/$name" CARGO_MANIFEST_DIR="$source/$folder" \
        perl -e 'alarm 300; exec @ARGV' "$1" --test-threads=1 --nocapture >"$logs/$name" 2>&1
    code=$?
    echo "$name exit=$code $(grep '^test result' "$logs/$name" | tail -1)"
    grep -E '^    [a-z_0-9:]+$' "$logs/$name" | sort -u
    # Drawing tests pass without drawing when there is no graphics device.
    if grep -q 'no wgpu adapter' "$logs/$name"; then
        echo "$name: drawing tests were skipped, no graphics device"
        return 1
    fi
    return "$code"
}
export -f run_one
# Cargo may colour its messages and name the programs from the source folder.
programs="$(sed $'s/\x1b\\[[0-9;]*m//g' "$1" | sed -n 's/^ *Executable .*(\(.*\))$/\1/p' |
    sed "s#^\([^/]\)#$source/\1#")"
if [ -z "$programs" ]; then
    echo "no test programs named in $1" >&2
    exit 1
fi
echo "$programs" | xargs -P 3 -I{} bash -c 'run_one {}'
