#!/bin/bash
# Test harness for project-x with proper process management
# Usage: ./run_test.sh [duration_seconds] [config_path] [screenshot_path]

DURATION=${1:-5}
CONFIG_PATH=${2:-"~/.config/project-x/config.yaml"}
SCREENSHOT_PATH=${3:-""}

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
BIN="$SCRIPT_DIR/target/release/project-x"
LOG_FILE="${4:-"$SCRIPT_DIR/out.log"}"

if [ ! -f "$BIN" ]; then
    echo "ERROR: Binary not found at $BIN. Run 'cargo build --release' first."
    exit 1
fi

echo "Starting project-x for ${DURATION}s (PID will be logged)"
echo "Log: $LOG_FILE"

# Start process with explicit group management
PROJECT_X_PID=$!
export PROJECT_X_CONFIG="$CONFIG_PATH"
RUST_LOG=debug "$BIN" > "$LOG_FILE" 2>&1 &
PROJECT_X_PID=$!

# Record PID for cleanup trap
trap "kill -TERM $PROJECT_X_PID 2>/dev/null; wait $PROJECT_X_PID 2>/dev/null" EXIT INT TERM

# Wait for specified duration
sleep "$DURATION"

# Take screenshot if path provided
if [ -n "$SCREENSHOT_PATH" ]; then
    echo "Sending screenshot command to: $SCREENSHOT_PATH"
    # Send command via stdin
    kill -0 $PROJECT_X_PID 2>/dev/null && echo "screenshot $SCREENSHOT_PATH" | head -1 &
    sleep 2  # Give it time to capture
fi

# Graceful shutdown
kill -TERM $PROJECT_X_PID 2>/dev/null
wait $PROJECT_X_PID 2>/dev/null
EXIT_CODE=$?

echo "project-x exited with code: $EXIT_CODE"
echo "Log saved to: $LOG_FILE"
