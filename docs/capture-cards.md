# Capture cards

[Back to the README](../README.md)

Capture cards are supported on **Linux only** via V4L2.

## Format Guide

| Format | Notes |
|---|---|
| `nv12` | Preferred when the card supports it; lowest CPU work and sent directly to the GPU shader. |
| `yuyv` | Uncompressed YUV 4:2:2; split into Y and UV planes for the GPU shader. |
| `mjpeg` | Compressed; decoded per frame on the CPU. Used as a fallback when NV12/YUYV are unavailable. |

Some MacroSilicon USB3 cards lack NV12 at higher resolutions (or report MJPG while sending raw YUV); `core_pipeline` ranks YUYV above MJPG for them and includes a raw-YUV fallback. The Elgato HD60 X is referenced in code/tests for NV12 at 1440p@60 and uses `VIDIOC_G/S_EXT_CTRLS` (with a `v4l2-ctl` fallback) for hardware controls. Other specific devices and framerate limits are not confirmed by automated tests in this repo.

## Finding a Capture Card

```bash
pouncelot --list-devices
ls -la /dev/v4l/by-id/
```

Use `/dev/v4l/by-id/` symlinks rather than `/dev/videoN`, since node numbers can change between boots. `--list-devices` uses `v4l2-ctl`, from the package `v4l-utils`. If nothing appears, check that the card is plugged in with an active HDMI source and that your user is in the `video` group (`sudo usermod -aG video $USER`, then log out and in again).

## Unplugging a card

If the card you are watching is unplugged, Pouncelot says so and keeps the other sources usable. Plug it in again and picture and sound come back by themselves, unless you chose another source in the meantime. A card that returns three times within a minute stays away until you choose it again. This was tested with a scripted card, not yet by pulling a real one.

## Sound of a card

Pouncelot looks for the card's own sound input. It never opens the computer's default input, which can be a microphone. If it finds none, the card stays silent and the log names it: set `audio_input_device` for that source (see [Configuration](configuration.md#devices)).
