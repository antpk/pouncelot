---
title: 'Link and Emma: shared cat helper, network pill cat, centred-panel cats'
type: feature
ticket: ''
created: '2026-12-30'
status: in-progress
baseline_revision: '5b694e89f388bcc0d1ef4c6186d86890cfea7191'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: ['AGENTS.md', '_bmad-output/plan-cats-in-the-app.md']
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** The parent plan `_bmad-output/plan-cats-in-the-app.md` freezes the cat feature (Link while waiting/connecting, Emma on failure); this task implements its first three code items: the shared PNG-to-texture helper, the cat in the bottom-left network pill, and the cat above the text in the two centred panels (error overlay, capture problem).

**Approach:** One generic decode-once-per-egui-context helper in a new `crates/windowing/src/menus/cats.rs` (welcome.rs adopts it, losing its `icon`/`icon_attempted` fields, look unchanged); `network_status_cat(&NetworkFeedStatus) -> Option<Cat>` feeds `paint_network_pill` (pill height unchanged, width grows only when it fits); `render_error_overlay` and `render_capture_problem` draw a 96*scale cat above the text when the panel still fits. Picture test `cat_pages` in `tests/overlay_states_render.rs`.

</intent-contract>

## Implementation Notes

Oneshot route: no subagent handoff needed; this file carries the full intent for the single implementing session.

## Verification

**Commands:**
- `cargo test -p windowing -- --test-threads=1` (in the build image) -- expected: all existing tests plus the new cats.rs tests pass
- `export OVERLAY_SNAPSHOT_DIR=/app/target/snapshots/after && cargo test -p windowing --test overlay_states_render -- --test-threads=1` (in the build image) -- expected: the four `cat-*` pictures are written for wide (1280x720) and narrow (640x720)
## Auto Run Result

Route: `oneshot`, review: `none`. Completed 2026-12-30. No commits, no pushes, no stashes; `cargo fmt` never run; CH9329 code untouched.

### Item 1 — shared helper (`crates/windowing/src/menus/cats.rs`, new)

- Declared in `crates/windowing/src/lib.rs` with `#[path = "menus/cats.rs"]` alongside the other `menus/` files (crate-private).
- Generic `texture_for_png::<N>`-style helper taking the `include_bytes!` picture: decodes 8-bit RGBA straight alpha (logic moved out of `window/welcome.rs`'s `decode_icon`), loads ONCE per egui context, stores the result — including a failure (`None`) — in the context's own temp data via `ctx.data_mut` with an `Id::unique`-keyed name, so a new egui context reloads and a broken picture logs exactly one `warn!` per context. `load_texture` is never called inside the `data_mut` closure (no deadlock).
- `pub(crate) enum Cat { Link, Emma }` with `Cat::texture(&self, ctx) -> Option<TextureHandle>` (LINEAR filtering).
- `window/welcome.rs` now uses the same helper for its icon; its `icon`/`icon_attempted` fields are gone. The welcome page is byte-identical: `welcome-empty.png`, `welcome-rdp.png`, `welcome-spice.png`, `welcome-saving.png` compare equal against the pre-change baseline.
- Tests in `cats.rs` (3, all pass): `both_cat_pngs_decode`, `junk_bytes_give_none_and_do_not_panic`, `a_second_call_gives_the_same_texture`.

### Item 2 — cat in the bottom-left network pill (`crates/windowing/src/menus/overlay.rs`)

- `network_status_cat(&NetworkFeedStatus) -> Option<Cat>` next to `network_status_color`: Link for Connecting, Reconnecting { .. }, VmStopped, VmPaused, ConsoleInUse, NoPicture; Emma for HostUnreachable, StreamFailed, ScreenBusy, ConsoleKeepsClosing, VmNotFound, IncusRefused; `Message` follows its tone (Waiting -> Link, Failed -> Emma, NeedsUser -> none; a `request` suppresses the cat); NotPaired, PasswordNeeded, LoginRefused, PasswordLoginUnavailable, CertificateNotTrusted, EncryptionRequired, Streaming -> none.
- `paint_network_pill` gained a `cat: Option<Cat>` parameter. Cat square = 0.75 of the pill height, inset 0.15 of the height from the left, `PILL_GAP` before the spinner (spinner now sits right of the cat when the cat is drawn) or before the text. The pill's height never changes; only the width grows, and only when the wider pill still fits in `viewport.width() - 2 * OVERLAY_MARGIN`. Tinted with the entrance alpha; no new repaint requests. Texture `None` or no room -> drawn exactly as before.
- One pre-existing test adjusted: `the_status_pills_sit_above_the_frame_rate` (crates/windowing/src/menus/overlay.rs). It failed not because of the layout intent but because of a bug in my first edit (`size = galley.size() + Vec2::new(.., height)` double-counted the galley height, making the pill 26 px taller and shoving the stack up). Fixed by computing `size = Vec2::new(galley.size().x + left + pad.x + spinner_room, height)`; the test then passed unchanged.

### Item 3 — cat above the text in the centred panels (`crates/windowing/src/menus/overlay.rs`)

- `render_error_overlay`: Emma for `ErrorState::Disconnected`, Link for `ErrorState::Reconnecting`. `render_capture_problem`: Emma. Cat side = `96.0 * ui_scale`, gap `12.0 * ui_scale` under it; the panel grows to contain cat + text and stays centred; the text's wrapping is unchanged. Without room (panel would be higher than half the window, or wider than the window) the panel is drawn exactly as before. Other centred panels (no sources, password request, notice, countdown) untouched.
- Two bugs found by looking at the rendered pictures, both fixed:
  1. Spinner/pill overlap (item 2): the activity spinner kept its old left-padding centre and painted over the cat; its centre is now `pill.min.x + left + (SPINNER_RING_RADIUS + SPINNER_DOT_RADIUS) * s` (identical to before when no cat: `left == pad.x`).
  2. Cat/text overlap (item 3): the cat was placed above the text but the text stayed viewport-centred, so the cat's lower half covered the text. Both panels now centre the cat + gap + text block in the panel: the text centre is `(cat_side + cat_gap) / 2` below the viewport centre when the cat is drawn.
- One pre-existing test adjusted for the intended layout change: `capture_problem_is_centred_and_cleared` (crates/windowing/src/menus/overlay.rs, ~line 2492) asserted the text centre is the viewport centre (960, 540). With the cat the block is centred, so the text centre is `(96 + 12) / 2 = 54` px below it (measured 594, viewport 1920x1080 so scale 1). The assertion now expects `540.0 + (96.0 + 12.0) / 2.0`. This is the intended item-3 behaviour, not a regression.

### Pictures (`crates/windowing/tests/overlay_states_render.rs`)

- `cat_pages` writes `cat-connecting-{wide,narrow}`, `cat-hostunreachable-{wide,narrow}`, `cat-error-disconnected-{wide,narrow}`, `cat-capture-problem-{wide,narrow}` (capture problem text: "Cam Link 4K is not connected - plug it in, then choose it again") using the existing `snapshot` helper, wide 1280x720 and narrow 640x720, with `backdate_network_animations` for the network states. All 8 PNGs written and visually verified: pill cats sit left of the spinner/text; panel cats sit above the text inside the panel.

### Test results

- `cargo test -p windowing -- --test-threads=1` (in the build image): **all pass** — lib 1039, integration_input 7, integration_state 4, integration_window 7, overlay_gpu_render 23, overlay_states_render 4, plus the last binary 1 (2 ignored).
- Snapshot comparison against the pre-change baseline (`target/snapshots/before`, generated from HEAD): every non-cat page is byte-identical (all welcome, settings, top-bar, no-cat status pills, panels). The only differing PNGs are the cat-state scenes: `connecting`, `not-live`, `frame-rate`, `lost-card`, `settings-over-failed`, `status-*` pill states, `error-disconnected`, `error-reconnecting` (all render a cat state) and the 8 new `cat-*` files.

### Left undone

- Nothing from the three items. `cargo clippy`/fmt backlog untouched per AGENTS.md (CI checks clippy errors only; the new code adds no `unwrap`, no `println!` in library code, one `#[allow(clippy::too_many_arguments)]` on `paint_network_pill` because the cat parameter pushed it to 10 arguments).
