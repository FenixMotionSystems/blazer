# Computer Use Skill

Use this guide before any `screenshot`, `mouse_move`, `mouse_click`, `key_press`, or `type_text` call.

## Operating Loop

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
