---
type: epic
title: "VNC Sources"
parent: initiative-kvm-extension
covers: [R17, R20, R21]
invariants: [INV-1, INV-2, INV-3, INV-4, INV-5]
sources: [_bmad-output/initiative-kvm-extension/proposal-connection-source-plugins.md]
companions: []
after: []
refined: true
risk: high
---

# VNC Sources

## Description

VNC becomes the third kind of source after capture cards and GameStream. The first story prepares the app for sources that send full-colour pictures; the next two add watching and then controlling a VNC machine. The first real target is the owner's Mac, using macOS Screen Sharing.

## Outcome

The user adds a VNC machine in the settings panel and then watches and controls it from Project X like any other source.

## Invariants

- **INV-1 — Event loop stays free:** Network, login and decoding work shall never run on the winit event-loop thread.
- **INV-2 — No stale input:** Input queued for one connection shall never reach a later connection.
- **INV-3 — Secrets stay out of logs:** Passwords, tokens and private keys shall never appear in logs, errors or the overlay.
- **INV-4 — Existing sources unchanged:** Existing capture-card and GameStream configs shall load and behave as before.
- **INV-5 — CH9329 config untouched:** No story shall send CH9329 configuration or change that code path.

## Requirements

- **E09-REQ-01 — Full-colour frames:** WHEN a source supplies a 32-bit colour picture, Project X shall draw it without converting it through YUV.
- **E09-REQ-02 — No idle delay:** WHEN a still source delivers a new picture, the capture loop shall process it without a fixed idle sleep.
- **E09-REQ-03 — One list of kinds:** The config crate shall expose each source's kind as one enum that call sites match exhaustively.
- **E09-REQ-18 — KVM knows the kind:** The KVM manager shall store each target's kind instead of inferring it from an empty serial path.
- **E09-REQ-04 — Unknown source block:** IF a source has no block this version knows, THEN the error shall name the source and the unrecognised block.
- **E09-REQ-05 — Add and edit:** The settings panel shall add, edit and remove a VNC source without hand-editing YAML.
- **E09-REQ-06 — Watch:** WHEN the user selects a VNC source, Project X shall show the remote screen and follow its size changes.
- **E09-REQ-07 — Login:** The VNC driver shall support no login, password login and Apple login.
- **E09-REQ-08 — Failure reason:** IF a VNC machine is unreachable or refuses login, THEN the overlay shall say which while other sources keep working.
- **E09-REQ-09 — Reconnect:** IF a VNC connection drops, THEN Project X shall reconnect automatically with increasing delays.
- **E09-REQ-10 — Unencrypted warning:** WHEN the user edits a VNC source, the panel shall state that the connection is not encrypted.
- **E09-REQ-11 — Control:** WHILE KVM is on, Project X shall send keys, pointer position, buttons and wheel to the VNC machine.
- **E09-REQ-12 — Release on reconnect:** WHEN a VNC connection opens, the driver shall release all keys and buttons before sending any other input.
- **E09-REQ-13 — Refuse while offline:** WHILE a VNC source is disconnected, its input sink shall refuse new presses instead of queuing them.
- **E09-REQ-14 — Keyring by default:** WHEN the user saves a source password, Project X shall store it in the system keyring by default.
- **E09-REQ-15 — File by choice:** WHERE the user chooses file storage, Project X shall store passwords in a separate file only that user can read.
- **E09-REQ-16 — Keyring trouble:** IF the keyring is locked or missing, THEN Project X shall say so and offer file storage, never switching by itself.
- **E09-REQ-17 — Never in config:** Project X shall never write a source password to `config.yaml`.

## Story Coverage Matrix

| Story | Slice | Requirements Covered | Binding Invariants |
| --- | --- | --- | --- |
| **1** | Groundwork for full-colour network sources | E09-REQ-01, 02, 03, 04, 18 | INV-1, INV-4, INV-5 |
| **2** | Watch a VNC machine | E09-REQ-05, 06, 07, 08, 09, 10, 14, 15, 16, 17 | INV-1, INV-3, INV-4 |
| **3** | Control a VNC machine | E09-REQ-11, 12, 13 | INV-1, INV-2, INV-5 |

## Design

Line numbers are from commit d2b00dd; check them before use.

### Groundwork
- `VideoCaptureProvider` (`core_pipeline/src/lib.rs:48`) gets a full-colour path like `next_frame_raw_nv12`. The renderer already draws RGBA when `uv_plane` is empty. What blocks it is `extract_yuv420p` (`core_pipeline/src/lib.rs:489`), which rejects every format except NV12, YUYV422 and YUV420P.
- The capture loop sleeps 100 ms on every `NoFrameYet` (`cli_interface/src/main.rs`, near 1452). Skip it for sources that already wait for data themselves. Waiting inside `next_frame` is not enough alone, because the loop still sleeps after each empty wait.
- `ConfigDevice::kind() -> SourceKind<'_>`: YAML keeps one optional block per kind. Replace the "is it GameStream?" checks with an exhaustive `match`. Qwen counted about 59, most in `cli_interface/src/main.rs`, `feed_menu.rs`, `settings_panel.rs` and `live_apply.rs`.
- Do not put `deny_unknown_fields` on `ConfigDevice`: an older build would then refuse a newer config.
- `TargetKind::of_state` (`windowing/src/kvm_manager.rs:430`) guesses GameStream from an empty serial path. Store the kind instead.
- Do not extract a general driver interface here. That is story 11.1, once VNC and SPICE exist.

### Passwords (shared by VNC, SPICE and RDP)
- Default: the freedesktop Secret Service (`org.freedesktop.secrets`) over D-Bus. KDE's `ksecretd` provides it on both my-workstation and my-desktop (checked 2026-12-20, desktop session). Game Mode was not checked.
- Option: a global setting switches to a file in the app's config directory, with its path from the rename's `device_manager/src/app_paths.rs`, mode 0600, written the same way as the GameStream client key (`gamestream_client/src/identity.rs`, `KEY_MODE`).
- `config.yaml` holds only the choice of store, never a password. Key each password by a stable per-source id, so renaming a source keeps it; removing the source removes it.
- Store keyring entries under the new app name (`pouncelot`) from the start, so no entry ever has to be moved.
- Keyring calls can wait on an unlock prompt, so they run on a worker thread with the overlay saying what it is waiting for.

### VNC driver
- New crate `vnc_client` using `vnc-rs` 0.6.1, with a current-thread tokio runtime on the driver's own thread. Frames are limited to 8,294,400 pixels (exactly 3840x2160); a larger screen gets a clear error.
- The driver keeps the whole screen image and applies partial updates to it. Only whole frames go to the one-slot frame channel, because that channel drops frames. A 4K frame is about 33 MB, so cap the rate and send nothing when nothing changed.
- Keyboard: VNC wants X11 keysyms, we have physical keys. Map as a US layout first.
- Mouse: absolute only. `CursorMoved` sends relative and absolute moves together, so the sink ignores relative motion but keeps button state from `send_mouse_report`.
- Input: the window creates the sink with a bounded channel and the connection thread drains it. Each message carries a connection number, and messages from an earlier connection are dropped. `queue_load()` reports real numbers. The four must-deliver calls return `Err(SinkError::Full)` when refused (`windowing/src/input_sink.rs:35`). `forward_absolute_mouse` must report a lost connection instead of only logging it.

## Done when

- The owner adds the Mac in the settings panel, sees its screen and works on it with keyboard and mouse.
- Cutting the network with Ctrl held, then restoring it, reconnects with Ctrl released on the Mac.
- Capture cards and GameStream feeds behave as before, and the existing tests pass.

## Boundaries

- Non-goal: encrypted VNC (TLS/VeNCrypt), sound, clipboard and file transfer.
- Non-goal: finding Proxmox machines; their consoles use VNC but need Proxmox's API.
- Touch point: settings panel source editors — a VNC editor is added; owner: epic-in-app-configuration

## References

- parent — _bmad-output/initiative-kvm-extension/initiative-kvm-extension.md, section Requirements
- design — _bmad-output/initiative-kvm-extension/proposal-connection-source-plugins.md

## Notes

- Decision: 2026-12-20 — the rename to Pouncelot (_bmad-output/plan-rename-pouncelot.md) lands before any story in epics 9-11. "Project X" here means the app under its new name.
- Decision: 2026-12-20 — groundwork is its own story, as the owner approved, so existing sources can be proven unchanged before a new one is added.
- Decision: 2026-12-20 — the shared driver interface is extracted after VNC and SPICE work, not before (Helium review).
- Decision: 2026-12-20 — stories are built straight from this epic and their entries, as in epic 8; no separate story files.
- Decision: 2026-12-20 — passwords go in the system keyring by default, with a separate private file as an option (owner). Applies to VNC, SPICE and RDP.
- Assumption: when the keyring is unavailable the app asks rather than silently using the file; the owner has not been asked.
- Assumption: the cat names and drawings from the rename plan apply to VNC status messages only beside the plain text, as that plan says.
- Parked: keyboard layouts other than US need QEMU's scancode extension or layout-aware mapping; `vnc-rs` has neither.
