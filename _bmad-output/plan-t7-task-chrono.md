---
title: 'Remove the chrono dependency (T7 item 3.4)'
type: chore
ticket: 'T7'
created: '2026-12-28'
status: built
baseline_revision: '9bb118c'
route: 'oneshot'
route_source: 'pinned'
risk: 'low'
review: 'none'
review_source: 'pinned'
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: ['AGENTS.md', '_bmad-output/plan-t7-update-libraries.md']
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** `chrono` is a direct dependency of two crates but is used exactly once: `crates/core_pipeline/src/telemetry.rs:173`, behind the `telemetry` feature, formats the current UTC time as `%Y-%m-%dT%H:%M:%S%.3fZ`. `crates/input_forwarder/Cargo.toml:13` declares it and never uses it. T7 item 3.4 removes the dependency.

**Approach:** Delete both `Cargo.toml` lines, replace the single format call with a small private hand-written UTC formatter over `std::time::SystemTime` (no new dependency), and unit-test it against known epoch values. The `Cargo.lock` change belongs in the commit.

</intent-contract>

## Implementation Notes

Oneshot: the change is ~60 lines in three files plus the lock; the parent plan `_bmad-output/plan-t7-update-libraries.md` (Design Note 10) already did the research — do not edit that file. Findings: no feature in `crates/core_pipeline/Cargo.toml` lists `dep:chrono` or `chrono` (the `telemetry` feature is `telemetry = []`); chrono is a plain unconditional dep, used only at telemetry.rs:173. In `Cargo.lock`, only `core_pipeline` and `input_forwarder` list chrono as a dependency, so the chrono package entry leaves the lock with this change. Test epoch values (ms since 1970-01-01 UTC): 0; 2028-02-29T12:34:56.789Z = 1835440496789; 2100-02-28T23:59:59.999Z = 4107542399999 and 2100-03-01T00:00:00.000Z = 4107542400000 (2100 is not a leap year); 2027-12-31T23:59:59.999Z = 1830297599999; pre-epoch -500 ms = 1969-12-31T23:59:59.500Z (must not panic). Surprises: the first civil-date draft used Hinnant's 1461 instead of 1460 day constant (u32 underflow, caught by the tests); the first batch of epoch constants came from a Python helper that passed milliseconds into datetime's microsecond slot (caught by the same tests).

## Plan Change Log

(empty)

## Review Triage Log

(empty)

## Verification

**Commands:**
- `make -n test` shows the podman command; run it with the image name replaced by `pouncelot-build-public` (do not build, retag or delete images) for `cargo test -p core_pipeline --all-features -- --test-threads=1` -- expected: all tests pass, including the new timestamp tests.
- Same podman invocation for `cargo check -p input_forwarder -p core_pipeline` (no features) -- expected: compiles, chrono gone from the tree.

## Auto Run Result

Status: built

Summary: removed the `chrono` dependency (T7 item 3.4). The unused `input_forwarder` declaration and the `core_pipeline` declaration are gone; the single use in `compute_report()` now calls a private hand-written UTC formatter over `std::time::SystemTime` that produces the identical `%Y-%m-%dT%H:%M:%S%.3fZ` text (milliseconds cut off, pre-epoch times handled without panicking, no unwrap). `Cargo.lock` loses chrono plus its now-unneeded `iana-time-zone` and `iana-time-zone-haiku` entries.

Files changed:
- `crates/input_forwarder/Cargo.toml` -- deleted the unused chrono dependency line.
- `crates/core_pipeline/Cargo.toml` -- deleted the chrono dependency line (no feature listed `dep:chrono`).
- `crates/core_pipeline/src/telemetry.rs` -- replaced the chrono format call with `format_utc_timestamp_millis()` + `civil_from_days()` (Hinnant civil-date algorithm), added two unit tests (known epoch values incl. leap day 2028-02-29, non-leap 2100, last millisecond of a year; pre-epoch no-panic).
- `Cargo.lock` -- chrono and iana-time-zone entries removed.
- `_bmad-output/plan-t7-task-chrono.md` -- this plan.

Review: none, no lenses launched.

Verification performed (podman, image `pouncelot-build-public`, commands from `make -n test`):
- `cargo test -p core_pipeline --all-features -- --test-threads=1` -- `test result: ok. 120 passed; 0 failed; 1 ignored` (lib), 4 passed (integration), doc-tests ok.
- `cargo check -p input_forwarder -p core_pipeline` (no features) -- `Finished dev profile` success.
- `grep -c chrono Cargo.lock` -- 0.

Residual risks: none known. Timestamp text was verified only by unit tests against known epoch values, not against a live chrono run; the format shape and truncation semantics match the removed chrono call.
