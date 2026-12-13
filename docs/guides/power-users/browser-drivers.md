# Browsers and BiDi drivers

This page says what Blazer needs to drive browsers other than Chrome/Chromium.

## Turning it on: a switch of the session, off at the start

Driving a browser and driving your mouse are the two tools that reach outside
the conversation, so neither is on when a session starts. They are turned on from
the TUI, in the session you are in:

```text
/tools browser        # or /browser
/tools computer-use   # or /computer-use
```

- **Every session starts with both off.** A new session, another window, a
  session you resume: off.
- **The switch belongs to that session and to nothing else.** Turning the
  browser on in one session does not turn it on in another, and a sub-agent
  inherits it from the turn that spawned it.
- **Nothing is written down.** The switch is not saved in `client.toml`, not in
  the session file, and not in the environment: closing the session forgets it,
  and a reopened session starts closed again. That is the point — a setting that
  survives is a browser that opens itself one day without anybody asking.
- A bare `/tools` opens the panel, where Enter flips a row; the panel also holds
  the connectors switch, the thinking block and the commit co-author.

Until the switch is on, a call to `browser_open` or to the computer-use tools is
refused, and the refusal says where to turn it on. The model does not get to
enable them by asking.

## Selection: detection, the selector, and what is remembered

Blazer keeps one `browser_*` tool interface. The model does not choose the
protocol, and it does not choose the browser either.

Every browser that is installed is a row, and each row carries the transport it
would use:

| Browser | Transport | Needs |
|---|---|---|
| Chrome, Chromium, Brave | CDP (`chromiumoxide`) | nothing else |
| Firefox, Firefox ESR, LibreWolf | WebDriver BiDi | `geckodriver` |
| Edge | WebDriver BiDi | `msedgedriver` |
| Safari | WebDriver BiDi | `safaridriver` (macOS) |

Detection looks where each system keeps them — `PATH` and the usual binary
directories, Flatpak and Snap export folders on Linux, `/Applications` on macOS,
`Program Files` on Windows — and an environment variable
(`CHROME_PATH`, `FIREFOX_PATH`, `GECKODRIVER_PATH`…) pointing straight at a
binary wins over every search.

- **One browser installed: it is used without asking.**
- **Several installed and nobody has chosen:** `browser_open` refuses and names
  the selector. It never opens a window the person did not ask for.
- **The selector:** `/tools browser choose` lists what was found, what each one
  would drive with, and what it is missing. `/tools browser choose firefox`
  saves that choice; a bare `/tools browser` keeps switching the session's
  browser door on and off.
- **It is remembered** in `[browser] id` in the client config, under the same
  lock as every other setting of this client, so the next session starts on the
  same browser. A saved browser that is no longer installed is reported when the
  browser is opened, not silently swapped for another one.
- **`BLAZER_BROWSER=chromium|firefox|edge|safari`** still works and is the fallback
  for a surface with no selector. What the selector saved wins over it: the
  environment is the older door.

What the model sees does not change with the browser: same tool names, same
arguments, same output shape.

### What WebDriver BiDi cannot do (yet)

Two reads are CDP's own, and over BiDi they answer with that instead of a made-up
result:

- `browser_snapshot` — the accessibility tree. Use `browser_content` or
  `browser_evaluate` on Firefox; pick a Chromium-family browser when you need
  the tree and the `[ref=…]` ids.
- `browser_click_ax` — the refs come from the tree above, so they do not exist
  over BiDi. Use `browser_click` with a selector.

`browser_resize` with the `mobile` preset applies the size over BiDi but says
that touch emulation is not available: it is a CDP emulation, and reporting it
as applied would be a claim the page would contradict.

## When the driver is missing

Blazer must say something a person can act on:

1. which browser was detected;
2. which driver is missing;
3. a link to Blazer's documentation;
4. a link to the driver's official documentation;
5. the recommended command or procedure to install it.

Automatic installation can be offered as an explicit action of the person when
the system and the package manager are known. It must never run silently from a
model instruction, and no binary may be downloaded without a confirmation.

## Quick diagnosis

If Chrome/Chromium works and Firefox or Edge does not:

1. check that the browser is installed;
2. check that the matching driver exists and is executable;
3. check that the driver is on `PATH`;
4. restart Blazer's browser session after installing it.

The transport is a backend decision. It does not change the names, the
arguments or the output format of the tools the model sees.
