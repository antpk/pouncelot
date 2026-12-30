Pouncelot 0.2.1 is a small release: you can start or resume an Incus virtual machine from the app, and the sound switch of a GameStream source now works.

## The cats report

| | |
|:---:|---|
| <img src="https://raw.githubusercontent.com/antpk/pouncelot/v0.2.1/assets/pouncelot.svg" alt="Woodsy" width="72"><br>**Woodsy** | "Stopped? Paused? Click the button. I'm a cat, not an alarm clock." |
| <img src="https://raw.githubusercontent.com/antpk/pouncelot/v0.2.1/assets/cat-link.svg" alt="Link" width="72"><br>**Link** | "Resume VM. Resume nap. Only one of these has a button." |
| <img src="https://raw.githubusercontent.com/antpk/pouncelot/v0.2.1/assets/cat-emma.svg" alt="Emma" width="72"><br>**Emma** | "The picture stopped and for once it says why. Not my fault. Where is my tuna?" |

## Downloads

| System | File |
|---|---|
| Linux (Ubuntu 22.04, Debian 12, Fedora or newer; SteamOS) | `pouncelot-0.2.1-x86_64.AppImage` |
| Windows 11 (Windows 10 should work, but has not been tried) | `pouncelot-0.2.1-windows-x86_64.zip` |
| macOS 13 or newer, Apple processor | `pouncelot-0.2.1-macos-arm64.zip` |

The files are not signed, so Windows and macOS warn the first time. [How to open them](https://github.com/antpk/pouncelot#downloads)

## What is new

- **Start VM:** a stopped Incus virtual machine now has a button that starts it. You can also press Ctrl+Enter.
- **Resume VM:** the same for a paused virtual machine.
- Both happen only when you ask. Pouncelot never starts or resumes a machine by itself.
- **Paused while you watch:** after a few seconds Pouncelot says that the machine is paused, instead of showing a frozen picture. If you were controlling it, you get your pointer back.
- **GameStream sound:** a source with its sound switched off is now silent. Its settings have a new **Enable audio** box. A change needs a restart.

## Good to know

- **Tried by a person**, from a Linux computer with a real Incus server: Start VM on a Linux and a Windows 11 virtual machine, Resume VM and the pause while watching on a Linux virtual machine. Link's message was also seen on a real computer. The GameStream sound switch was tried with a real Sunshine computer: silent after a restart when off, and sound again when on.
- **Not tried:** the new buttons from Windows or macOS, and an Incus login that may not start machines.
- **Your Incus login** needs the right to change a machine's state for the two new buttons. See [configuration](https://github.com/antpk/pouncelot/blob/v0.2.1/docs/configuration.md).
- Everything else is as in 0.2.0, so please read the [0.2.0 notes](https://github.com/antpk/pouncelot/releases/tag/v0.2.0) too.

If something goes wrong, please [open an issue](https://github.com/antpk/pouncelot/issues) and add `pouncelot.log` (Windows and macOS; copy it before you start Pouncelot again) or, on Linux, what it prints in a terminal. Look through it first: it can contain names and addresses of your computers.
