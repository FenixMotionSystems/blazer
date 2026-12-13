# Browser Use Skill

Use this guide before any `browser_*` call.

## Operating Loop

1. Start with `browser_open` only when no browser session exists; otherwise use `browser_navigate`.
2. Inspect structure with `browser_snapshot` before clicking whenever possible.
3. Prefer `browser_click_ax` with a `browser_snapshot` ref over coordinate clicks.
4. Use `browser_wait_for` after navigation, clicks that load content, form submits, or async UI changes.
5. Verify with `browser_snapshot`, `browser_content`, `browser_console`, or `browser_screenshot` before claiming success.

## Choosing The Right Inspection Tool

- `browser_snapshot`: first choice for finding interactive elements. It returns compact roles, names, and backend refs.
- `browser_content`: use for page text or HTML extraction. Always keep `max_chars` bounded.
- `browser_screenshot`: use for visual layout, styling, canvas, or when the accessibility tree is insufficient.
- `browser_console`: use for JavaScript errors and warnings.
- `browser_network`: use when data loading, status codes, or request failures matter.

## Which Browser Is Behind The Tools

The tools are the same whichever browser answers, and the person chose it, not
you. `browser_open` says which transport it opened with.

- **Chromium families speak CDP.** Everything above works, `browser_snapshot`
  and `browser_click_ax` included.
- **Firefox, Edge and Safari speak WebDriver BiDi.** The tools are the same, but
  the accessibility tree is a CDP read: `browser_snapshot` and
  `browser_click_ax` answer that they are not available over this transport and
  name what to use instead. On those browsers read with `browser_content` or
  `browser_evaluate` and act with `browser_click` plus a selector.
- **Do not swap the browser to get a tool back.** The choice is the person's; if
  the tree is what the task needs, say so and let them switch with
  `/tools browser choose`.
- A refused read is not a broken page: the session stays open and the next tool
  call still works on it.

## Interaction Rules

- Do not click by CSS selector unless the selector is stable and specific.
- Do not click by coordinates unless snapshot/selector paths are unavailable and a screenshot has confirmed the target.
- Type only after focusing a known input. Prefer `{ "selector": "..." }` with `browser_type`.
- Use `browser_resize` before responsive checks, then inspect again.
- Keep browser sessions open across related steps; close them only when done or when state must be reset.

## Token Discipline

- Never dump whole HTML or console logs by default.
- Use `max_chars` for `browser_content`, `browser_console`, and `browser_snapshot` when the page may be large.
- Prefer a small snapshot plus targeted evaluate over broad extraction.

## Failure Handling

- If no browser is open, call `browser_open`; do not retry dependent tools.
- If an element is not found, inspect with `browser_snapshot` or wait for it with `browser_wait_for`.
- If navigation or async UI is uncertain, wait and verify instead of issuing more clicks.
- Never solve a captcha or answer a login or payment challenge for the person; hand it to them. Which actions need their yes first is set out in "Acting on the person's behalf" above.
