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

# Prints why the tests in a log failed. With --test-threads=1 --nocapture there
# is no captured "failures:" block, so a failed test's panic message and its own
# output stand between its "test <name> ... " line and the next test's line, the
# "test result" line or the "failures:" list; those lines are printed for the
# failed tests only (the names in the log's "failures:" list). A part always
# keeps its "test <name> ... " header line plus the last 59 lines of the part,
# so 60 per test and 300 per program at most. A program that died before
# finishing -- a crash, an abort, the five minute alarm -- leaves no
# "test result" line: the last 80 lines of its log are printed instead, as they
# are whenever no such part is found. The whole report is echoed in one piece, since programs run in parallel.
failure_report() {
    log="$1"
    if ! grep -q '^test result:' "$log"; then
        tail -n 80 "$log"
        return
    fi
    parts="$(awk '
        NR==FNR {
            if ($0 ~ /^failures:$/) { inflist = 1; next }
            if (inflist && $0 ~ /^    [^ ]/) { failed[substr($0, 5)] = 1; next }
            if (inflist && $0 ~ /^$/) { next }
            if (inflist) { inflist = 0 }
            next
        }
        function flush(    count, room, first, i) {
            count = (n > 60) ? 60 : n
            room = 300 - total
            if (count > room) count = room
            if (count <= 0) return
            print buf[0]; total++ # the header line is always kept
            first = n - (count - 1)
            if (first < 1) first = 1
            for (i = first; i < n; i++) { print buf[i]; total++ }
        }
        {
            if (cap) {
                # A part ends at the next test header, the result line or the
                # failures list -- not at a FAILED line, which a test may print
                # itself; the ending line is not part of the report, but it can
                # itself start the next failed part.
                if ($0 ~ /^test .* \.\.\./ || $0 ~ /^test result:/ || $0 ~ /^failures:$/) {
                    flush()
                    cap = 0
                    if ($1 == "test" && ($2 in failed) && index($0, " ... ")) {
                        delete buf; cap = 1; n = 0; buf[n++] = $0
                    }
                    next
                }
                buf[n++] = $0
                next
            }
            if ($1 == "test" && ($2 in failed) && index($0, " ... ")) {
                delete buf; cap = 1; n = 0; buf[n++] = $0
            }
        }
        END { if (cap) flush() }
    ' "$log" "$log")"
    if [ -n "$parts" ]; then
        printf '%s\n' "$parts"
    else
        tail -n 80 "$log"
    fi
}

run_one() {
    name="$(basename "$1")"
    # The package folder is where cargo would start it: found by its name.
    folder="$(cd "$source" && ls -d crates/*/tests/"${name%-*}.rs" 2>/dev/null | head -1 | cut -d/ -f1,2)"
    [ -n "$folder" ] || folder="$(cd "$source" && ls -d "crates/${name%-*}" "crates/$(echo "${name%-*}" | tr _ -)" 2>/dev/null | head -1)"
    [ -n "$folder" ] || folder=crates/cli_interface # pouncelot
    mkdir -p "$homes/$name"
    cd "$source/$folder" || exit 1
    POUNCELOT_HOME="$homes/$name" CARGO_MANIFEST_DIR="$source/$folder" \
        perl -e 'alarm 300; exec @ARGV' "$1" --test-threads=1 --nocapture >"$logs/$name" 2>&1
    code=$?
    echo "$name exit=$code $(grep '^test result' "$logs/$name" | tail -1)"
    grep -E '^    [a-z_0-9:]+$' "$logs/$name" | sort -u
    if [ "$code" -ne 0 ]; then
        report="$(failure_report "$logs/$name")"
        [ -n "$report" ] && printf '%s\n' "$report"
    fi
    # Drawing tests pass without drawing when there is no graphics device.
    if grep -q 'no wgpu adapter' "$logs/$name"; then
        echo "$name: drawing tests were skipped, no graphics device"
        return 1
    fi
    return "$code"
}
export -f run_one
export -f failure_report
# Cargo may colour its messages and name the programs from the source folder.
programs="$(sed $'s/\x1b\\[[0-9;]*m//g' "$1" | sed -n 's/^ *Executable .*(\(.*\))$/\1/p' |
    sed "s#^\([^/]\)#$source/\1#")"
if [ -z "$programs" ]; then
    echo "no test programs named in $1" >&2
    exit 1
fi
echo "$programs" | xargs -P 3 -I{} bash -c 'run_one {}'
