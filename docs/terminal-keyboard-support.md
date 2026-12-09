# Terminal keyboard and paste support

Blazer reads the keyboard through one layer (`crates/blazer-client/src/tui/keymap.rs`)
and identifies the terminal once, at startup, from the environment
(`crates/blazer-client/src/tui/terminal.rs`). The layer turns what each terminal sends
into the same five actions — send, cancel, newline, paste text, paste image — before any
modal sees a key. This page is the prose version of the table that layer uses.

Two things are worth saying before the table:

- **A chord that never arrives cannot be fixed in the app.** Windows Terminal and VS Code (on
  Windows) answer Ctrl+V themselves; GNOME Terminal answers Ctrl+Shift+V. Blazer cannot read a
  key the terminal did not send, so the table says what arrives and the TUI names the way out
  when a paste brings nothing.
- **Pasting is mostly Blazer's job.** Almost no terminal turns a clipboard image into
  anything the app can read. Alt+V makes Blazer read the operating system clipboard
  directly: through `arboard` on Windows (text and image), through `arboard` on Linux
  for the text since lote 138 (Wayland data-control, else X11), and with a program
  everywhere else — `wl-paste`/`xclip` still take the Linux image because they hand the
  encoded file over as it is, and macOS uses `pbpaste`/`pngpaste`. The programs are also
  the fallback of a session arboard cannot reach. VS Code is the exception: it can paste
  an image as a file path.

## The table

`CSI` is `ESC [`. `0x0d` is a plain carriage return (what a terminal sends for Enter),
`0x16` is Ctrl+V, `ESC v` is Alt+V. "Bracketed" is `ESC[200~ … ESC[201~`, which crossterm
delivers as `Event::Paste` because Blazer enables bracketed paste at startup.

| Terminal (`label`) | Keyboard protocol | Shift+Enter | Ctrl+V | Ctrl+Shift+V | Alt+V | Text paste | Image paste |
|---|---|---|---|---|---|---|---|
| kitty (`kitty`) | kitty CSI-u | `CSI 13;2u` | `CSI 118;5u`, or `0x16` without `REPORT_ALL_KEYS` | kitty's paste | `ESC v` / `CSI 118;3u` | Bracketed | Nothing; Alt+V reads the clipboard (kitty also offers OSC 5522) |
| WezTerm (`wezterm`) | kitty CSI-u, opt-in (`enable_kitty_keyboard`) | `CSI 13;2u` when on, `0x0d` otherwise | `CSI 118;5u` when on, `0x16` otherwise | WezTerm's paste | `ESC v` | Bracketed | Nothing; Alt+V reads the clipboard |
| Windows Terminal (`windows-terminal`) | Win32 input records; kitty CSI-u from 1.25 | `Enter+SHIFT` (console record); `CSI 13;2u` from 1.25 | Windows Terminal's paste | Windows Terminal's paste | `ESC v`; `CSI 86;47;118;1;2;1_` under win32 input mode | Bracketed | Nothing; Alt+V reads the clipboard |
| conhost (`conhost`) | Legacy VT; Win32 input records on recent builds | `Enter+SHIFT` (console record) | Console paste | Console paste | `ESC v` | Bracketed (keystrokes on very old builds) | Nothing; Alt+V reads the clipboard |
| VS Code (`vscode`) | Legacy by default; kitty opt-in from 1.109 (`terminal.integrated.enableKittyKeyboardProtocol`); Win32 input opt-in on Windows | `0x0d`, same as a plain send, unless the kitty setting is on | Workbench paste on Windows; `0x16` on Linux and macOS (their paste is Ctrl+Shift+V and Cmd+V) | Workbench paste (paste-selection on some Linux builds) | `ESC v` (macOS needs Option as Meta) | Bracketed | Image path as text (right-click; Ctrl+V image in recent builds) |
| Warp (`warp`) | kitty CSI-u since early 2026 | `CSI 13;2u` | `0x16` | Warp's paste on Linux and Windows | `ESC v` | Bracketed | Nothing; Alt+V reads the clipboard |
| GNOME Terminal / VTE (`vte`) | Legacy (no kitty protocol) | `0x0d`, same as a plain send | `0x16` | VTE's paste | `ESC v` (with Alt as Meta) | Bracketed | Nothing; Alt+V reads the clipboard |
| Alacritty (`alacritty`) | kitty CSI-u from 0.13 | `CSI 13;2u` | `0x16`, or `CSI 118;5u` with the protocol | Alacritty's paste (`Ctrl+Shift+V`) | `ESC v` | Bracketed | Nothing; Alt+V reads the clipboard |
| iTerm2 (`iterm2`) | kitty CSI-u from 3.5 | `CSI 13;2u` | `0x16` (paste is Cmd+V) | `CSI 118;6u` with the protocol, else `0x16` | Option+V composes a character on macOS unless Option is Meta | Bracketed | Nothing; Alt+V reads the clipboard |
| Ghostty (`ghostty`) | kitty CSI-u | `CSI 13;2u` | `0x16`, or `CSI 118;5u` | Ghostty's paste | `ESC v` (macOS composes unless Option is Meta) | Bracketed | Nothing; Alt+V reads the clipboard (apps can use OSC 5522) |
| Anything else (`unknown`) | Legacy | `0x0d` | `0x16` unless the terminal binds it | `0x16` unless the terminal binds it | `ESC v` | Bracketed | Nothing; Alt+V reads the clipboard |

## What each row means for the layer

| Input | Action | Where it comes from |
|---|---|---|
| Enter | `Submit` | `0x0d` in every terminal; Ctrl+Enter and Ctrl+Shift+Enter keep their existing reminder and steer meanings and are not touched by the layer |
| Esc | `Cancel` | `0x1b` in every terminal |
| Shift+Enter | `Newline` | `CSI 13;2u` where a keyboard protocol is on, the console record on Windows, and a pasted line break (already classified by `PasteBurst`) |
| Ctrl+J | `Newline` | `0x0a`, which raw mode keeps for the application; the one line break every terminal can send, protocol or not |
| Bracketed paste | `PasteText` | `ESC[200~ … ESC[201~` |
| Ctrl+V, Ctrl+Shift+V, Ctrl+Alt+V | `PasteClipboard` | `0x16` or the CSI-u forms, in the terminals that forward them |
| Alt+V | `PasteImage` | `ESC v` or `CSI 118;3u` |

### Terminals that keep Ctrl+V

Windows Terminal and conhost answer Ctrl+V with their own paste and never send `0x16`. VS Code
does the same on Windows only: on Linux the terminal paste is Ctrl+Shift+V and on macOS it is
Cmd+V, so Ctrl+V reaches the application there. That is fine for text (the paste arrives as a
bracketed paste) and invisible for an image-only clipboard (nothing arrives at all). The first
time a paste brings no text and no image, the TUI says once which terminal is keeping the chord
and offers the three ways that do work: Alt+V, dragging the image file into the window (the
terminal pastes its path) and `/attach <path>`. Over SSH the notice changes, because Alt+V reads
the remote machine's clipboard: only dragging or `/attach` can cross.

### Terminals that do not do bracketed paste

A terminal without bracketed paste — a console-API read on Windows, a very old `conhost`, a
multiplexer that drops the sequence — sends what was pasted as a burst of very fast key presses,
and a file dropped on the window arrives the same way, as its quoted path. Those keys are held
back and released as one `PasteText`, the same door a bracketed paste takes, so the paste appears
at once instead of letter by letter, a dropped image or video becomes an attachment, a long paste
becomes one chip, and an Enter inside the burst is a line break and never a send. Typing is not
affected: a hand does not type under 8 ms apart, and a burst whose characters never reached the
composer — a modal owns the keyboard, an approval is on screen — is typed out key by key.

### Terminals that keep Ctrl+Tab

`Ctrl+Tab` walks the sub-agent panels, and it is the chord with the least luck of the
lot: Windows Terminal uses it to move between its own tabs, and a terminal that does
not speak the kitty protocol has no way to send a Tab with Control on it at all — the
byte is the same `0x09` a plain Tab sends. Where it does arrive, it works. Where it
does not, `Alt+→` and `Alt+←` do exactly the same and always arrive, and `Alt+0`
to `Alt+9` still jump straight to a panel by its number. `/help` names all three.

### Terminals that cannot tell Shift+Enter from Enter

GNOME Terminal/VTE, conhost on older Windows builds, VS Code without the kitty setting and
Warp before 2026 send `0x0d` for Shift+Enter, exactly as they do for a plain send. There is
no byte to recover. The line breaks that always work are:

- **Ctrl+J** (`0x0a`), handled by the input layer everywhere.
- **`\` + Enter**, the existing convention.
- A terminal key binding that sends `\n` (the common VS Code recipe for Shift+Enter).

## Checking your terminal

- `BLAZER_INPUT_TRACE=1 blazer` writes `~/.blazer/input-trace.log`. Its first line names
  `TERM`, `TERM_PROGRAM`, the OS and whether the kitty flags were pushed; every event after
  it is one line (a paste prints its length, never its text).
- `RUST_LOG=blazer::keys=debug blazer` logs the detected profile (`terminal`, `protocol`,
  `multiplexer`, `wsl`, `ssh`) and every key press with its code, modifiers and kind.
- `BLAZER_KEYBOARD_PROTOCOL=off` refuses the kitty flags even when crossterm's probe
  answers; `=on` forces them. Use it to tell "the terminal does not support this" from
  "the app asked and something broke".
- The kitty flags are never pushed for xterm.js inside a WSL shell: CSI-u there breaks
  dead-key composition. That is the same conservative choice codex makes.

## What is not covered

- **Multiplexers.** tmux passes CSI-u only when configured with `extended-keys csi-u`
  (`set -s extended-keys on` plus `terminal-features` for the outer terminal). Without it
  the outer protocol is re-encoded and Shift+Enter can disappear. screen and zellij have
  their own versions of the same problem; the profile records the multiplexer but does not
  change what the terminal underneath can do.
- **SSH.** The TUI runs on the remote machine, so its clipboard is the remote one. Alt+V
  cannot reach the local picture; dragging the file or `/attach` is the way.
- **macOS "Option as Meta".** Without it, Option+V types a character in iTerm2, Ghostty and
  VS Code instead of sending `ESC v`.
- **Image paste on Wayland without a clipboard tool.** `arboard` needs `wl-clipboard`
  support; without it the image read fails and the notice offers `/attach`.
- **The exact Windows build that added win32 input mode to conhost** is not documented;
  the table describes the console record path, which is what crossterm reads.

## Sources

- kitty keyboard protocol: <https://sw.kovidgoyal.net/kitty/keyboard-protocol/> and
  clipboard/OSC 5522: <https://sw.kovidgoyal.net/kitty/clipboard/>
- WezTerm key encoding: <https://wezterm.org/config/key-encoding.html>,
  `enable_kitty_keyboard`: <https://wezterm.org/config/lua/config/enable_kitty_keyboard.html>,
  default keys: <https://wezterm.org/config/default-keys.html>
- Windows Terminal 1.25 and the kitty protocol:
  <https://devblogs.microsoft.com/commandline/windows-terminal-preview-1-25-release/>;
  Ctrl+V as paste: <https://learn.microsoft.com/en-us/windows/terminal/customize-settings/actions>
- VS Code 1.109 keyboard protocol: <https://code.visualstudio.com/updates/v1_109>;
  `terminal.integrated.enableWin32InputMode` and image paste:
  <https://github.com/microsoft/vscode/issues/301603>
- Alacritty 0.13 changelog: <https://alacritty.org/changelog_0_13_0.html>
- iTerm2 CSI-u: <https://iterm2.com/documentation-csiu.html>
- GNOME Terminal copy/paste: <https://help.gnome.org/gnome-terminal/txt-copy-paste.html>;
  VTE kitty-protocol issue: <https://gitlab.gnome.org/GNOME/vte/-/issues/2601>
- Warp keyboard shortcuts: <https://docs.warp.dev/getting-started/keyboard-shortcuts>
