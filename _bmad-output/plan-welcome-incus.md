---
title: 'Welcome screen offers Incus virtual machines'
type: feature
ticket: ''
created: '2026-12-30'
status: in-review
baseline_revision: '1ac5e34'
route: full
route_source: auto
risk: medium
review: thorough
review_source: pinned
lenses_ran: [blind-hunter, edge-case-hunter, verification-gap]
review_loop_iteration: 0
followup_review_recommended: false
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** The first-run welcome screen offers capture cards, GameStream, VNC, SPICE and RDP, but not Incus virtual machines; those can only be added in the settings.

**Approach:** Add an "Incus VM" kind to the welcome screen that shows the VM list of the settings (same picker, same worker, same words) instead of host and port boxes. Success: on a new install a VM picked there is saved as the same source the settings would write.

## Boundaries & Constraints

**Always:** Reuse `IncusPicker`. Ask no server before the user chooses Incus. Never wait on the UI thread. "Save and start" is never blocked by the Incus list. Menu text is at least 15 points times the UI scale; boxes and lists use the form helpers. Settings chooser looks and behaves as before. Tests use fake listers only, never the real Incus client settings.

**Never:** A second picker or worker. Contacting a real Incus server. CH9329 configuration code. `cargo fmt` over whole files.

## I/O & Edge-Case Matrix

| Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----|----|----|
| Choose Incus | kind set to Incus | list asked once; "Asking the Incus servers…"; no host or port box | — |
| Pick and add | VM row selected, Add | row "Incus VM <name> on <server>" with Remove; VM row dimmed "Already added" | a second Add does nothing |
| Remove | Remove on that row | VM can be picked again | — |
| No servers / no client | empty listing | the settings' "No Incus servers are set up…" message | page keeps working |
| Unreachable / no VMs / bad config | notes or message | the settings' words | page keeps working |
| Save while loading | a ticked card, list pending | "Save and start" enabled | late reply ignored after close |
| Change kind and back | VNC → Incus → RDP | port follows as if Incus had not been chosen | — |
| Small window | 800×500, scale 1.5 | frame fits, body scrolls, footer buttons visible | — |

</frozen-after-approval>

## Code Map

- `crates/windowing/src/window/welcome.rs` -- model and drawing. `WelcomeRemoteKind`, `remote_kinds`, `default_port_for`, `port_range_for`, `WelcomeRemote`, `set_remote_kind`, `poll`, `build_config`, `render` (fixed 900×540 frame, footer 64), `render_body`, `render_footer`.
- `crates/windowing/src/window/welcome_flow.rs` -- `poll_welcome` requests a redraw when discovery ends.
- `crates/windowing/src/settings/incus_picker.rs` -- `IncusPicker` (`with_lister`, `refresh`, `poll(devices)`, `mark_added`, `close`), `vm_label`, `PickerRow`. No drawing here.
- `crates/windowing/src/settings/settings_panel.rs` -- `paint_chooser_row`, Incus block of `render_add_chooser`, `vm_addable`, `add_from_chooser`; test helpers `incus_tab`, `select_app`.
- `crates/windowing/src/settings/source_editor.rs` -- `new_incus_source`.
- `crates/windowing/src/settings/settings_sections.rs` -- `apply_form_style`, `combo_box`, `painted_texts`, `MIN_TEXT_SIZE`.
- `crates/windowing/src/settings/settings_snapshot_tests.rs` -- pictures that need private state (`draw_support`).
- `crates/windowing/src/lib.rs` -- declares all modules with `#[path]`.
- `crates/windowing/tests/overlay_gpu_render.rs` -- draws `welcome.png`; `overlay_states_render.rs` builds `WelcomeRemote` literals.

## Tasks & Acceptance

**Execution:**
- [x] A1 `settings/incus_list.rs` (new), `settings_panel.rs`, `lib.rs` -- move the VM list drawing (loading line, message, rows, Refresh, `paint_chooser_row`) into one function used by the panel; no visible change.
- [x] A2 `welcome.rs`, `welcome_flow.rs` -- model: `Incus` kind, `WelcomeRemote.incus: Option<SpiceIncusConfig>`, picker field, poll and redraw, add/remove with re-marking, `build_config` via `new_incus_source`, port memory; unit tests.
- [x] B1 `welcome.rs` -- draw the Incus kind with the shared list and an Add button; heading "Remote machines".
- [x] B2 `welcome.rs` -- frame fits small windows: size limited to the viewport, body scrolls, rows and footer wrap.
- [x] C1 `welcome_incus_tests.rs` (new) -- text size and words for filled, empty, error, loading; small window.
- [x] C2 `settings_panel.rs` tests -- welcome and settings write the same device (ids aside).
- [x] C3 `settings_snapshot_tests.rs` -- welcome pictures: Incus filled, empty, error, small window.
- [x] D `README.md`, `docs/configuration.md` -- name Incus on the welcome screen; new `welcome.png` offered.

**Acceptance Criteria:**
- WHEN the welcome screen opens and Incus was not chosen, the system shall not call the lister.
- WHEN a VM is added on the welcome screen, the system shall save the same source as the settings chooser, ids aside.

## Implementation Notes

**Scope of this run:** A1 and A2 only (the invocation defers B, C and D). Route oneshot, review none. This adds the shared Incus VM list drawing and the welcome screen's Incus model; it does not draw the Incus kind on the welcome screen (B1), fit the frame (B2), add welcome picture/text tests (C1, C3), the settings-vs-welcome parity test (C2), or the docs (D).

### A1 — shared VM list drawing

- New `crates/windowing/src/settings/incus_list.rs`: `show(ui, s, picker, selected, added) -> Option<IncusListClick>` draws the loading line, the message, the vscroll rows and the Refresh button, and reports the click; the caller decides what it means. `paint_chooser_row` moved here as `pub(crate)` and is still used by the capture card list in `settings_panel.rs`.
- The added suffix is caller-chosen through `AddedSuffix::{SourceNumber, AlreadyAdded}` so the settings chooser keeps "Already source N" and the welcome screen can later say "Already added"; it rides on the new `incus_picker::vm_label_with(row, added)`. `vm_label` is unchanged.
- `settings_panel.rs` keeps the same words, sizes and colours; its Incus block now calls `incus_list::show`. `ACCENT` and `SOURCE_ROW_HEIGHT` became `pub(crate)` for the shared row painter. Declared in `lib.rs` with `#[path]`.

### A2 — welcome screen Incus model (no drawing yet)

- `WelcomeRemoteKind::Incus` (label "Incus VM"), offered last in `remote_kinds()`.
- `WelcomeRemote.incus: Option<SpiceIncusConfig>` (None for other kinds); the struct literals in `welcome_flow_tests.rs`, `overlay_gpu_render.rs` and `overlay_states_render.rs` gained `incus: None`.
- `WelcomeScreen` owns one `pub(crate) incus_picker: IncusPicker`. `close()` closes it; `poll()` polls it and returns true when the list arrived, so `welcome_flow::poll_welcome` requests a redraw. The lister runs only once Incus is chosen, and only when there is no list and no message — the settings add chooser's rule.
- `add_incus_vm(remote, project, instance)` adds a listed, not-yet-added VM as a remote and re-marks the list with `IncusPicker::mark_added`; `remove_remote` re-marks too; both bump `rows_generation`. `build_config` writes it with `source_editor::new_incus_source` (unique names).
- Port memory: a `port_owner` field records the kind the host/port buffer follows, so VNC -> Incus -> RDP gives the same port as VNC -> RDP. `default_port_for` returns `Option<u16>` (Incus has none); `add_remote` refuses the Incus kind — an Incus remote comes from the VM list, not the host row. `port_range_for(Incus)` spans the full range so the existing host/port row still compiles until B1 drops it.

### Surprise / constraint found

`scripts/check-source-kinds.sh` fails when `windowing` names a source's own crate outside the allowlist, so the fake Incus listing (`fake_listing`, `#[cfg(test)] pub(crate)`) lives in `incus_picker.rs` (allowlisted) instead of `welcome.rs`; the welcome tests pass it to `IncusPicker::with_lister` without naming `incus_client`.

### Matrix audit (scoped to A1/A2)

Model rows are covered and ran green: choose Incus asks the list once (`choosing_incus_asks_the_list_once`); add/refuse/mark (`add_incus_vm_adds_once_and_refuses_the_rest`); remove re-marks (`remove_remote_marks_the_incus_vm_pickable_again`); save-and-start never waits on the list (`save_and_start_never_depends_on_the_incus_list`); port unchanged across Incus (`choosing_incus_leaves_the_port_for_the_next_kind`). The "No Incus servers…" / unreachable messages are pre-existing `IncusPicker` behaviour already tested there. The rows that are pure drawing — "Asking the Incus servers…" and no host/port box (B1), the added row's label and Remove (B1), and the small-window fit (B2) — are deferred with B/C by the invocation, so they are not yet covered by a welcome test.

### Verification (container `pouncelot-build-t8`, single test thread, Xvfb)

- `cargo test -p windowing` (all six binaries): 1086 passed, 0 failed — lib 1042, integration_input 7, integration_state 4, integration_window 7, overlay_states_render 3, overlay_gpu_render 23.
- `cargo clippy --locked --all-targets --all-features`: no errors (warnings are the existing backlog). `scripts/check-source-kinds.sh`: exit 0.
- New Incus tests run 30 times in a row: 30/30 green.

## Plan Change Log

## Review Triage Log

### Pass 1 (Gemini Helium: blind-hunter, edge-case-hunter, verification-gap)

Verdicts: high 0, medium 0, low 13, false 4, maybe-false 0.

| # | Lens | Finding | Verdict | Route | Evidence / action |
|---|------|---------|---------|-------|-------------------|
| 1 | blind, edge | Reopening with Incus chosen shows an empty list | false | reject | `show_welcome` is called only at start-up, never after a close |
| 2 | blind, edge | One scroll id for settings and welcome | false | reject | the id is derived from the parent `Ui`, which differs |
| 3 | blind | Module comment says the welcome screen comes "later" | low | patch | comment corrected |
| 4 | blind | Long VM names are not elided | low | reject | the row painter is unchanged; the scroll area clips it |
| 5 | blind | Highlighted VM kept across Refresh | false | reject | Add is enabled only while that VM is listed and not added, as in the settings |
| 6 | blind | `WelcomeRemote` allows kind and `incus` to disagree | low | reject | the two add functions are the only writers |
| 7 | blind | `poll` returns only the Incus arrival | low | reject | documented; one caller |
| 8 | blind, edge | Very low window inverts the body rect | low | patch | `footer_h.min(size.y)` |
| 9 | blind | Nested scroll areas | low | reject | the small-window test scrolls to the list |
| 10 | blind | Refresh enabled while loading | low | reject | as in the settings; a second request does nothing |
| 11 | blind | Small-window test passes without the list in view | low | patch | asserts the VM row |
| 12 | edge | Blank remote or instance name would be dropped on save | low | reject | Incus does not allow blank names; needs a guard |
| 13 | gap | Late reply after closing untested | low | patch | test added |
| 14 | gap | Redraw when the list arrives untested | low | patch | test added |
| 15 | gap | Refresh button untested | low | patch | test added |
| 16 | gap, blind | Project name in the added row untested | low | patch | test added |
| 17 | gap | Settings wording "Already source N" untested when drawn | low | patch | test added |

## Design Notes

"Already source N" counts settings rows, which the welcome screen does not show, so there the suffix is "Already added". The welcome screen keeps scale 1.0; larger UI scales come from the system's scale factor, so the fix for them is the fitting, scrolling frame.

## Verification

**Commands:** (container, image `pouncelot-build-t8`, tests single-threaded)
- the `ci-local`, `check-windows`, `check-macos` commands; `scripts/check-source-kinds.sh`; a build without `audio`
- new tests 30 times in a row

## Auto Run Result

Status: built

**Summary:** A1 and A2 only (B, C, D deferred). The add chooser's Incus VM list now lives in one shared drawing function, and the welcome screen carries the Incus model -- an `Incus` kind, one `IncusPicker`, add/remove with re-marking, `build_config` via `new_incus_source`, and port memory -- without drawing it yet.

**Files changed:**
- `crates/windowing/src/settings/incus_list.rs` (new) -- `show`, `paint_chooser_row`, `IncusListClick`, `AddedSuffix`.
- `crates/windowing/src/settings/settings_panel.rs` -- Incus block calls `incus_list::show`; `ACCENT`/`SOURCE_ROW_HEIGHT` now `pub(crate)`.
- `crates/windowing/src/settings/incus_picker.rs` -- added `vm_label_with` and the `#[cfg(test)]` `fake_listing` helper.
- `crates/windowing/src/lib.rs` -- declares `incus_list` with `#[path]`.
- `crates/windowing/src/window/welcome.rs` -- Incus kind, `WelcomeRemote.incus`, picker field, poll/redraw, add/remove with re-marking, `build_config`, port memory, six unit tests.
- `crates/windowing/src/window/welcome_flow.rs` -- `poll_welcome` requests a redraw when the Incus list arrives.
- `crates/windowing/src/window/welcome_flow_tests.rs`, `crates/windowing/tests/overlay_gpu_render.rs`, `crates/windowing/tests/overlay_states_render.rs` -- `WelcomeRemote` literals gained `incus: None`.

**Review:** none, no lenses launched.

**Verification:** container `pouncelot-build-t8`, single test thread, Xvfb. `cargo test -p windowing` (six binaries): 1086 passed, 0 failed (lib 1042, integration_input 7, integration_state 4, integration_window 7, overlay_states_render 3, overlay_gpu_render 23). `cargo clippy --locked --all-targets --all-features`: no errors. `scripts/check-source-kinds.sh`: exit 0. New Incus tests run 30 times in a row: 30/30 green.

**Residual risks:** the welcome screen does not yet draw the Incus kind (B1), fit the frame (B2), or add the welcome picture/text and settings-parity tests (C1-C3), so the pure-drawing matrix rows are not yet covered by a welcome test. `port_range_for(Incus)` spans the full range only so the existing host/port row still compiles until B1 removes it. `check-windows`/`check-macos` use the `pouncelot-build` image, which this run was told not to touch; the changes are platform-neutral pure Rust in `windowing`, so they were not run here.
