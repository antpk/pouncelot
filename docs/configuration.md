# Configuration

[Back to the README](../README.md)

The easiest way to configure Pouncelot is in the app itself:

1. Start Pouncelot with no config file. The **welcome screen** lets you tick detected capture cards and add remote PCs (Sunshine/GameStream, VNC, SPICE or Windows) and Incus virtual machines. Click **Save and start** to write `config.yaml` and restart.
2. Press **`F12`** (or click **Settings** on the top bar) anytime to add, edit, disable or remove sources and adjust global options.

If you prefer editing YAML by hand:

```bash
# Write a sample config (never overwrites an existing file);
# replace the example device in it with your own
pouncelot --generate-config

# Or copy the template from the repo (Linux)
mkdir -p ~/.config/pouncelot
cp assets/sample_config.yaml ~/.config/pouncelot/config.yaml
```

## File Locations

| Item | Linux | Windows | macOS |
|---|---|---|---|
| `config.yaml`, `state.yaml` | `~/.config/pouncelot/` | `%LOCALAPPDATA%\Pouncelot\` | `~/Library/Application Support/pouncelot/` |
| `gamestream/`, `secrets.yaml` | `$XDG_CONFIG_HOME/pouncelot/` (default `~/.config/pouncelot/`) | `%LOCALAPPDATA%\Pouncelot\` | `~/Library/Application Support/pouncelot/` |
| Cache | `$XDG_CACHE_HOME/pouncelot/` | `%LOCALAPPDATA%\Pouncelot\cache\` | `~/Library/Application Support/pouncelot/cache/` |
| `pouncelot.log` | none, the log goes to the terminal | `%LOCALAPPDATA%\Pouncelot\` | `~/Library/Application Support/pouncelot/` |
| Device locks | `$XDG_RUNTIME_DIR/project-x/claims` (or `/tmp/project-x-<uid>/claims`) | `%TEMP%\pouncelot\claims\` | `~/Library/Application Support/pouncelot/claims/` |

On Windows and macOS, `POUNCELOT_HOME` (full path) moves all of these into one folder. It is ignored on Linux.

## Upgrading from Project X

- On Linux, if only `~/.config/project-x/` (or the same folder in `$XDG_CONFIG_HOME`) exists at first start, Pouncelot copies `config.yaml`, `state.yaml` and `gamestream/` into `~/.config/pouncelot/`. (`telemetry.jsonl` and `secrets.yaml` are not copied.)
- The old folder is left untouched, and afterwards the two folders are independent. If the copy fails, Pouncelot exits with an error.
- The old `PROJECT_X_*` names still work for `CONFIG`, `MOCK`, `LIVE_SOURCES` and `STARTUP_BENCHMARK`, though `POUNCELOT_*` wins.
- Device locks deliberately keep the `project-x` folder name so old and new copies see each other's locks.

## Configuration Reference

All fields have defaults unless marked required. Most sections reject unknown fields (`deny_unknown_fields`); `devices[]` keeps unknown keys so a config from a newer version can round-trip safely.

### `devices`

Every entry needs a unique (case-sensitive) `name` and **exactly one** source: `by_id`, `gamestream`, `vnc`, `spice` or `rdp`.

Common fields:

| Field | Type | Default | Notes |
|---|---|---|---|
| `name` | string | required | Display name, unique across sources (case-sensitive) |
| `id` | string | none | Stable unique ID used as the password-store key; generated when a password is first saved |
| `enabled` | bool | `true` | `false` hides the source from `F2`, number keys and cycling while keeping its settings |
| `kvm` | object | none | Input forwarding settings (omitted = view-only) |
| `auto_control` | bool | `false` | **Take control when I pick this source** in the settings; see [Taking control on a pick](#taking-control-on-a-pick). Applies without a restart |
| `audio_enabled` | bool | none (treated as `true`) | Sound on or off for this source (capture cards, GameStream, SPICE, Incus and RDP); **Enable audio** in the settings of capture cards and GameStream sources. A change needs a restart. A GameStream host is asked for the same stream either way, and Pouncelot drops the sound when it arrives, so what the host's own speakers do does not change |

**Capture card (`by_id`, Linux only):**

| Field | Type | Default | Allowed values / notes |
|---|---|---|---|
| `by_id` | string | required | `/dev/v4l/by-id/` symlink path |
| `video_node` | string | none | Optional `/dev/videoN` that is used instead of `by_id`, which is still required |
| `preferred_format` | enum | `nv12` | `nv12`, `yuyv` (alias `yuy2`), `mjpeg` (alias `mjpg`) |
| `target_resolution` | string or map | `1920x1080` | `"WxH"` or `{ width, height }`, both > 0 |
| `target_fps` | int | none | `1`–`240`; the rate the card is asked for (60 when not set). If set and higher than `pipeline.fps`, it lifts the frame-rate limit for this card |
| `yuv_color_range` | enum | `full` | `full` or `limited` |
| `yuv_color_matrix` | enum | `bt601` | `bt601` or `bt709` |
| `brightness_offset` | float | none | Brightness correction, read from the first source in the list that is switched on, only |
| `contrast` | float | none | Contrast correction (`0.0`–`4.0`), read from the first source in the list that is switched on, only |
| `audio_input_device` | string | none | ALSA device name (auto-detected if omitted) |
| `controls` | object | none | Optional `brightness`, `contrast`, `saturation`, `hue` (integers) |

**`gamestream`:**

| Field | Type | Default | Allowed values / notes |
|---|---|---|---|
| `host` | string | required | Hostname or IP address |
| `port` | int | `47989` | `6`–`65535` (HTTPS port is `port - 5`) |
| `app` | string | `"Desktop"` | Default app to launch |
| `apps` | list of strings | `[]` | Menu filter/order; empty shows all host apps |
| `resolution` | string or map | `1920x1080` | `"WxH"` or `{ width, height }`, both > 0 |
| `fps` | int | `60` | `1`–`240`; if higher than `pipeline.fps`, it lifts the frame-rate limit for this source |
| `bitrate_kbps` | int | `20000` | `> 0` |
| `codec` | enum | `auto` | `auto`, `h264`, `hevc`, `av1` |

**`vnc`:** (passwords are never stored in YAML; save them in **Settings > Sources**)

| Field | Type | Default | Allowed values / notes |
|---|---|---|---|
| `host` | string | required | Hostname or IP address |
| `port` | int | `5900` | `1`–`65535` |
| `login` | enum | `none` | `none`, `password`, `apple` |
| `user` | string | `""` | Required when `login: apple`; ignored otherwise |

**`spice`:** (passwords are never stored in YAML; save them in **Settings > Sources**)

| Field | Type | Default | Allowed values / notes |
|---|---|---|---|
| `host` | string | required* | Hostname or IP address |
| `port` | int | none | Plain TCP port (`1`–`65535`); set `port`, `tls_port`, or both |
| `tls_port` | int | none | TLS port (`1`–`65535`); preferred when both are set |
| `ca_file` | string | none | Absolute path to a PEM CA file; requires `tls_port` |
| `login` | enum | `none` | `none` or `password` |
| `incus` | object | none | `{ remote, project, instance }` (`project` defaults to `"default"`). Cannot be combined with `host`, `port`, `tls_port`, `ca_file` or `login`. |

\* Not used when `incus` is set.

An `incus` source uses the servers, certificate and key of the Incus client on this computer, so set up the server there first (`incus remote add`). Pouncelot only reads them, from `~/.config/incus`. Since version 7.0.1, Incus keeps them in `%AppData%\incus` on Windows and in `~/Library/Application Support/incus` on macOS; Pouncelot looks there first, and in `.config/incus` in your user folder if only that one is set up. `INCUS_CONF` overrides the folder (see [command-line.md](command-line.md)).

**Starting a stopped VM, resuming a paused one.** While the VM of an `incus` source is stopped, the message has a **Start VM** button, and while it is paused a **Resume VM** button (or press Ctrl+Enter while the button is on screen). These are the only changes Pouncelot makes on a server: one request to start or resume that VM, and only when you ask. It never does either by itself, and it cannot stop or pause a VM. Before sending, it reads the VM's state again: if the VM was stopped, resumed or started somewhere else meanwhile, nothing is sent and the new state shows. Your Incus login needs the right to change the VM's state: a client certificate that manages the server, or one restricted to the VM's project, has it; where rights are given one by one, it is `can_update_state`, part of the `operator` role. If the server says no, Pouncelot says that this login may not start (or resume) VMs.

A VM that is paused while you watch it leaves its picture standing. While the picture of an `incus` source does not change, Pouncelot therefore reads the VM's state from the server every few seconds; this changes nothing there. When the VM is paused, **VM is paused** and the button show over the last picture. Control ends as it does when a connection is lost, and keys and mouse buttons are released in the VM once it runs again. If the state cannot be read, nothing shows.

**`rdp`:** (passwords are never stored in YAML; save them in **Settings > Sources**)

| Field | Type | Default | Allowed values / notes |
|---|---|---|---|
| `host` | string | required | Hostname or IP address |
| `port` | int | `3389` | `1`–`65535` |
| `user` | string | `""` | Windows account name; Pouncelot asks for it before it connects |
| `domain` | string | none | Only in company networks |
| `resolution` | object | `{ width: 1920, height: 1080 }` | Desktop size to ask for, `200`–`8192` each; the machine may choose another one |
| `certificate` | string | none | `sha256:` and 64 hex digits. Written by **Trust this certificate** in **Settings > Sources**; without it nothing is sent to the machine |

**Sound over RDP** is on unless `audio.enabled` or the source's `audio_enabled` is `false`, or `audio.per_device` turns it off. While it is on, Windows plays the machine's sound where you are watching and no longer on the machine's own speakers. With it off, nothing changes on the machine. Only sound is shared: no microphone, clipboard or drives, and it uses the same connection as the picture. Windows sends no sound unless its device redirection channel is announced too, so Pouncelot announces it with nothing shared: no drives, printers, ports or smart cards, and every request for a device is refused. A change needs a restart. If there is no sound, the log lines that begin with `RDP sound` and `RDP device channel` say how far it got (on Linux, start Pouncelot with `RUST_LOG=info`).

#### Taking control on a pick

A source can be marked so that keyboard and mouse control starts by itself when you pick it. Switch it on with the keyboard-and-mouse button in the sources list (`F2`), with the `C` key on the selected row, or in the source's settings. Only sources that can be controlled have the button. The list changes only this one line of `config.yaml`.

- A pick is a click on a row, `Enter`, the source's number key, or **open in new window**. Starting Pouncelot, `Tab` and `Shift+Tab`, and a source that comes back after a lost connection are not picks.
- Control starts once the source's picture is there and it accepts input, within 15 seconds.
- Any key, mouse button or wheel step before that cancels it (moving the pointer does not), and so does leaving the window, opening a list or the settings, or a question for a password.
- When you end control, it stays off until you pick the source again.

**`kvm` (per device):**

| Field | Type | Default | Allowed values / notes |
|---|---|---|---|
| `enabled` | bool | `false` | **Keyboard and mouse control** in the settings. Sources of a network kind that are added in the settings or on the welcome screen get `true`; capture cards do not |
| `serial_port` | string | none | CH9329 serial path (CH9329 support is alpha, Linux capture cards only). Without it, `/dev/ttyUSB<number of the source, from 0>` is tried |
| `baud_rate` | int | `9600` | `9600`, `19200`, `38400`, `57600`, `115200` |
| `toggle_window` | float | `1.0` | `0.1`–`10.0` seconds (alias `toggle_window_sec`); used only by `triple_right_ctrl`, read from the first source in the list that is switched on, only |
| `default_mode` | string | `"relative"` | `"relative"` or `"absolute"` |
| `keyboard_release_delay_ms` | int | `1` | No effect any more; kept so that old files still load |

### `window`

| Field | Type | Default | Notes |
|---|---|---|---|
| `title` | string | `""` | Empty means `"Pouncelot"` |
| `width` | int | `1920` | Must be `> 0` |
| `height` | int | `1080` | Must be `> 0` |
| `x`, `y` | int | `0`, `0` | Window position |
| `monitor_index` | int | `null` | `null` = primary monitor |
| `decorationless` | bool | `true` | Hide title bar and borders |
| `transparent` | bool | `false` | Transparent window background |
| `resizable` | bool | `false` | Allow resizing |
| `screenshot_directory` | string | `null` | `null` = `/tmp` on Linux, system temp dir elsewhere |
| `show_frame_rate` | bool | `false` | Show the pictures per second of the active source, bottom left |

### `input`

| Field | Type | Default | Allowed values / notes |
|---|---|---|---|
| `feed_menu_key` | string | `"F2"` | Opens/closes the feeds list |
| `app_menu_key` | string | `"F3"` | Opens/closes the apps list (GameStream) |
| `settings_key` | string | `"F12"` | Opens/closes the settings panel |
| `fullscreen_key` | string | `"F"` | Toggles full screen (gives way if taken by an older binding or number key) |
| `cursor_dot` | bool | `true` | Show a fading dot when the system cursor is hidden |
| `cursor_dot_in_kvm` | bool | `true` | Show the dot while controlling a target |
| `kvm_gesture` | enum | `hold_right_ctrl` | `hold_right_ctrl`, `hold_mouse_buttons`, `triple_right_ctrl` |
| `kvm_hold_seconds` | float | `1.0` | `0.3`–`5.0` seconds for hold-to-control and hold `Esc`/`Q` to quit |
| `kvm_lost_timeout_seconds` | float | `5.0` | `0.0`–`60.0` seconds to wait for a source that went missing. Control comes back only if the source returns in this time; `0` = no waiting, control goes off at once and does not come back |
| `numeric_keys` | object | `enabled: true` | `mapping` defaults to `"0"`→`0` .. `"9"`→`9`; there is no source `0`, so that key selects nothing |
| `cycling` | object | `enabled: true` | `next_key: "Tab"`, `prev_key: "Shift+Tab"` |
| `edge_detection` | object | `enabled: true` | `sensitivity: 20`, `edges: [top, bottom, left, right]`, `trigger_action: "sidebar"`. Only `sensitivity` has an effect |
| `pulse_confirmation` | object | `enabled: true` | `duration_ms: 300`, `color: "cyan"`. No effect yet |

Hotkey bindings take an optional single modifier (`Shift`, `Ctrl`/`Control`, `Alt`, `Meta`/`Super`) plus one key name from: `Tab`, `Escape`, `Enter`/`Return`, `Space`, `Left`, `Right`, `Up`, `Down`, `Home`, `End`, `PageUp`, `PageDown`, `Insert`, `Delete`, `Backspace`, `F1`–`F12`, `F`. Duplicates fail validation (except the default `fullscreen_key`, which disables itself if taken).

With `hold_right_ctrl`, the hold starts or stops control only if no other key was already down when Right Ctrl went down. If Pouncelot missed a key being let go and still counts it as down, hold Right Ctrl for the full time once without touching anything else, let go and hold it again. On Wayland and macOS, a key that was already held when the window got the focus is not seen.

While you control a source, the pointer comes back as soon as the connection to it is lost, and everything held down there is released once it is reachable again. Control goes on if the source returns within `kvm_lost_timeout_seconds` and you did nothing else meanwhile: switching the source, opening the settings or a list, leaving the window or making the control gesture ends the wait.

On Windows, the Windows keys, Alt+Tab, Alt+Esc and Ctrl+Esc go to the source while you control it and the window has the focus. Ctrl+Alt+Del always stays with this computer, and keys sent by other programs (remote desktop tools, the on-screen keyboard) are not caught.

### `pipeline`

| Field | Type | Default | Allowed values |
|---|---|---|---|
| `fps` | int | `60` | `1`–`120`; the most frames per second, unless the source on screen has a higher rate of its own (GameStream `fps`, capture card `target_fps`) |
| `buffer_count` | int | `4` | `1`–`64` |
| `latency_target_ms` | int | `15` | `1`–`100` |

### `audio`

| Field | Type | Default | Allowed values / notes |
|---|---|---|---|
| `enabled` | bool | `true` | Global audio switch (overrides per-device settings when `false`) |
| `sample_rate` | int | `48000` | `8000`–`192000` |
| `channels` | int | `2` | `1`–`8` |
| `capture_latency_ms` | int | `20` | `2`–`100` |
| `output_device` | string | `null` | Output device name (`null` = system default) |
| `per_device` | map | `{}` | Map of device name → `{ audio_enabled, audio_input_device, sample_rate }` |

If the computer takes the sound output away (a headset is unplugged, another default output is chosen, someone connects to a Windows computer over Remote Desktop), Pouncelot opens it again by itself. It tries after half a second, then less often, up to every 4 seconds, for as long as it runs; no restart is needed. When the `output_device` named here is not there, the default output is used, and Pouncelot does not switch back by itself when the named one returns.

### `monitor`

| Field | Type | Default | Notes |
|---|---|---|---|
| `poll_interval_ms` | int | `1000` | How often capture cards are looked for; must be `> 0`. The sample files set `2000`. |

### `secrets`

| Field | Type | Default | Allowed values / notes |
|---|---|---|---|
| `store` | enum | `keyring` | `keyring` (Secret Service on Linux, Credential Manager on Windows, login keychain on macOS) or `file` (`secrets.yaml` in the config folder) |

`secrets:` is omitted from saved YAML while it stays at its default.
