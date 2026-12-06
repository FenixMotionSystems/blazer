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

## Selection

Blazer keeps one `browser_*` tool interface. The model does not choose the
protocol.

- Chrome and Chromium use CDP through `chromiumoxide`.
- Firefox, Edge and Safari are detected as BiDi options and need their driver.
- Selection and the BiDi diagnostic messages are ready, but the BiDi transport
  is not enabled in the runtime that opens sessions yet; for now a BiDi choice
  reports that limitation and does not fall back to opening the browser over CDP.
- If only one usable browser is installed, Blazer can detect it by itself.
- If several are installed, the person picks one in the browser selector, even
  when one of them still needs its driver installed.
- An explicit preference always wins over detection.

In the local runtime the explicit preference is set with
`BLAZER_BROWSER=chromium|firefox|edge|safari`. It is the person's configuration,
not an argument the model can pick. When it is not set, Blazer uses the only
usable browser; when there are several, it returns the options and asks for an
explicit choice.

Chrome/Chromium stays the default path because it needs no extra WebDriver.

## What a driver is

The BiDi backend talks to a small WebDriver process that bridges Blazer and the
browser. Its name depends on the browser and the system:

- Firefox: `geckodriver`;
- Edge: `msedgedriver`;
- Safari: `safaridriver`, shipped with macOS.

The driver has to be on `PATH` or in a location Blazer can be told about.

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

The BiDi abstraction is a backend decision. It does not change the names, the
arguments or the output format of the tools the model sees. The BiDi transport
can be added behind this same interface without turning the protocol into a
decision for the model.
