#!/bin/bash
# Wrapper script for project-x that ensures clean shutdown on kill.
# When killed, this script waits for the child process to exit,
# then cleans up any remaining project-x processes.

exec ./target/debug/project-x "$@" &
CHILD_PID=$!

# Set up trap to clean up orphaned processes when we die
cleanup() {
    sleep 1
    # Kill any project-x processes that survived (orphaned children)
    for pid in $(pgrep -f "project-x" 2>/dev/null); do
        if [ "$pid" != "$CHILD_PID" ] && [ "$pid" != "$$" ]; then
            kill -9 "$pid" 2>/dev/null
        fi
    done
}
trap cleanup EXIT INT TERM

wait $CHILD_PID 2>/dev/null
