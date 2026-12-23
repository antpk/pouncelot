#!/usr/bin/env bash
# Copies this working tree to a Mac over SSH and runs cargo there:
#   scripts/test-macos.sh user@host [cargo arguments; default: test --workspace]
# Uses only the folder pouncelot-dev in that user's home folder: the Rust,
# libraries and builds live there (see build-macos-libs.sh, cargo-macos.sh).
set -euo pipefail

host="${1:?usage: test-macos.sh user@host [cargo arguments]}"
shift
[ $# -gt 0 ] || set -- test --locked --workspace -- --test-threads=1
cd "$(dirname "$0")/.."
list="$(mktemp)"
trap 'rm -f "$list"' EXIT

# Tracked and new files, submodules included, but nothing ignored or deleted.
{
    git ls-files --recurse-submodules
    git ls-files --others --exclude-standard
} | grep -vE '^(_bmad|docs/|spike-)' | while IFS= read -r file; do
    if [ -f "$file" ]; then printf '%s\n' "$file"; fi
done | sort -u >"$list"
rsync -a --files-from="$list" ./ "$host:pouncelot-dev/src/"
# Remove what an earlier copy left behind.
ssh "$host" 'cd pouncelot-dev/src && cat >../src.list && find . -type f | sed "s#^\./##" |
    LC_ALL=C sort >../src.now && LC_ALL=C sort ../src.list | LC_ALL=C comm -13 - ../src.now |
    while IFS= read -r file; do rm -f "$file"; done' <"$list"

printf -v arguments ' %q' "$@"
# caffeinate keeps the Mac awake for as long as cargo runs.
ssh "$host" "cd pouncelot-dev/src && { caffeinate -i -w \$\$ >/dev/null 2>&1 & } &&
    CARGO_PROFILE_DEV_DEBUG=0 exec nice -n 10 scripts/cargo-macos.sh$arguments"
