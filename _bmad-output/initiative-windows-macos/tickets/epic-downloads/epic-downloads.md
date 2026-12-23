# Epic 5: Downloads built by GitHub

Asked for by the owner on 2026-12-23: GitHub Actions builds the download for each system, and the Linux one must not be made for one computer only.

## Facts (checked 2026-12-23)

- The AppImage is built on Arch and needs glibc 2.44 (`objdump -T` on the program, libavutil and libavfilter; most other libraries need 2.43). It uses the computer's own glibc, so it starts only on systems as new as that: not on current Ubuntu LTS or Debian stable.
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

## Open for the owner

- D7: may the branch be pushed, so that the workflow can be tried?
- D8: does the friend's Mac have an Apple or an Intel processor, and which macOS?
