#!/bin/bash
# Test harness for pouncelot with proper process management
# Usage: ./run_test.sh [duration_seconds] [config_path] [screenshot_path]

DURATION=${1:-5}
CONFIG_PATH=${2:-"~/.config/pouncelot/config.yaml"}
SCREENSHOT_PATH=${3:-""}

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
BIN="$SCRIPT_DIR/target/release/pouncelot"
LOG_FILE="${4:-"$SCRIPT_DIR/out.log"}"

if [ ! -f "$BIN" ]; then
    echo "ERROR: Binary not found at $BIN. Run 'cargo build --release' first."
    exit 1
fi

echo "Starting pouncelot for ${DURATION}s (PID will be logged)"
echo "Log: $LOG_FILE"

# Start process with explicit group management
POUNCELOT_PID=$!
export POUNCELOT_CONFIG="$CONFIG_PATH"
RUST_LOG=debug "$BIN" > "$LOG_FILE" 2>&1 &
POUNCELOT_PID=$!

# Record PID for cleanup trap
trap "kill -TERM $POUNCELOT_PID 2>/dev/null; wait $POUNCELOT_PID 2>/dev/null" EXIT INT TERM

# Wait for specified duration
sleep "$DURATION"

# Take screenshot if path provided
if [ -n "$SCREENSHOT_PATH" ]; then
    echo "Sending screenshot command to: $SCREENSHOT_PATH"
    # Send command via stdin
    kill -0 $POUNCELOT_PID 2>/dev/null && echo "screenshot $SCREENSHOT_PATH" | head -1 &
    sleep 2  # Give it time to capture
fi

# Graceful shutdown
kill -TERM $POUNCELOT_PID 2>/dev/null
wait $POUNCELOT_PID 2>/dev/null
EXIT_CODE=$?

echo "pouncelot exited with code: $EXIT_CODE"
echo "Log saved to: $LOG_FILE"
