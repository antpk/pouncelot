# Epic 5: Downloads built by GitHub

Asked for by the owner on 2026-12-23: GitHub Actions builds the download for each system, and the Linux one must not be made for one computer only.

## Facts (checked 2026-12-23)

- Before story 5.1 the AppImage was built on Arch and needed glibc 2.44 (`objdump -T` on the program, libavutil and libavfilter; most other libraries need 2.43). It uses the computer's own glibc, so it started only on systems as new as that: not on current Ubuntu LTS or Debian stable.
- `make windows-zip` builds the Windows download on Linux (76 MB, 141 DLLs). So GitHub needs no Windows computer for it.
- The repository is private, so Actions minutes are limited, and macOS minutes count ten times. GitHub's Macs can build and run the automatic tests, but nobody can look at the picture there. Intel images are expected to end in 2027.

## Requirements

- P5-REQ-01: The Linux download starts on Ubuntu 22.04 and newer, Debian 12 and newer, current Fedora, and SteamOS.
- P5-REQ-02: The Windows zip and the Linux AppImage are built by one workflow, started by hand or by a version tag.
- P5-REQ-03: The Mac app is built and tested by the same workflow for the processor the testers have.
- P5-REQ-04: The downloads carry the licences of what they contain.

## Design

- Linux: build in a Debian 12 or Ubuntu 22.04 image. FFmpeg 9 and spice-gtk are built from source there, FFmpeg with only the decoders Pouncelot uses. That also makes the download much smaller. Not chosen: shipping our own glibc, because the graphics drivers of the computer load into the same program; Flatpak, because capture cards and serial ports need extra permissions there.
- Mac jobs run by hand and for version tags only, because of the minutes.
- Unsigned (D5): the Mac app is signed "ad hoc", and the README says how to open it.

## Decided by the owner (2026-12-23)

- D7: yes, this branch may be pushed and built on GitHub. Pull requests still need asking.
- D8: a friend tests the Mac app later. Their Mac has an Apple processor and probably macOS Tahoe or newer.

## Progress (2026-12-23)

- 5.1: built; runs in containers of all named systems. GitHub's AppImage checked by the owner on my-desktop (asked to try card, sound, KVM, GameStream, SPICE or Incus, and VNC): "that all seems to work". Done.
- 5.2: GitHub's zip starts in the `w11` VM. The job takes about 14 minutes.
- 5.3: GitHub builds the app for Apple processors and runs 1,747 tests there, all passed, the drawing tests on the Mac's own graphics. The job takes about 6 minutes, which count as 60. Open: the friend's test.
- Two traps in the Mac test script, both now failures: no test programs found, and drawing tests that skip themselves without a graphics device.
