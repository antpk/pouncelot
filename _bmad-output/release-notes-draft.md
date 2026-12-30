Pouncelot 0.2.0 adds Windows machines over Remote Desktop, sound from virtual machines, and many fixes for daily use.

## The cats report

| | |
|:---:|---|
| <img src="https://raw.githubusercontent.com/antpk/pouncelot/v0.2.0/assets/pouncelot.svg" alt="Woodsy" width="72"><br>**Woodsy** | "Pick a computer and I take the controls. No, I can't drive. Yes, I have a bow tie." |
| <img src="https://raw.githubusercontent.com/antpk/pouncelot/v0.2.0/assets/cat-link.svg" alt="Link" width="72"><br>**Link** | "Still connecting. Have you tried sitting on it?" |
| <img src="https://raw.githubusercontent.com/antpk/pouncelot/v0.2.0/assets/cat-emma.svg" alt="Emma" width="72"><br>**Emma** | "They put my face on every error message. This is a stitch-up. I want a lawyer. And tuna." |

## Downloads

| System | File |
|---|---|
| Linux (Ubuntu 22.04, Debian 12, Fedora or newer; SteamOS) | `pouncelot-0.2.0-x86_64.AppImage` |
| Windows 11 (Windows 10 should work, but has not been tried) | `pouncelot-0.2.0-windows-x86_64.zip` |
| macOS 13 or newer, Apple processor | `pouncelot-0.2.0-macos-arm64.zip` |

The files are not signed, so Windows and macOS warn the first time. [How to open them](https://github.com/antpk/pouncelot#downloads)

## What is new

- **Windows machines over Remote Desktop (RDP)**, with sound.
- **Link and Emma are in the app.** Link keeps you company while it connects or waits, Emma when something went wrong: a big cat in the middle while there is no picture, a small one in the corner over the last picture. Pages that ask you for something have no cat.
- **Sound from SPICE and Incus virtual machines.**
- **Incus virtual machines on Windows.**
- **The welcome screen offers Incus virtual machines**, so a new install can start with one.
- **Take control when you pick a source.** Switch it on per source in the list (`F2`), with `C`, or in the source's settings.
- **A lost connection gives your pointer back at once.** If the source returns within 5 seconds, control goes on. You can change the time.
- **Windows keys and Alt+Tab go to the source** while you control it (on Windows).
- **Capture cards:** an unplugged card shows a message, and comes back by itself when you plug it in again.
- **Sound comes back by itself** after the computer took the sound output away, for example when a headset is unplugged.
- **Show frame rate**, a new switch under Settings > Display.
- A click outside a list closes it, and "Connecting…" shows while a source is connecting.
- **Windows:** leaving or disconnecting the desktop session Pouncelot runs in no longer makes its memory grow and grow, and an unchanged picture is not drawn again and again.
- **The version is shown** in the first line of the log, with `--version` and in the settings.
- Right Ctrl takes or leaves control only when no other key is already held.
- Fixes: Shift+Tab goes to the previous source, a hidden mouse pointer comes back, one slow picture no longer switches off the frame-rate limit, and error messages in the log now have their text.

## What works

- VNC, GameStream (Sunshine), RDP, and SPICE and Incus virtual machines
- Capture cards and webcams on Linux, with control through a CH9329 adapter (alpha)
- Keyboard and mouse control, a list to switch between sources, second windows, full screen

## Good to know

- **Not tried by a person on a real computer:** the Link and Emma messages, the Incus list on the welcome screen, what happens on a lost connection, the Windows keys, the new Right Ctrl rule, and taking control when you pick a source.
- **Apple processors:** GitHub builds that version and runs its tests, but it was not tried on a real Mac. An Intel Mac was tried by hand, without RDP.
- **Windows:** VNC and GameStream pictures were tried on a real computer. Incus and the memory fix were tried only in a Windows 11 virtual machine. SPICE, GameStream sound and RDP sources were not tried with Pouncelot on a real Windows computer.
- **Sound** from virtual machines and over RDP was heard by a person. Sound coming back by itself was tried only in a Windows 11 virtual machine. Detailed checks (pitch, left and right, lip sync, an hour of play) are still open.
- **Capture cards** work only on Linux. Losing one and getting it back was tested with a scripted card, not by pulling a real one. Pouncelot no longer uses the computer's default input, which can be a microphone: if your card is silent now, set `audio_input_device` once.
- **RDP** needs Remote Desktop switched on, which Windows Home editions do not have. While you are connected, that machine's screen is locked, and with sound on its speakers stay quiet.
- **SPICE and RDP:** connect only to machines you trust.

If something goes wrong, please [open an issue](https://github.com/antpk/pouncelot/issues) and add `pouncelot.log` (Windows and macOS; copy it before you start Pouncelot again) or, on Linux, what it prints in a terminal. Look through it first: it can contain names and addresses of your computers.
