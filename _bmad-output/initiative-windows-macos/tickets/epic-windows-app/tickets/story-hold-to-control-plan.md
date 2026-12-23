# Hold to control, and buttons for Control and Quit

Owner's decision, 2026-12-23: Right Ctrl held for one second starts and stops
control on every system. The time is a setting. Holding both mouse buttons and
pressing Right Ctrl three times stay as choices.

## Settings

- `input.kvm_gesture`: `hold_right_ctrl` (default), `hold_mouse_buttons`, `triple_right_ctrl`.
- `input.kvm_hold_seconds`: default 1.0, allowed 0.3 to 5.0. Used by the two hold gestures.
- `kvm.toggle_window` stays per source and only matters for the triple press.
- `InputConfig` refuses unknown fields, so an older Pouncelot could not read a
  file holding the new ones. They are written only when they differ from the default.
- Both apply without a restart.

## Gesture rules

- The time starts at a real key press, never at a repeat, and only with focus.
- It fires while the key is still down. A new press is needed before it fires again.
- Any other key, a mouse button or the wheel cancels a Right Ctrl hold, so
  Ctrl+C, Ctrl+click and Ctrl+wheel stay normal.
- The mouse hold starts when the second of left and right goes down. Releasing
  either, any key, another button, the wheel or moving more than 12 points cancels it.
- Losing focus, an open list, panel or welcome page, or a changed setting cancels both.
- During control the source sees the key or buttons go down as usual. Stopping
  control already sends "release everything", so nothing stays held there.
- No thread and no timer: the window wakes every 16 ms and checks the time.

## Top bar

- Right end, from the right: Quit, Full screen, Settings, Apps, Control.
  In a narrow window the key hints go first; Quit and Control stay.
- Control shows only when the active source can be controlled. Its hint names the gesture.
- The buttons work with control off, like Settings. During control the pointer
  belongs to the source, so the "KVM ACTIVE" notice says how to stop.
- Quit takes the same way out as Esc.

## Moving the window and full screen

Asked for by the owner on 2026-12-23.

- Dragging an empty part of the bar moves the window (winit `drag_window`). The
  drag starts after 4 points of movement, so a click stays a click. Buttons and
  the feed name do not drag. Nothing moves in full screen.
- "Full screen" in the bar, a double click on an empty part of the bar and the
  key F switch full screen on and off, on the monitor the window is on
  (borderless). The key is a setting, `input.fullscreen_key`, checked for
  clashes like the other hotkeys.
- F works only with control off, no open list, panel or text field, no
  modifier held, and never on a repeat.
- Leaving full screen gives back the old size and place. Full screen is not
  remembered for the next start.
- The system does the moving: under Wayland and X11 the release may never
  arrive, so the pressed state is dropped when the drag starts.

## Hold to quit, and the countdown

Asked for by the owner on 2026-12-23. Today one tap of Esc, or a double tap of
Q, closes the app at once.

- Holding Esc or Q quits, with the same hold time as the control gesture. It
  replaces the tap and the double tap. Ctrl+C, the Quit button and the window's
  own close button stay as they are.
- When the time is up, the notice says "Let go to quit" and Pouncelot closes on
  the release. Closing earlier typed the key's repeats into the next app (found
  by the owner on 2026-12-23).
- A tap does not quit. It shows "Hold Esc to quit" (or Q) for two seconds. In
  full screen a tap of Esc leaves full screen; holding on still quits.
- Only with control off, no list, panel, welcome page or text field open, and
  no modifier held. Another key, a click, the wheel or losing focus cancels.
- While any hold runs, a small notice in the middle of the window counts down
  with a filling bar: "Quitting in 0.6 s", "Control in 0.6 s", "Stopping
  control in 0.6 s". It appears after 0.2 s, so taps and Ctrl+C do not flash it,
  and goes at once when the hold is cancelled.

## Notices when control starts, stops or is lost

Asked for by the owner on 2026-12-23. The two existing notices get plain words,
and the third is new:

- start (green): "Control on — hold Right Ctrl for 1 s to stop";
- stop (amber): "Control off";
- the source stops taking input during control (red): "Control lost — the
  connection to NAME was interrupted". Once per loss, not on every failed key.

## Notice after switching source

Asked for by the owner on 2026-12-23. For about two seconds after a switch, and
at the start, a small notice at the bottom right says what the source allows:

- can be controlled: "Hold Right Ctrl for 1 s to control" (words follow the setting);
- cannot be controlled: "View only".

It must not cover the switch pulse in the same corner, must not take clicks,
and gives way to an error or password message. It stays hidden during control.

## Pieces

1. Config, validation, settings page, live apply (Qwen).
2. Detector and window wiring (Qwen, alone).
3. Top bar buttons and the notice (Qwen).
4. Notice after switching source (Qwen).
5. Full screen: key, button, double click (Qwen).
6. Dragging by the bar (Qwen).
7. Hold to quit and the countdown.
8. Review by Helium and Opus, full tests on Linux and Windows, try-out.
