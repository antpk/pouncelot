---
type: initiative
title: "Tidy up, sound, and Windows/macOS for real (Phase 5)"
status: approved 2026-12-26, in progress
sources: [_bmad-output/initiative-windows-macos/initiative-windows-macos.md, _bmad-output/initiative-kvm-extension/deferred-work.md]
risk: medium
---

# Tidy up, sound, and Windows/macOS for real (Phase 5)

Written 2026-12-26 after reviews by Gemini Helium (everything) and Qwen (sound, platforms, tidying). Claims the order depends on were checked in the code. Nothing was run on Windows or a Mac for this plan.

## Outcome

- The repository root is easy to read, and everything we build with is current.
- SPICE, Incus and RDP sources have sound.
- What the README says works on Windows and macOS has been tried on real machines.

## Decisions already made (owner, 2026-12-26)

- CH9329 support is alpha and Linux only for now. Listing serial ports on Windows and macOS is on hold.
- `run`, `run.sh`, `run_test.sh`, `.agent/` and the two `spike-*` folders are deleted.
- Sound for SPICE and Incus comes before RDP.
- Incus on Windows stays in the plan.
- Refactoring first, the test round on real machines last.
- Qwen does the building at low thinking, and planning and reviews at medium or high. Other models only when asked for.

## Invariants

- **INV-1:** No item sends CH9329 configuration or changes that code path.
- **INV-2:** Linux behaves as before unless an item says otherwise.
- **INV-3:** Moves and behaviour changes never share a commit.
- **INV-4:** Sound code never blocks the window's event loop, and `cpal` stays behind the `audio` feature.

## Order

Set by the owner on 2026-12-26. The step numbers below are names, not the order.

| Order | Step | Note |
|---|---|---|
| 1 | 7, larger refactoring | 4.3 goes before it: 7.1 changes the same tests, so moving them first keeps the changes readable |
| 2 | 4, small refactoring | |
| 3 | 2, tidy the repository | |
| 4 | 3, updates | Keep a Windows zip and a Mac app built before 3.8 (drawing library), to compare with when testing finds a fault |
| 5 | 5, sound | SPICE and Incus, then RDP |
| 6 | 6, Windows and macOS gaps | 6.1 waits for step 1 |
| 7 | 1, test round on real machines | Last, because finding people and computers takes time |

Sizes are rough changed lines, tests included. Each numbered item is one task.

## Threads

Decided by the owner on 2026-12-26: every row is one T3 Code thread with its own worktree, branch and pull request. One at a time: the next starts from the new `main` after the one before is merged, and only when the owner says so.

| Thread | Branch | Items | Done when |
|---|---|---|---|
| T1 | `refactor/window-tests-and-old-kvm` | 4.3, then 7.1 | Tests are in their own file, the old KVM fields are gone, the same tests pass |
| T2 | `refactor/split-main` | 4.4, 7.2 | `main()` only calls the start-up steps in order |
| T3 | `refactor/split-window` | 7.3 | Welcome page, clipboard and, as the owner agreed, pointer and key forwarding are out of `window.rs` |
| T4 | `refactor/source-errors` | 7.4, 7.5 | VNC, SPICE and RDP do not depend on `ffmpeg-next` |
| T5 | `refactor/small-cleanups` | 4.1, 4.2, 4.5, 4.7 | One `timer_precision.rs`; no unused telemetry call; the mouse pointer always comes back; FFmpeg errors are logged with their text |
| T5c | `fix/control-and-fps` | 4.8 to 4.12 | Holding Right Ctrl is one press; the pointer comes back after a source switch and after the settings close; `--benchmark` errors have their text; the frame rate can be switched on |
| T5b | `refactor/fewer-tests` | 4.6 | The owner has seen the list, the agreed tests are gone, and no behaviour lost its only test |
| T5d | `fix/review-of-t3-t4-t5c` | 4.13 to 4.15 | The riskiest merged parts had BMad's thorough review; real findings are fixed or in `deferred-work.md`; Shift+Tab goes to the previous source; one slow frame does not switch off the frame-rate limit |
| T5e | `fix/lost-capture-card` | 4.16 | A lost capture card shows a message, every source can still be chosen, and the card can be chosen again without a restart |
| T6 | `chore/tidy-repository` | 1.4 (Incus row only), 2.1 to 2.6, 2.8 | Crates are in `crates/`, leftovers are gone, all three systems build |
| T6b | `refactor/source-folders` | 2.7 | The sources of `windowing` and `cli_interface` are in folders, one level deep; same tests, same behaviour |
| T7 | `chore/update-libraries` | 3.1 to 3.7 | Everything but the drawing library is current |
| T8 | `chore/update-wgpu-egui` | 3.8 | Same pictures as before on every page; the earlier Windows and Mac builds are kept |
| T8b | `chore/remove-unused-code` | 2.9 | The `telemetry` feature and the two benchmark functions without callers are gone; `--benchmark` works as before |
| T8c | `feat/capture-card-comes-back` | 4.17 | A card that is plugged in again shows its picture without a choice, and never pulls the user away from another source |
| T9 | `feat/sound-player` | 5.11, 5.1 to 5.5 | The player accepts any device format and ready sound from any source |
| T10 | `feat/spice-sound` | 5.6, 5.7, SPICE part of 5.10 | The owner hears a VM |
| T11 | `feat/rdp-sound` | 5.8, 5.9, RDP part of 5.10 | The owner hears a Windows machine |
| T11b | `fix/rdp-sound-rdpdr` | 5.12 | The owner hears a Windows machine |
| T12 | `feat/windows-system-keys` | 6.2, 6.5 | Alt+Tab reaches the source and no key ever stays stuck; a lost connection gives the pointer back at once and ends control after the waiting time |
| T12b | `feat/auto-control` | 6.6 to 6.8 | A source that is marked in the list takes control by itself when the user picks it, and never otherwise; the countdown gives way to "Connecting…"; a click outside closes a list |
| T12c | `fix/sound-output-reopen` | 5.13 | The sound comes back by itself when the sound output was gone, for example after connecting over RDP |
| T12d | `feat/right-ctrl-alone` | 6.9 | Holding Right Ctrl takes or leaves control only if no other key was already down. Starts after T12b is merged. **Done 2026-12-30; not tried on a real computer** (6.9) |
| T12e | `fix/memory-session-disconnect` | 6.10 | On Windows, a disconnected session does not make memory grow; Pouncelot closes at once; an unchanged window is not drawn again and again. **Done 2026-12-30** (6.10) |
| T13 | `feat/windows-incus` | 6.3 | First a check in a Windows VM that SPICE works, then the experiment, whose result the owner sees before the bridge is built. An Incus VM can be watched from Windows, and no other program can use the connection. **Done; tried by the owner on 2026-12-29** (6.3) |
| T14 | `test/real-machines` | step 1, 6.1 | The README table says what was really tried |
| T15 | `feat/start-vm` | "Start VM" button (owner, 2026-12-30), after 0.2.0 | When an Incus VM is stopped, a button beside "VM is stopped" starts it, only on a click and never by itself; no stop button; if the Incus account may not start VMs, Pouncelot says so. It is the first time Pouncelot changes something on a server, so it has its own tests. **Done; merged 2026-12-30 and tried by the owner on a Linux and a Windows 11 virtual machine** (`plan-t15-start-vm.md`) |
| T15b | `feat/resume-vm` | "Resume VM" button (owner, 2026-12-30), after T15 | When an Incus VM is paused, a button beside "VM is paused" resumes it, only on a click and never by itself; one request per click; if it does not work, a clear message says why. Only for "VM is paused". The rules of T15 hold. **Done; merged 2026-12-30 and tried by the owner on a real virtual machine** (`plan-t15b-resume-vm.md`) |
| T15c | `fix/paused-while-watching` | A VM paused while watched (owner, 2026-12-30), after T15b | A VM paused from outside while its picture is on screen shows "VM is paused" and "Resume VM" over the last picture after a few seconds; control ends and comes back by the rules of 6.5; no key stays held in the VM. **Done; merged 2026-12-30 and tried by the owner on a real virtual machine** (`plan-t15c-paused-while-watching.md`) |

**0.2.0 was released on 2026-12-30.** T15 is the first change after it, merged the same day. **0.2.1 is in preparation** (T15, T15b, T15c and the GameStream sound switch).

No thread yet: 6.4 (last, needs a card on a real PC); 3.9.

### Rules for every thread

1. Read this plan, `AGENTS.md` and the files named in your items. Line numbers are of 2026-12-26: search for the names again.
2. Stay inside your row. Anything else you find goes to `deferred-work.md`.
3. Build with BMad: `bmad-build` writes the plan for the thread's items and drives the work. From T3 on (owner, 2026-12-26), Qwen at **medium** thinking explores the code and drafts that plan; the thread's own agent checks the draft against the code at the risky places instead of reading everything itself. This saves the owner's Opus usage.
4. Give Qwen (Pi) as much of the building as possible, at **low** thinking: one behaviour per item, at most 2-3 files and about 200 lines, at most 3 items per task; pure moves may be larger. Name exact places in the brief. Check the diff and the tests after every task. Only one Qwen task may run at a time across all threads, so check that it is free first.
   - **Qwen runs BMad itself** (owner, 2026-12-27). Every building task tells Qwen to load the skill `bmad-build-auto` (`.agents/skills/bmad-build-auto/SKILL.md`) and follow it, with route `oneshot` and review `none`: plan, build, check, commit locally. The brief is the intent: goal, places, limits, and the thread's plan file as context. `oneshot`, because Qwen must not start a second agent; `none`, because the thread reviews the whole branch at the end (rule 5).
   - The skill wants a clean working tree, so commit first. Afterwards check that Qwen really followed it (a plan file with status `built`, a commit, the check's output), then the diff and the tests as before. Pure reading or drafting tasks need no build skill.
5. When the work is finished, review the whole branch with BMad's own reviewers, not with a brief in your own words (owner, 2026-12-27; T1 to T5c did the latter). Run step 4 of `bmad-build` as a **thorough** review: the adversarial, edge-case and verification-gap lenses, each with its instruction file from `bmad-review/references/` or `bmad-build/review-prompts/`. Gemini Helium and Qwen (medium thinking) do the reading: every lens runs at least once and both models take part. Points to watch in this change are added to the lens, they do not replace it. Then follow BMad's triage: check each finding in the code, fix the real ones, and record the lenses, the verdicts and the reasons in the plan file.
   - Work without code changes (a list, a study) also uses BMad: `bmad-deep-recon` for research and `bmad-review` on the result before the owner sees it.
   - The "review done" report names the BMad skills used, the lenses and which model ran each. The planning thread does not agree to a push without that.
6. Before the pull request: `make ci-local`, `make check-windows` and `make check-macos` pass. `check-macos` does not cover `windowing`, and GitHub skips the Mac job on pull requests: for changes there, start "Build downloads" by hand for the branch with `only=macos`.
7. Tick the row's items here in the same pull request. Before every push, search the whole diff and the commit messages for private details (names and addresses of computers, e-mail, home folders); never copy the owner's global instructions into the repository.
8. Merging, using a real machine or VM, and anything about CH9329 configuration need the owner's OK. Pushing, opening the pull request and starting the Mac build do not (owner, 2026-12-26): the planning thread agrees to them after it has looked at the code and the reviews. The owner is asked about the merge when the checks and the Mac build are done.

### Saving Opus usage (from T3 on)

Decided by the owner on 2026-12-26. Nearly all of the usage is reading: every step reads the whole conversation again, and about 90% of the tool output read was code, diffs and logs.

1. **Model of the thread's own agent:** Sonnet for T5, T5b, T6, T6b, T7 and other simple rows; Opus for T4, T8, T9 and T13, where mistakes are harder to see. For the other rows the planning thread proposes one when it opens the thread. A Sonnet thread that gets stuck, or finds a decision with real risk, reports it instead of guessing.
2. **Fresh start after planning:** the plan file must be complete enough to build from alone. When it is committed, building goes on in a new session that reads only the plan, the rules here and `AGENTS.md`.
3. **Few reports:** to the planning thread only when stuck, when the owner must decide something, and when merged. No "plan ready" or "building finished".
4. **Long output stays in files:** builds, tests and diffs write to a file; read only the result line and the errors (`tail`, `grep`, `git diff --stat`, then the risky parts of the diff). Qwen looks into failures first.
5. **Connectors that this project does not need** are turned off by the owner, not by a thread.

Not saved on: the thread's own agent still checks Qwen's diffs and every important claim in the code.

## Step 1: Test round

- 1.1 Fresh Windows zip and Mac app from `main`; v0.1.0 has no RDP. No code.
- 1.2 Owner on a Windows PC: zip on a computer without developer tools; VNC with a saved password; GameStream with sound; SPICE; RDP; restart from the settings.
- 1.3 Friend on an Apple-processor Mac: first start; VNC to another computer (macOS asks for network access); GameStream with sound; RDP; saved passwords after a restart.
- 1.4 README table: Incus on Windows is "no", not "not tested". 5 lines. After the tests, the rest of the table. **Incus row done 2026-12-28; the rest waits for the tests.**
- 1.5 A real capture card on Linux, for 4.16 and 4.17 (T5e and T8c tested them only with a scripted card):
  - Unplug it while its picture shows: the message names the card, the last picture is dimmed, the sound stops.
  - While it is lost: the log stays quiet and the processor use low; another source can be chosen; a second copy of Pouncelot can open the card once it is plugged in again.
  - Plug it in: within a few seconds the picture and sound come back without a choice. The sound is the card's own, never a microphone. Also with `audio_input_device` set by hand.
  - A very short unplug and plug-in comes back too.
  - A loose cable (unplug and plug in four times within a minute): after three returns it stays away with "keeps disconnecting"; choosing it opens it, and it comes back by itself again.
  - Unplug it, choose another source, plug it in again: nothing changes on screen. Choosing the card opens it.
  - Start Pouncelot with the card unplugged, then plug it in: the picture and its own sound come back (5.11), never a microphone.
  - Choose it again while it is still away: the message comes again, and it still comes back once plugged in.
  - Pull only the card's HDMI cable: that is not a lost card.
- 1.6 Listen to the new player (T9 tested it only with plain data, never with a sound device). T12 added system keys and a lost connection at the end:
  - A sound device that does not offer 16-bit 48 kHz stereo (another format, rate or number of channels) plays, at the right pitch and with left and right the right way round.
  - A capture card with mono or 44.1 kHz sound plays at the right pitch and speed, on both sides.
  - Switching sources is silent at once, and no old sound comes back later.
  - Ready sound from a source is heard; the first real ones are SPICE (T10) and RDP (T11).
  - A SPICE VM and an Incus VM (5.6, 5.7, 5.10). The owner heard a Windows VM through SPICE/Incus on 2026-12-29; none of these checks was made:
    - A tone of known pitch, for example 440 Hz: right pitch, left and right the right way round, heard once, not twice.
    - The volume slider and mute inside the VM change what is heard.
    - One hour of sound: does the delay to the picture grow, does it click? Also watch a video for lip sync.
    - Switch to another source and back: silent at once, nothing old comes back.
    - Cut the connection and let it come back: the sound returns without old sound.
    - Pause the VM and resume it.
    - `audio_enabled: false` on the source: silent, and no playback channel.
    - A VM without a sound device works as before.
    - In a native Linux build with a guest agent, check that the desktop shows no microphone in use when the VM connects.
  - A real Windows machine over RDP (5.8, 5.9, 5.10, 5.12). Tried on 2026-12-29 with T11: the picture works, no sound. T11b announces the missing channel. **On 2026-12-29 the owner heard sound from a Windows 11 virtual machine, and login works.** A real Windows computer is still open. The checks below are still open.
    - It has sound at all. If it stays silent, start with `RUST_LOG=info` (Linux) or look in `pouncelot.log` (Windows, Mac) for the lines that begin with "RDP sound" and "RDP device channel": they say how far it got.
    - The first connection works with sound on. If the login breaks off only with sound on, switch `audio_enabled` off and report it.
    - A tone of known pitch, for example 440 Hz: right pitch, left and right the right way round, heard once.
    - While connected with sound on, the machine's own speakers stay quiet. With `audio_enabled: false` it behaves as before and nothing is heard here.
    - The volume slider and mute on the Windows side change what is heard.
    - One hour of sound: does the delay to the picture grow, does it click? Also watch a video for lip sync.
    - Switch to another source and back: silent at once, nothing old comes back.
    - Cut the connection and let it come back: the sound returns without old sound.
    - Change the screen resolution on the machine while sound plays: the session stays and the sound goes on.
    - Stop the sound and start it again after a minute; change the machine's default sound format while it plays.
  - Watch for, not explained (owner, 2026-12-30, Windows 11 VM, T12c): on the first start of a new build there was no sound on the VM's console, and none after connecting over RDP. After a restart it worked, and so did the same steps again. That run's log was replaced by the restart. Shortly before, an older copy had overloaded the VM (T12e); whether that was the cause is not known. If it happens again, copy `pouncelot.log` before restarting. The same goes for Incus on Windows (1.7).
  - A card whose sound appears later than its picture gets its sound within a few seconds. A card whose sound is never found stays silent, and the log says so once.
  - System keys on a real Windows computer (6.2, T12 tested it only as plain code on Linux). During control:
    - Alt+Tab, held and tapped several times, switches windows on the source and never here; Alt is not left down on either side.
    - The Windows key alone opens the source's menu, never this Start menu. Windows+R, Windows+E, Windows+Tab and Windows+arrows act on the source.
    - Alt+Esc and Ctrl+Esc go to the source. AltGr typing works on a non-English layout.
    - Hold the Windows key, or Alt+Tab, while control stops (Right Ctrl, focus lost): nothing sticks here or there, and no Start menu opens.
    - Windows+L during control: does it still lock this computer? The hook keeps the Windows key from Windows, so it may not.
    - Windows+L and a UAC prompt, also while holding keys: after coming back nothing is stuck on either side.
    - Turn the on-screen keyboard or a remote desktop tool on: its keys behave as before.
    - Kill Pouncelot (Task Manager) while control is on: this computer's keys work at once.
    - Leave control on for an hour, then try Alt+Tab again: the hook is still there.
    - If a system key still acts here while the window has the focus, look for the hook warning in the log.
  - A lost connection (6.5), on Windows and on a Mac, with each kind of source at hand:
    - Cut the connection while keys and a mouse button are held: the pointer is free at once; on the source nothing is held after the connection is back.
    - Back within 5 seconds: control goes on. Later: control stays off.
    - Switch source, open the settings or a list, or click another window during the wait: control does not come back.
    - On a Mac: check where the pointer goes during control (it is hidden but not held in the window).
- 1.7 Incus on Windows (6.3). T13 and the owner (2026-12-29) tried it only in a Windows 11 VM:
  - A real Windows computer, and Windows 10: picture, pointer, keys, sound, ending the source, closing Pouncelot. Windows Firewall asks nothing.
  - No sound from the first start on: seen once in a Windows 11 VM, not explained (1.6).
  - A program of another Windows user cannot get into the connection. T13 tried it only with a program of the same user, which can do more.
  - A computer with a security program that looks into connections: the VM opens, or the message "Windows gave no private connection inside this computer" comes, and nothing hangs.

## Step 2: Tidy the repository

- 2.1 Remove `run`, `run.sh` and `run_test.sh`. Nothing refers to them, and the first two are identical. **Done 2026-12-28.**
- 2.2 Remove `.agent/` (862 files), an older copy of `.agents/`. Every skill in it also exists in `.agents/`. BMad lists it only as a fallback; `_bmad/scripts` belongs to BMad and is not edited. **Done 2026-12-28.**
- 2.3 Remove `spike-wgpu/` and `spike-spice/`; git keeps them. Update `docs/architecture.md`, `AGENTS.md`, `.gitignore` and the filter in `scripts/test-macos.sh:23`. **Done 2026-12-28.**
- 2.4 Move the 14 crates to `crates/`. One commit of moves plus path fixes:
  - `Cargo.toml` members, `.gitmodules`
  - `device_manager/src/config.rs:496`, `windowing/src/welcome.rs:66`, `cli_interface/build.rs:14`
  - `scripts/check-source-kinds.sh`; the version lookup in `build-appimage.sh`, `build-macos-app.sh`, `build-windows-zip.sh` and `.github/workflows/build.yml:151`
  - `docs/`, `AGENTS.md` **Done 2026-12-28.**
- 2.5 Move `sample_config.yaml` to `assets/`, not `docs/`: it is compiled into the program, and the Mac test script does not copy `docs/`. Update `docs/configuration.md:19`. **Done 2026-12-28.**
- 2.6 CH9329 is called alpha and Linux only in the README, `docs/configuration.md` and the settings page. The serial fields do not show off Linux; first check whether they can be reached there. 40 lines. **Done 2026-12-28.**
- 2.7 Folders inside `src` for the two crates with too many files in one place: `windowing` (45 files) and `cli_interface` (36 on 2026-12-26). The other crates have 14 or fewer and stay flat. After 2.1 to 2.6, so that all big moves come together and before the updates.
  - Rough groups, the thread settles them: `windowing`: `window`, `settings`, `menus`, `input`, `render`, `platform`. `cli_interface`: `startup`, `feeds`, `tests`, with `main.rs` at the top.
  - One level of folders only. Pure moves (`git mv`), one group per commit; only paths, `use` lines and the visibility that a move needs may change. No `pub` that was not there before; `pub(crate)` at most.
  - Mind the files that are pulled in with `#[path]`, `include_str!` and `include_bytes!`, and the paths in `scripts/`.
  - Log names change with the module paths: check that the log filters and the documented `RUST_LOG` examples still work.
  - Change the rule in `AGENTS.md` ("no nested module directories") to: one level of folders, in crates with more than about 20 files. **Done 2026-12-28.** The module tree stayed flat (`#[path]`), so module, test and log names did not change.
- 2.8 Remove the production code that only tests use, with its tests, as listed under "What else turned up" in `test-review.md`. Check each for callers on all three systems and behind every feature first. Built in T6, in its own commits. (Owner, 2026-12-27.) **Done 2026-12-28.**
- 2.9 Remove the `telemetry` feature, which no build switches on, with its code and tests, and `benchmark::run_benchmark` and `report_stats`, which nothing calls. Check for callers on all three systems first. `--benchmark` and the frame-rate display stay. (Owner, 2026-12-28.) **Done 2026-12-28.**

These stay in the root because tools look for them there: `.agents`, `.claude`, `.opencode`, `.github`, `.cargo`, `.bmad-loop`, `_bmad`, `_bmad-output`, `skills-lock.json`.

Verify: `make ci-local`, `check-windows`, `check-macos`, `scripts/check-source-kinds.sh`; AppImage and Windows zip build; a GitHub Mac build before merging.

## Step 3: Updates

- 3.1 Routine updates inside the present limits (about 100 packages). Removes the old `quick-xml`. Check that `bindgen` still builds with the new `syn`; it broke once before. **Done 2026-12-28.**
- 3.2 Rust 1.95 to 1.101, in the image and natively. New clippy errors are fixed here. **Done 2026-12-28** (the image and GitHub jobs; a computer's own Rust stays the owner's choice).
- 3.3 moonlight-common-c (12 commits), including the new server identity check when pairing. Needs a pairing test with a real Sunshine computer. **Done 2026-12-28**; the pairing test with a real computer is open.
- 3.4 Remove `chrono`: unused in `input_forwarder`, one use in `core_pipeline/src/telemetry.rs:180`. 40 lines. **Done 2026-12-28.**
- 3.5 Packages with larger version jumps, two or three per task: `dirs`, `signal-hook`, `png`; `notify`; `rcgen`, `tokio-tungstenite`, `rand`, `quick-xml`; `secret-service` with its keyring store (test that saved passwords can still be read). **Done 2026-12-28.**
- 3.6 dav1d 1.6.0 in the image; newer GitHub actions. **Done 2026-12-28.**
- 3.7 `heapless` (nine advisories) comes in through the smart card part of IronRDP's login library. Find out whether our login can reach it, and whether that part can be left out. Read only. **Done 2026-12-28**: our login cannot reach it, and it cannot be switched off from our side; see `plan-t7-update-libraries.md`. The owner decided on 2026-12-28 to leave it at that: it is documented, and we do not ask the IronRDP project for a change.
- 3.8 wgpu 29 to 30 with egui 0.34 to 0.38. A change of its own, after step 1's tests. wgpu 31 is not possible until egui supports it. Compare pictures of every settings page and the overlay, on all three systems. Not a Qwen task as a whole; split after the first compile. **Done 2026-12-28**; real Windows and Mac computers wait for step 1.
  - Opus runs the thread (owner, 2026-12-28), because it touches every screen on all three systems.
  - `glow` 0.17 to 0.18 goes with it if the new versions ask for it.
- 3.9 Later, no thread yet: use the server identity check that moonlight-common-c now offers when pairing. It needs a stored ID for each server and a message for a mismatch. Off until then. (Owner, 2026-12-28.)

Left alone: Ubuntu 22.04 as base image (keeps the AppImage running on older systems) and the patched `vnc-rs` (its fix is still not accepted).

## Step 4: Small refactoring

- 4.1 One copy of `timer_precision.rs`, in `remote_input`; VNC and RDP have identical copies. 60 lines. **Done 2026-12-27.**
- 4.2 Remove `Overlay::record_telemetry`, which only its tests call. 40 lines. **Done 2026-12-27.**
- 4.3 Move the tests of `window.rs` (about 5,600 of 11,781 lines) to `window_tests.rs`. Pure move. **Done 2026-12-26.**
- 4.4 Move the sound set-up out of `main()` (`main.rs`, about lines 736-871). 150 lines. **Done 2026-12-26.**
- 4.5 Bug found by reading during T1, not yet seen happening: triple Right Ctrl with no sources hides the mouse pointer and does not give it back. First a test that shows it, then the fix, in its own commit (INV-3). **Done 2026-12-27.**
- 4.6 Are all the tests still needed? About 2,100 test functions on 2026-12-26, 959 of them in `windowing`. They run in about 2 of the 11 minutes of a GitHub check, so the gain is less code to keep up, not speed. **Done 2026-12-27: 2,151 test functions before, 1,859 after; list and owner decision in `test-review.md`.**
  - First only a list, crate by crate, starting with `windowing`: keep, merge (many near-copies into one table test), or delete (tests what the compiler or a library already guarantees, repeats another test, or tests code that only tests use). Every entry has a reason and, for a deletion, names the test that still covers the behaviour.
  - Nothing is deleted before the owner has seen the list. Tests for past bugs, stuck keys, CH9329 and passwords stay unless the owner says otherwise.
  - After T1 to T5, because those moves need the tests as a safety net; before T7, so that the updates have fewer tests to repair.
  - Also look at the 60 ignored tests: which ones still get run by anyone?
- 4.7 Bug found by T4: FFmpeg errors are logged without their text (`CaptureThread ERROR (#1): ` and then nothing). `ffmpeg::Error` prints from a table that only `ffmpeg_next::init()` fills, and Pouncelot never calls that; `init_ffmpeg()` in `core_pipeline/src/lib.rs` only registers the devices. First check what else `init()` would do and whether filling only the table is enough. A test that shows the empty text, then the fix, in its own commit. **Done 2026-12-27.**
- 4.8 to 4.12 were added by the owner on 2026-12-27 as thread T5c, after T5 and before T5b. For each bug first a test that fails because of it, then the fix.
- 4.8 Bug: holding Right Ctrl down counts as pressing it three times, because `handle_keyboard_input` does not look at `event.repeat`. **Done 2026-12-27: not a bug, `event.repeat` is checked before the gestures.**
- 4.9 Bug: the pointer stays hidden (a) when `feed N` switches to a source that cannot be controlled, and (b) when closing the settings takes control again without asking `can_control()`. Check every other place that sets Active directly. Every press still gets its release, at the source it was sent to. **Done 2026-12-27.**
- 4.10 Bug: `--benchmark` runs before `init_ffmpeg()`, so its devices are not registered and its errors have no text. The other early commands stay as fast and quiet as now. **Done 2026-12-27.**
- 4.11 New: a switch "Show frame rate" in the settings, off by default. It counts new pictures from the active source per second, not redraws, and uses the telemetry strip, which has no writer since T5. On: at most about one extra redraw per second. Off: nothing changes. **Done 2026-12-27.**
- 4.12 `second_save_before_restart_remaps_against_the_running_order` failed once on GitHub's Mac. Find out whether saving twice can really go wrong; fix that, or make the test sturdier and let it say which step failed. **Done 2026-12-27: saving twice is safe, the race was in the test.**
- 4.13 Added by the owner on 2026-12-27, after T5b and before T6: review merged work again with BMad's own lenses (rule 5), because T1 to T5c were reviewed with self-written briefs. Only the riskiest parts, as they are on `main` now: key and pointer forwarding (T3), the error changes (T4), the control fixes (T5c). First the triaged findings; then small real bugs are fixed, each with a test that fails first, and larger ones go to the planning thread. What belongs to 6.5 stays there. **Done 2026-12-27: seven small bugs fixed, see `review-t3-t4-t5c.md`; one larger finding (O1) waits for a decision.**
- 4.14 Bug found by T5b, by reading: with the default keys, Shift+Tab goes to the next source. `process_key` (`windowing/src/input.rs`) tries the next key first, and a key without a modifier matches with any modifier. First a test that fails, then the fix; it replaces the weak `shift_tab_triggers_cycle_prev`. (Owner, 2026-12-27.) **Done 2026-12-27.**
- 4.15 Bug found by T5b, by reading: after one frame that takes longer than the frame interval, `frame_accumulator` (`cli_interface/src/capture_loop.rs`) is never spent, so the limit stays off until the source changes or an error resets it. Move the calculation into a function of its own, with tests on the real code, the first of which fails; then the fix. (Owner, 2026-12-27.) **Done 2026-12-27.**
  - Decided by the owner on 2026-12-27, because a limit that works again would hold back a faster source: a source's own rate wins when it is higher than `pipeline.fps`. GameStream: its `fps`. Capture cards: `target_fps`, only if it is set. VNC, SPICE and RDP follow `pipeline.fps`. The limit is that of the source on screen.
  - Decided by the owner on 2026-12-27: a new source is saved without a `target_fps` ("Auto" in the settings) instead of 60, a rate nobody chose. Cards are still opened at 60. Sources already saved keep what they have.
- 4.16 Found by T5d (O1 in `review-t3-t4-t5c.md`), by reading; owner's yes on 2026-12-27. Eleven read errors in a row, for example after a capture card is unplugged, end the capture thread for good: the last picture stays, there is no message, and no source can be chosen until a restart. New: the reason is shown, the thread goes on, every source can be chosen, and choosing the card again opens it. Built in T5e, before T6. **Done 2026-12-28.**
- 4.17 A lost capture card (4.16) comes back by itself when it is plugged in again, as long as the user has not chosen another source. It needs a limit, so that a loose cable does not make it flicker. The approach is under "Answer for the owner" in `plan-t5e-lost-capture-card.md`. (Owner, 2026-12-28.) Built in T8c (`plan-t8c-capture-card-comes-back.md`); the real card is in 1.5. **Done 2026-12-28.**

## Step 5: Sound

- 5.1 cpal 0.17 to 0.18. **Done 2026-12-29.**
- 5.2 The player uses a format the device offers: 16-bit or float, always correct for the number of channels. 150 lines in `audio.rs`. **Done 2026-12-29.**
- 5.3 Too little sound in the buffer: `RingBuffer::read` leaves the end of the output untouched. Prove with a test whether old sound can be heard, then fill with silence. 30 lines. **Done 2026-12-29.** Old sound could be heard; the rest is now silence.
- 5.4 A source can hand over ready sound, not only GameStream's Opus. `source_driver.rs`, `network_feed.rs`, `capture_loop.rs`. 150 lines. **Done 2026-12-29.** `SoundFeed` in `core_pipeline/src/sound_feed.rs`; only a test source uses it until T10 and T11.
- 5.5 Convert mono and other rates to 48 kHz stereo; also used when a device cannot play 48 kHz. 180 lines. **Done 2026-12-29.**
- 5.6 SPICE: collect the sound. Turn it on, keep the playback channel, connect the data signal by hand (the Rust library leaves it out). 200 lines. Check that spice-gtk does not also play it itself. **Done 2026-12-29.** spice-gtk could also open the microphone by itself (found by reading, not reproduced); that is blocked now.
- 5.7 SPICE and Incus: connect it to the player. 80 lines. **Done 2026-12-29.** Tried on a real VM on 2026-12-29: the owner hears a Windows VM through SPICE/Incus. The detailed checks in 1.6 are still open.
- 5.8 RDP: add `ironrdp-rdpsnd` 0.12, whose requirements match our pinned versions, uncompressed sound only. 200 lines. **Done 2026-12-29.** Heard on a Windows 11 virtual machine on 2026-12-29 (login works too).
- 5.9 RDP: connect it to the player; silence on switch and reconnect. 100 lines. **Done 2026-12-29.** Heard on a Windows 11 virtual machine on 2026-12-29; the checks in 1.6 are still open.
- 5.10 One hour of sound from each kind: does the delay grow, does it click? Only then decide whether clock correction is needed.
  - SPICE, in made-up time (`sound_feed.rs` tests): a source whose clock is fast makes the delay grow until the ring is full (about 190 to 200 ms) and then loses the excess; a slow one keeps no delay and leaves short gaps. At 0.01 % difference that is 360 ms of drift per hour. Open until a real VM was listened to (1.6).
  - RDP: the same ring, and nothing differs. Pouncelot confirms every block at once, so Windows is never slowed down. Open until a real machine was listened to (1.6).
- 5.11 A capture card that was missing when Pouncelot started, or whose sound was, gets its sound when it is plugged in, without a restart. Built in T9 before 5.1 (`plan-t9-sound-player.md`). **Done 2026-12-29.**
  - Decided by the owner on 2026-12-28: Pouncelot never opens the computer's default input for a card, because that can be a microphone. When a card's sound is not found, it stays silent, and one line in the log names the card and says how to set its sound by hand. Names set by hand (`audio_input_device`) that work today keep working. Someone who got a card's sound through the default input has to set the device once.
- 5.12 RDP sound was silent on a Windows 11 virtual machine (owner, 2026-12-29; the picture works). Windows sends no sound unless the device redirection channel `rdpdr` is announced as well ([MS-RDPEA] Appendix A, note 1). The owner decided on 2026-12-29 to announce it with nothing shared: no drives, printers, ports, smart cards or clipboard, every device request is refused, and a test keeps it so. Only with sound on. A few log lines say how far the sound got. Built in T11b (`plan-t11b-rdp-sound-rdpdr.md`). **Done 2026-12-29**; heard on a Windows 11 virtual machine on 2026-12-29 (login works too).
- 5.13 The sound stays off after the system took the sound output away, until Pouncelot is restarted (owner, 2026-12-29: after connecting to the Windows VM over RDP again). The player opens its output again by itself, on all three systems. Plan: `plan-t12c-sound-output-reopen.md`. **Done 2026-12-30**; tried by the owner the same day in a Windows 11 VM: with Pouncelot running, the sound came back by itself in both directions between the VM's own console and RDP (after 9 s going to the console, 1 s going to RDP). Once, on the first start of the new build, there was no sound at all, and that is not explained (1.6).

Not now: VNC sound (neither `vnc-rs` nor basic VNC carries it), microphones, surround sound.

Verify: a tone of known pitch through a test VM; switching sources is silent at once; the owner listens.

## Step 6: Windows and macOS gaps

- 6.1 Whatever step 1 finds.
- 6.2 Windows: Alt+Tab and the Windows key go to the source, only while control is on and the window has focus. A keyboard hook on its own thread behind `InhibitBackend`. 200 lines, **high risk: stuck keys**. Existing ticket 2.7. **Done 2026-12-29** (`plan-t12-system-keys.md`); not tried on a real Windows computer yet (1.6).
- 6.3 Incus on Windows: the experiment, then the bridge. High risk. Existing tickets 2.5 and 2.6. Needs SPICE to work on Windows, checked in a VM first because step 1 comes later. **Built 2026-12-29** (`plan-t13-windows-incus.md`); tried in a Windows 11 VM over SSH, so without a window. **Tried by the owner on 2026-12-29** in a Windows 11 VM with a real Incus server: picture, control, Shift and Ctrl, sound, coming back after a restart of the watched VM, closing, no firewall question. A key held while the source ends was not tried by hand; automated tests cover it. The rest is in 1.7.
- 6.4 Capture cards on Windows and macOS: last. Without the CH9329 there, such a computer can be watched but not controlled. Existing ticket 4.1.
- 6.5 Control when the connection is lost (owner, 2026-12-27; found by T5c). Done with T12 because it is the same code, but in its own commits and on all three systems.
  - The pointer comes back as soon as the connection to the controlled source is lost. If the source is back within 5 seconds, control goes on. If not, control switches off completely and does not come back by itself.
  - The 5 seconds are the default; the time can be changed in the settings.
  - Nothing stays held down: every key and button pressed before the loss is released, on the source too once it is reachable again.
  - Four smaller findings of T5c, each checked first and fixed only if real: control can start behind an open feeds or apps list; the settings take control again of a source whose address changed under the same name; the pointer shows over the picture at a screen edge while controlling (Linux, macOS); after losing and regaining focus the pointer may be free while control is on.
  - Two facts from the review of T5c (4.13, `review-t3-t4-t5c.md`): on macOS the pointer is hidden but never held in the window, because winit 0.30 does not support `Confined` there, only `Locked`, and `capture_pointer` ignores the error; and the pointer can be captured while the window does not have the focus (`feed N` or a changed settings file that lands on a controlled source, closing the settings).
  - **Done 2026-12-29** (`plan-t12-system-keys.md`). The default is 5 seconds, 0 means control does not come back. All findings but one are fixed; the macOS pointer stays as it is, because `Locked` stops the pointer position from changing, which our absolute positions need. Not tried on a real computer yet (1.6).
- 6.6 Take control automatically when the user picks a source (owner, 2026-12-29: "i'd like to indicate that it should auto connect the controls"). A button per source in the sources list, next to "open in new window", with a shortcut key and the same switch in the source's settings; off by default and remembered. Control starts once the picture is there and the source accepts input. Only a choice by the user starts it: never a start of Pouncelot, never a source that comes back. Watch-only sources have no button. Plan: `plan-t12b-auto-control.md`.
- 6.7 "Connecting…" after the countdown (owner, 2026-12-29: "when the countdown hits 1s, it actually tries to connect but that message is there for more than 2-3 seconds"). Each new attempt shows that it is connecting, for network sources and capture cards; a clear message such as a wrong password stays.
- 6.8 A click outside closes the list (owner, 2026-12-29). That click does nothing else; the bar's buttons work at once; the settings page and questions stay as they are.
- 6.9 Holding Right Ctrl alone (owner, 2026-12-29). Only after T12b is merged. **Done 2026-12-30** (`plan-t12d-right-ctrl-alone.md`); not tried on a real computer.
- 6.10 Memory after a Windows session disconnect (owner, 2026-12-30; `plan-t12e-memory-session-disconnect.md`). Unfinished drawings are limited to two, the pointer no longer causes endless redraws, and the log says why an Incus VM is waited for. **Done 2026-12-30.** In a Windows 11 VM, session disconnected and source off: before 917 MB and 19,735 handles after 75 s, growing; after 315 MB and at most 755 handles over 5 min, level, and the window closed at once. That run drew almost nothing; the limit of two was seen to act only in a second copy that redraws without pause (100 skipped draws, 309 MB, level), at much lower pressure than before the fix.
  - Holding Right Ctrl takes or leaves control only if no other key was already down.
  - If a full hold was blocked for that reason, Pouncelot forgets the other keys when Right Ctrl is let go. So the second try works, and a missed key release cannot lock anyone in.
  - Losing the window's focus forgets them too.
  - The mouse gesture and "3 times Right Ctrl" stay as they are.

Not now: Cmd+Tab on macOS (needs a special permission), hardware decoding on the Mac (after the friend's result), paid signing.

## Step 7: Larger refactoring

- 7.1 Remove the old single-target KVM fields from `WindowManager`; only tests set them. Split over several tasks: 24 test call sites. **Done 2026-12-26.**
- 7.2 The rest of `main()` in pieces: command line, config start, window set-up. **Done 2026-12-26.**
- 7.3 `window.rs`: the welcome page, then the clipboard. Pointer and key forwarding last, together. **Done 2026-12-26.**
- 7.4 An error type of our own for `VideoCaptureProvider`, so VNC, SPICE and RDP no longer need FFmpeg. Two tasks. **Done 2026-12-26.**
- 7.5 Optional: move the picture-placement functions from `gamestream_client` to `windowing`. **Done 2026-12-26.**

Not now: a separate crate for passwords and private files; rewriting `window.rs` in one go.

## Where the reviewers disagreed

- **Crate move first or last?** Helium said last, because of open branches. There are none, so it goes first.
- **RDP sound:** Qwen said the protocol had to be written by hand. The library exists on crates.io.
