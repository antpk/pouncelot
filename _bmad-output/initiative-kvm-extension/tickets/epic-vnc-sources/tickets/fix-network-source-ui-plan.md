---
title: 'Network source UI fixes'
type: bugfix
created: '2026-12-22'
status: in-progress
baseline_revision: '1896bc5'
route: full
route_source: pinned
risk: medium
review: ''
context: [AGENTS.md, _bmad-output/initiative-kvm-extension/tickets/epic-vnc-sources/epic-vnc-sources.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** The owner's test of the VNC sources on my-desktop found five faults in the screens around them:

1. The "No sources — press F12 to add one" hint is drawn over the welcome page.
2. The welcome page offers capture cards and GameStream, but not VNC.
3. Pasting into a text field does nothing.
4. The settings panel goes very dark once a VNC source is not live.
5. A VNC source without a saved password shows "Stream failed: no password saved for this source", as if something broke, instead of asking for the password.

**Approach:**

- **1 and 4 share a cause.** `Overlay::render` paints with `ctx.layer_painter` in `Order::Foreground`. egui paints layers that are not registered Areas *after* every Area of the same Order (egui `layers.rs`, `GraphicLayers::drain`), so the whole overlay, its full-screen not-live dim included, lands on top of the panel and the welcome page. Move the overlay and edge-indicator layers to `Order::Middle`. The transient notice must stay readable over an open panel ("Settings updated from another window"), so it gets its own layer in `Order::Tooltip`. The hint is also switched off while the welcome page is open, so it cannot shine through the backdrop.
- **2.** The welcome page's remote row gets a kind choice: "Sunshine / GameStream" or "VNC".
- **3.** Nothing in the app reads or writes the system clipboard: `route_panel_key` never makes an `egui::Event::Paste`, and egui's copy commands are ignored. Add a small clipboard module (crate `arboard`, X11 and Wayland data-control) whose blocking calls run on a worker thread, and wire paste, copy and cut for the panel and the welcome page.
- **5.** A new status, `NetworkFeedStatus::PasswordNeeded`, replaces "Stream failed" for a missing password, with a centred request naming the settings key. No connection is attempted (already so) and the feed stays parked until a password is saved (story 9.2 row P). A host that wants a password from a source set to "No password" gets the same treatment. Opening the settings panel in that state goes straight to that source.

## Boundaries & Constraints

**Always:**
- INV-1 — no clipboard call on the winit thread. The event loop only does `try_send`/`try_recv`.
- INV-3 — clipboard text may be a password: never log it, never put it in a type that derives `Debug` output of the content, never in a status.
- A pasted text that arrives after the panel or welcome page closed is dropped. It never reaches the KVM target or a later-opened panel.
- Capture-card and GameStream statuses, and every overlay element with no modal open, look as before.
- Library crates log with `log`; no `unwrap()` in production code; one file per module; dependencies go in `windowing/Cargo.toml`.

**Never:**
- Sharing the clipboard with the remote machine.
- Saving a typed password by itself when the config is saved.
- Any CH9329 code. `cargo fmt` over whole files.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected | Error handling |
|----|----------|---------------|----------|----------------|
| A1 | Panel over a failed feed | Panel open, status not live, dim settled | Panel pixels identical to the same panel with no status set | — |
| A2 | Panel over an error overlay | Panel open, capture error showing | Panel drawn above the red-border dim | — |
| A3 | Notice with panel open | `show_notice` while the panel is open | Notice readable on top of the panel | — |
| A4 | No modal | Any overlay state | Same picture as before | — |
| B1 | First run | Welcome open, no devices | Hint not drawn | — |
| B2 | Skip | Welcome closed with Skip, no devices | Hint drawn again | — |
| C1 | Add VNC on the welcome page | Kind VNC, host typed, Add | Row "VNC host:port"; saved config has a `vnc` block that passes `validate_all` | Blank host refused, buffer kept |
| C2 | Port follows the kind | Port still the old kind's default | Switching kind sets the new default (47989 / 5900) | An edited port is kept |
| C3 | Same host twice | GameStream and VNC on one host | Unique names | — |
| D1 | Paste | Ctrl+V or Shift+Insert in a focused field | Clipboard text inserted at the cursor; no "v" typed | Empty or non-text clipboard: nothing happens |
| D2 | Trailing newline | Clipboard "host\n" | "host": trailing CR/LF removed before the event | — |
| D3 | Copy, cut | Ctrl+C / Ctrl+Insert, Ctrl+X / Shift+Delete on a selection | Clipboard holds the text; cut removes it | A masked password field copies nothing (egui) |
| D4 | Stuck clipboard owner | The read never returns | UI keeps running; a new paste after 3 s starts a fresh worker | One warning, no content |
| D5 | Paste, then close | Panel closes before the reply | Text dropped | — |
| D6 | No display server or clipboard | `arboard` fails to open | Paste does nothing; app unaffected | One warning |
| E1 | Password login, none saved | `login: password` or `apple`, store empty | Pill "Waiting for a password"; centred "This source needs a password — press F12 to enter it"; parked | — |
| E2 | Login none, host wants one | vnc-rs `NoPassword` | Same as E1 | — |
| E3 | Wrong password | Host refuses | "Login refused — check the password", unchanged | — |
| E4 | Open settings while waiting | F12 in E1 or E2 | Sources section, that source selected | Source not in the config: first source, as today |
| E5 | Password saved | Save password now | Feed retries at once (row P); request gone | — |
| E6 | Source changes login kind | Login none → password, saved | Existing live-apply behaviour; no new path | — |

</frozen-after-approval>

## Code Map

- `windowing/src/overlay.rs` — `render` (`:870`), `render_not_live_dim`, `render_no_sources` (`:943`, model for the centred request), `render_notice` (`:975`), `network_status_color` (`:240`), spinner states (`:856`), `render_active_edges` (`:1282`), tests (`:1707`, `:2209`).
- `windowing/src/network_status.rs` — `NetworkFeedStatus`, `display`.
- `windowing/src/window.rs` — `route_panel_key` (`:972`), `open_settings_panel` (`:753`), `sync_top_bar` (`:1317` `set_no_sources`), `run_ui` call (`:3534`), `about_to_wait` polls (`:4660`), tests (`:5254`, `:7680`, `:7782`).
- `windowing/src/settings_panel.rs` — `open` (`:337`), `select_source` (`:1360`), `egui_key` (`:2024`).
- `windowing/src/welcome.rs` — `WelcomeRemote`, `add_remote`, `build_config` (`:240`), `render_body` remote row.
- `windowing/src/source_editor.rs` — `new_remote_source` (`:406`), `new_vnc_source` (`:425`).
- `vnc_client/src/driver.rs` — `map_connect_error` (`:559`); `VncError` in `vnc_client/src/lib.rs`.
- `cli_interface/src/vnc_feed.rs` — `session_end_action` (`:73`), `missing_password_action` (`:104`), tests.
- `windowing/tests/overlay_gpu_render.rs` — offscreen pixel tests.

## Tasks & Acceptance

- [ ] **1. Layers and hint** (`overlay.rs`, `window.rs`): A1-A4, B1-B2. Tests: a GPU test in `overlay_gpu_render.rs` that renders the panel with and without a settled not-live dim and compares a rectangle inside the panel; a unit test on the hint with the welcome page open and after Skip.
- [ ] **2. Password request** (`network_status.rs`, `overlay.rs`, `vnc_client` `VncError::PasswordRequired`, `vnc_feed.rs`, `window.rs`): E1-E5. The centred request is drawn from the status; `capture_problem` wins if both are set. Tests: driver mapping, both decision functions, display text, F12 selection.
- [ ] **3. Welcome page VNC** (`welcome.rs`): C1-C3 with tests. Text: "Remote PCs (Sunshine / GameStream, VNC)"; the intro line says "remote machines".
- [ ] **4. Clipboard** (new `windowing/src/clipboard.rs`, `windowing/Cargo.toml`, `window.rs`): D1-D6. A trait with a fake backend for tests; the worker owns the `arboard::Clipboard` for its whole life, since on X11 the owner must stay alive to serve what was copied. Key handling follows egui-winit: a paste, copy or cut chord sends that event and no `Key` event. Copy commands come from `full_output.platform_output.commands`.

**Acceptance:** all tests pass single-threaded; clippy has no errors; snapshot PNGs of the panel over a failed feed and of the welcome page look right.

## Verification

- `~/.cache/pouncelot-dev/ptest.sh` and `rest.sh`; main has 1413 passed.
- `OVERLAY_SNAPSHOT_DIR=<dir>` GPU tests, PNGs checked by eye.
- Real clipboard: an X11 round trip on Xvfb :99, and Wayland on a private headless `kwin_wayland --virtual`, never the owner's session.
- Owner, on my-desktop: paste into Host in Desktop Mode; add a VNC source with no password.

## Change Log
