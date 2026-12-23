#!/usr/bin/env bash
# pacman-retry.sh: run pacman, and try again when it fails (used by the Dockerfile).
# Usage: pacman-retry <pacman arguments>
set -uo pipefail

tries=5
for ((n = 1; n <= tries; n++)); do
  pacman "$@" && exit 0
  echo "pacman failed (try ${n} of ${tries})" >&2
  ((n < tries)) && sleep $((n * 10))
done
exit 1
