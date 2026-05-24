# Story 11.7: Fix V4L2 G_CTRL IOCTL Number — Wrong Bitmask Produces ENOTTY

## Story
**ID:** 11.7
**Key:** 11-7-fix-v4l2-g-control-ioctl-number
**Title:** Fix V4L2 control class mismatch: user-class controls (brightness, contrast) use wrong ctrl_class causing ENOTTY
**Status:** backlog
**Priority:** P1 — Device controls don't work on UVC capture cards
**Estimated Effort:** Trivial (1–2h)
**Dependencies:** None

## Acceptance Criteria
- [ ] `get_ext_control()` uses the correct `ctrl_class` based on the control ID:
  - User-class controls (0x009809xx range) → `V4L2_CTRL_CLASS_USER` (0x00009800)
  - UVC-class controls (0x00990xxx range) → `V4L2_CTRL_CLASS_UVC` (0x00990000)
- [ ] `set_ext_control()` uses the same correct ctrl_class determination logic
- [ ] Device controls work for both standard user controls (brightness, contrast, saturation, hue) and UVC-specific controls (bitrate, power line frequency, etc.)
- [ ] No regression on devices that only expose UVC controls
- [ ] `apply_controls()` falls through correctly to v4l2-ctl subprocess if EXT_CTRLS still fails

## Description
The V4L2 control helper functions in `core_pipeline/src/v4l2_capture.rs` (`get_ext_control()` and `set_ext_control()`) always set `ctrl_class = V4L2_CTRL_CLASS_UVC` (0x00990000), regardless of which control is being accessed.

This works for UVC-specific controls (bitrate, power line frequency) but **fails for standard user-class controls** (brightness, contrast, saturation, hue) because those live under `V4L2_CTRL_CLASS_USER` (0x00009800). When you try to get/set a user-class control via the UVC class namespace, the kernel returns ENOTTY — "Not supported by this device/driver" — even though the control exists on the device.

### The Bug
```rust
// CURRENT (WRONG): Always uses UVC class for ALL controls
pub fn get_ext_control(fd: RawFd, control_id: u32) -> Result<i32, String> {
    let mut ext_ctrls: v4l2_ext_controls = unsafe { std::mem::zeroed() };
    ext_ctrls.ctrl_class = V4L2_CTRL_CLASS_UVC;  // ← WRONG for brightness/contrast/etc.
    ...
}

pub fn set_ext_control(fd: RawFd, control_id: u32, value: i32) -> Result<i32, String> {
    let mut ext_ctrls: v4l2_ext_controls = unsafe { std::mem::zeroed() };
    ext_ctrls.ctrl_class = V4L2_CTRL_CLASS_UVC;  // ← WRONG for brightness/contrast/etc.
    ...
}
```

The controls being set via `apply_controls()` are all user-class:
- `V4L2_CID_BRIGHTNESS` = 0x00980900 (user class)
- `V4L2_CID_CONTRAST` = 0x00980901 (user class)
- `V4L2_CID_SATURATION` = 0x00980902 (user class)
- `V4L2_CID_HUE` = 0x00980903 (user class)

These are all in the range `0x00009800–0x0000ffff`, which maps to `V4L2_CTRL_CLASS_USER`. But the code queries them under `V4L2_CTRL_CLASS_UVC` (0x00990000), so the kernel says "no such control" → ENOTTY.

### The Fix
Determine ctrl_class from the control ID before calling the ioctl:

```rust
/// Determine the correct V4L2 ctrl_class for a given control ID.
fn ctrl_class_for_id(control_id: u32) -> u32 {
    // User class: 0x00009800 to 0x0000ffff
    if (control_id & 0xFFFF0000) == 0x00009800 {
        V4L2_CTRL_CLASS_USER
    }
    // UVC class: 0x00990000 to 0x0099ffff
    else if (control_id & 0xFFFF0000) == 0x00990000 {
        V4L2_CTRL_CLASS_UVC
    }
    // Default to user class for backward compatibility
    else {
        V4L2_CTRL_CLASS_USER
    }
}

pub fn get_ext_control(fd: RawFd, control_id: u32) -> Result<i32, String> {
    let mut ext_ctrl: v4l2_ext_control = unsafe { std::mem::zeroed() };
    ext_ctrl.id = control_id;

    let mut ext_ctrls: v4l2_ext_controls = unsafe { std::mem::zeroed() };
    ext_ctrls.ctrl_class = ctrl_class_for_id(control_id);  // ← FIX
    ...
}
```

### Why the Current Fallback Works (but is slow)
When EXT_CTRLS fails, `apply_controls()` falls back to the `v4l2-ctl` subprocess:
```rust
match set_ext_control(fd, *id, val) {
    Ok(_) => { ... }  // won't reach here for user-class controls
    Err(e) => debug!("EXT_CTRLS failed, trying v4l2-ctl..."),
}
// Fallback works because v4l2-ctl resolves control names to correct IDs/classes internally
```

So the current code "works" only because of the subprocess fallback — which spawns a process for every control set. This is slow and fragile (depends on `v4l2-ctl` binary being installed). Fixing the ctrl_class removes the need for this fallback entirely.

## Files to Touch
- `core_pipeline/src/v4l2_capture.rs` — Add `ctrl_class_for_id()` helper, fix both `get_ext_control()` and `set_ext_control()`. Remove `// Elgato uses UVC class, not user class` comments that are misleading.

## Known Context
- The V4L2 control class ranges are defined in `<linux/videodev2.h>`:
  - `V4L2_CTRL_CLASS_USER` = 0x00009800 (standard video controls)
  - `V4L2_CTRL_CLASS_UVC` = 0x00990000 (UVC-specific extensions)
- The Elgato HD60 X exposes user-class controls via EXT_CTRLS — it's not strictly a "UVC class only" device. Some UVC devices expose both classes.
- v4l2-ctl subprocess is installed on the dev machine and CI container but should not be a hard dependency for control operations.
