#!/bin/bash
# Runs the debug build of pouncelot and stops it when this script is stopped.
# Only the process started here is ever signalled.

./target/debug/pouncelot "$@" &
CHILD_PID=$!

cleanup() {
    trap - EXIT INT TERM
    [ -n "$CHILD_PID" ] || return
    kill -TERM "$CHILD_PID" 2>/dev/null
    # Give it 5 seconds to close its devices, then force it.
    for _ in $(seq 50); do
        kill -0 "$CHILD_PID" 2>/dev/null || return
        sleep 0.1
    done
    kill -KILL "$CHILD_PID" 2>/dev/null
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

wait "$CHILD_PID"
STATUS=$?
CHILD_PID=""
exit "$STATUS"
