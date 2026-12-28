#!/bin/bash
# Fails when code outside the listed files asks which kind a source is, or
# uses a source's own crate. Everything else asks ConfigDevice::caps() or goes
# through SourceDriver, so that a new kind of source does not need changes all
# over the app.
set -euo pipefail
cd "$(dirname "$0")/.."

# The config itself, its validation, the editors and labels, and the one list
# of drivers.
kinds='^crates/(pouncelot-config/src/|device_manager/src/config\.rs|windowing/src/settings/(settings_panel|source_editor|sources_list)\.rs|cli_interface/src/feeds/(drivers|[a-z]+_feed)\.rs)'
# The parts of a driver, their tests, pairing (the command and the panel), the
# check of a certificate, the Incus list in the settings, the log (which hides
# RDP login secrets) and the shutdown (which waits for Incus consoles).
crates='^crates/(cli_interface/src/startup/(cli_commands|log_setup|shutdown)\.rs|cli_interface/src/feeds/([a-z]+_feed|incus_wait)\.rs|cli_interface/src/tests/(incus_start_tests|[a-z]+_e2e_tests)\.rs|windowing/src/settings/(certificate_check|incus_picker|remote_editor|settings_panel)\.rs|windowing/src/input/(gamestream_sink|vnc_keysym)\.rs)'

failed=0
check() { # what to look for, files where it is fine, what to say
	local found
	local status=0
	found=$(git grep -nE "$1" -- 'crates/cli_interface/src/*.rs' 'crates/windowing/src/*.rs' 'crates/device_manager/src/*.rs' 'crates/pouncelot-config/src/*.rs') || status=$?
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
