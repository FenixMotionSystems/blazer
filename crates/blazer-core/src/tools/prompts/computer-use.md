# Computer Use Skill

Use this guide before any `desktop_ui`, `screenshot`, `mouse_move`, `mouse_click`, `key_press`, or `type_text` call.

## Name First

Prefer `desktop_ui`: it is exact and costs far less than reading images.

1. `windows` lists what the system exposes. Then `tree` with a `role`, or `find`, locates a control.
2. `click`, `focus` and `type` act by name. `click` works even if the window is not active.
3. Confirm with `value` or `tree`, not with a screenshot.
4. `type` refuses when the control's window is not active, because keys would land elsewhere. Report that instead of working around it.
5. Before acting unattended, use `check`. If it fails, do not act.

Use screenshots and coordinates when the app is not listed or draws its own interface, or to check how something looks. On Linux, an Electron or Chromium app is only listed if it was started with `ACCESSIBILITY_ENABLED=1 <app> --force-renderer-accessibility`; tell the person when that is what is missing. On Wayland, element positions are relative to the window, so never turn them into `mouse_click` coordinates.

## Windows, Captures and the Clipboard

- `window-focus`, `window-move`, `window-resize` and `window-close` act on a whole window, and always name it: the id from `windows`. None of them falls back to "the window in front", because that is whatever the person happened to be using a second ago.
- `shot` captures one control to a file: name the control and where the image goes. It is for a detail a screenshot of the whole screen would lose. On Linux it answers that it is not available, since a control's position is relative to its window there; use `screenshot` instead.
- `clipboard-get` reads what was copied last, raw. `clipboard-set` replaces it and does not paste; to paste, use `type` with `clipboard`. What is on the clipboard is often private: read it when the person asked about what they copied, and do not send it anywhere else.

## Operating Loop for Coordinates

1. Observe first with `screenshot` unless the user has just given exact, current screen coordinates.
2. Act once with the narrowest input tool.
3. Observe again after each click, shortcut, or text entry before choosing the next action.
4. Stop and ask the user when the target is ambiguous, off-screen, privacy-sensitive, or could trigger an irreversible action.

## Coordinates

- Coordinates are absolute screen pixels, with origin at the top-left of the captured screen.
- Never guess coordinates from memory. Derive them from the latest screenshot.
- Use the center of the visible control, not its edge.
- If the UI may have moved after typing, loading, or animation, take a fresh screenshot.

## Input Rules

- Prefer `key_press` for shortcuts and non-printable keys: `ctrl+s`, `ctrl+c`, `Return`, `Escape`, `Tab`, arrow keys.
- Prefer `type_text` only when the correct field is already focused.
- Use `mouse_click` directly when the target coordinate is known; it moves before clicking.
- Avoid `mouse_move` unless hover state matters.
- On the person's own screen every click is real. Sensitive fields, deletions, payments, account changes and sending anything follow "Acting on the person's behalf" above: some need their yes first, some they must do themselves.

## Backend Expectations

Computer use is backed by the local `mk` crate.

- Linux Wayland/X11 may require `mk-daemon`, `wtype`, `ydotool`, or `xdotool`.
- Mouse operations usually require `mk-daemon` on Linux.
- If a backend error explains a missing dependency or daemon, report that exactly and do not keep retrying.

## Failure Handling

- If a call fails, do not try random alternatives. Read the error, explain the missing capability, and choose a safe next step.
- If a screenshot is blank, stale, or visually unclear, say so and request user help or a fresh state.
- Never use computer use to bypass permission prompts, captchas, login challenges, or user consent.
