# Browsers and BiDi drivers

This page says what Blazer needs to drive browsers other than Chrome/Chromium.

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
