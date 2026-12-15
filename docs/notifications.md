# Desktop notices

Blazer tells you when it needs you or is done, through the desktop's own
notification server. This page says when a notice appears, why none of them
stays on screen, and the switch that turns all of them on — they are off from
the factory.

## When a notice appears

Only when the news is not in front of you, and only for what the person asked
to hear about. A session that is on screen and focused says nothing — the
terminal already shows it. The master switch is **off** until somebody turns it
on; under it sit three boxes, all on:

| Box | What it covers |
|---|---|
| Coder jobs | The work the Coder tab runs: a job is never in front of you. A swarm member waiting for a permission is agent work and belongs here too. Agents run by the headless host (`blazer mcp`, `blazer agents`) never show a desktop notice: whoever launched them hears the stop through `agent_wait` / `blazer agents watch` (lote 231). |
| Long tasks | A turn (or a job) that took **60 s or more** of wall clock, announced when it ends or fails. The threshold is `long_task_seconds`. |
| Permissions and questions | An ask that has waited **15 s** with nobody in front of it. It is taken back as soon as it is answered. |

The normal chat **never** gets a notice: a chat that answers in two seconds is
not news, and one that takes a minute is already covered by the long-task box.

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
(`blazer agents serve`, the MCP server, a `blazer agents` run) shows no desktop
notice at all (lote 231): desktop notices belong to the sessions the person
opens in the TUI, and the launcher of a headless agent already hears about a
stop through `agent_wait` / `blazer agents watch`.

## The switch

**Off from the factory.** Two doors open it, and either one is enough for the
TUI. Headless host agents (MCP, `blazer agents`) never show desktop notices,
whatever this switch says (lote 231).

| Where | How | Scope |
|---|---|---|
| `blazer-client.toml` | `[notify]` `desktop = true` | Every run that reads that file |
| Environment | `BLAZER_NOTIFY=off` (`0`, `no`, `false`) closes them for one run | The process it is set for |

The nearest `blazer-client.toml` walking up from the working directory wins, and
`~/.blazer/client.toml` is the global default.

```toml
[notify]
desktop = true
# The three boxes under the master switch. All on unless written down.
coder = true
long_tasks = true
permissions = true
# How long a turn has to take to count as a long one. 60 by default; zero is
# read as 60, because «every turn is long» is the noise this is here to avoid.
long_task_seconds = 60
```

**Absent means off.** A config file that cannot be read or parsed also means
off: a notice is something the person asked for, and a file that fails to parse
is not a yes.

`/status` carries the answer: the `Notices` row, next to `Config`, says which
way the switch stands and names the line that changes it. `/status notify`
changes it without editing the file — `/status notify on`, `/status notify off`,
`/status notify coder off`, `long`, `permissions`, and
`/status notify segundos 300`.

In server mode the preference is the server's (`/api/settings/notify`,
`notify-settings.json`), so the phone, the laptop and the TUI answer the same;
in direct mode it is the file above.

## The browser's notices

The web app's notices are the same decision on the other side of the wire. The
switch lives on the server (`notify-settings.json` beside `providers.json`,
`GET`/`POST /api/settings/notify`), with the same master and the same three
boxes; each browser keeps only what is its own — the system permission and the
push subscription. Web Push (`blazer-server`'s `push.rs`) reaches a browser
whose tab is closed, and the server decides when to send one: `[notify] desktop`
is about the desktop this client runs on, `/api/settings/notify` about the
browsers.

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
