# Desktop notices

Blazer tells you when it needs you or is done, through the desktop's own
notification server. This page says when a notice appears, why none of them
stays on screen, and the one switch that turns all of them off.

## When a notice appears

Only when the news is not in front of you. A session that is on screen and
focused says nothing — the terminal already shows it. Everything else does:

- **A tool waits for your yes.** A permission, or a question the agent asked,
  from a session in the background, another tab, or an agent with no window at
  all.
- **A turn ended.** The answer is in that session, not in the one you are
  reading.
- **A turn stopped with an error**, the same way.

An agent that ends quietly, a member of a swarm that finishes, and a permission
nobody could answer are not news: they get no notice.

## Nothing is sticky

Every notice Blazer asks for is **normal urgency with a 10 second deadline**
(`NOTICE_URGENCY`, `NOTICE_TIMEOUT_MS` in
`crates/blazer-client/src/tui/desktop_notice.rs`). It used to ask for `critical`
when a permission waited, and a critical notice in GNOME stays on screen until
somebody closes it: a permission answered in the first minute left its card
behind all afternoon.

A notice is also **taken back** as soon as what it announced stops being true:

- the permission or question was answered — from the TUI, from the web chat or
  through remote control, it does not matter which;
- the agent was sent back to work;
- the turn it was about ended (or a new one began);
- the window came back to the session it was about.

The TUI reconciles its own notices between frames. An agent with no screen
(`blazer agents serve`, the MCP server, a `blazer agents` run) has no frame, so
its host keeps the receipt the desktop answers with (`notify-send -p`, the
D-Bus `Notify` reply) and closes it from the door that ends the wait.

## The one switch

Two doors close it, and either one silences **every** surface: the TUI, the
agents a host runs without a screen, and the MCP server.

| Where | How | Scope |
|---|---|---|
| `blazer-client.toml` | `[notify]` `desktop = false` | Every run that reads that file |
| Environment | `BLAZER_NOTIFY=off` (`0`, `no`, `false`) | The process it is set for |

The nearest `blazer-client.toml` walking up from the working directory wins, and
`~/.blazer/client.toml` is the global default. For a host agent the walk starts
at the agent's own working folder, so the config beside a project governs the
agents started in it.

```toml
[notify]
desktop = false
```

```bash
BLAZER_NOTIFY=off blazer
```

Absent means on. A config file that cannot be read or parsed also means on:
failing to read a preference must not take the notices away by accident.

`/status` carries the answer: the `Notices` row, next to `Config`, says which
way the switch stands and names the line that changes it.

## Platforms

- **Linux (and any other unix):** `org.freedesktop.Notifications` over D-Bus.
  `gdbus` is used when it is on `PATH`, because its method reply is the id a
  notice is closed by; otherwise the older `notify-send -p`, which prints it.
- **kitty:** the terminal's own protocol (OSC 99) with `d=0`, so kitty drops the
  notice itself when the window has focus. There is no tray copy, so nothing is
  registered for it.
- **Windows:** a `ToastGeneric` toast with a tag and a group, and
  `History.Remove` for its copy in the Action Center. No `scenario`, no `long`
  duration: it is a banner, not a reminder.
- **macOS:** `osascript display notification`. It takes no urgency and no
  timeout, and gives nothing back, so a notice shown there is never withdrawn —
  macOS shows a banner that leaves by itself, and whether it stays in
  Notification Center is the system's own setting for Blazer.

## What this does not cover

The web app's browser notices are a different door: Web Push (`blazer-server`'s
`push.rs`) reaches a browser whose tab is closed, and the server decides when to
send one. `[notify] desktop` is about the desktop this client runs on.
