#!/bin/bash
# Fails when code outside the listed files asks which kind a source is, or
# uses a source's own crate. Everything else asks ConfigDevice::caps() or goes
# through SourceDriver, so that a new kind of source does not need changes all
# over the app.
set -euo pipefail
cd "$(dirname "$0")/.."

# Every folder and file named below must exist. A moved or renamed one would
# otherwise leave a list, or the search itself, silently matching nothing.
missing=0
allow() { # folders (ending in /) and files; prints the pattern that allows them
	local path pattern=''
	for path in "$@"; do
		if [ ! -e "$path" ]; then
			echo "check-source-kinds.sh: $path does not exist" >&2
			return 1
		fi
		[[ $path == */ ]] || path="$path:"
		pattern+="|${path//./\\.}"
	done
	printf '^(%s)' "${pattern#|}"
}

# The config itself, its validation, the editors and labels, and the one list
# of drivers.
kinds=$(allow crates/pouncelot-config/src/ \
	crates/device_manager/src/config.rs \
	crates/windowing/src/settings/{settings_panel,source_editor,sources_list}.rs \
	crates/cli_interface/src/feeds/{drivers,*_feed}.rs) || missing=1
# The parts of a driver, their tests, pairing (the command and the panel), the
# check of a certificate, the Incus list in the settings, the log (which hides
# RDP login secrets) and the shutdown (which waits for Incus consoles).
crates=$(allow crates/cli_interface/src/startup/{cli_commands,log_setup,shutdown}.rs \
	crates/cli_interface/src/feeds/{*_feed,incus_wait}.rs \
	crates/cli_interface/src/tests/{incus_start_tests,*_e2e_tests}.rs \
	crates/windowing/src/settings/{certificate_check,incus_picker,remote_editor,settings_panel}.rs \
	crates/windowing/src/input/{gamestream_sink,vnc_keysym}.rs) || missing=1
# What is searched. The * also matches /, so it reaches the folders in src/.
searched=()
for crate in cli_interface windowing device_manager pouncelot-config; do
	searched+=("crates/$crate/src/*.rs")
done
for pattern in "${searched[@]}"; do
	if [ -z "$(git ls-files -- "$pattern")" ]; then
		echo "check-source-kinds.sh: nothing to search in $pattern" >&2
		missing=1
	fi
done
[ "$missing" -eq 0 ] || exit 1

failed=0
check() { # what to look for, files where it is fine, what to say
	local found
	local status=0
	found=$(git grep -nE "$1" -- "${searched[@]}") || status=$?
	# 1 is "nothing found"; anything above is a search that did not work.
	[ "$status" -le 1 ] || exit "$status"
	found=$(grep -vE "$2" <<<"$found" || true)
	if [ -n "$found" ]; then
		printf '%s:\n%s\n\n' "$3" "$found"
		failed=1
	fi
}
check 'SourceKind::' "$kinds" 'Asks which kind a source is (use ConfigDevice::caps(), or add the file to this script)'
check '\b(gamestream|vnc|spice|incus|rdp)_client::' "$crates" "Uses a source's own crate (go through SourceDriver)"
exit $failed
