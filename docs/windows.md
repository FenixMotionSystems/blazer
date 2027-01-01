# Windows

`blazer`, the terminal UI, is built for Windows and installs there. The server
and its sandbox are Linux programs, and one feature — the jail that `auto` runs
commands in — does not exist on Windows at all. This page says which is which,
so nobody goes looking for a `bwrap` package that cannot help.

## Install

In PowerShell:

```powershell
irm https://raw.githubusercontent.com/FenixMotionSystems/blazer/main/install.ps1 | iex
```

It installs `blazer.exe` in `%LOCALAPPDATA%\Programs\Blazer`, adds that folder to
your **user** `PATH` if it is not there, and never asks for administrator
rights. The variables it reads (`BLAZER_VERSION`, `BLAZER_INSTALL_DIR`,
`BLAZER_NO_MODIFY_PATH`, `BLAZER_REPO`, `BLAZER_API_BASE`, `BLAZER_RELEASE_BASE`, `BLAZER_GITHUB_TOKEN`)
are the ones in [`install.md`](install.md#options); every other variable Blazer
reads is in [`environment.md`](environment.md).

**Close Blazer before installing over it.** The installer stages the new file
beside `blazer.exe` and renames it into place, the way `install.sh` does, so a
run that dies halfway leaves the binary that worked. What Windows refuses is
that last rename: a program that is running cannot be replaced. If one is open
the installer stops, tells you to close it, and removes the staged copy it made
— nothing is written over the `blazer.exe` you have. It checks the download
against the release's `SHA256SUMS` before touching anything, and the staged copy
again once it sits beside the target.

From source, with the Rust toolchain and MSVC:

```powershell
cargo build --release --locked -p blazer-client
```

The web frontend is not needed for the TUI: `bun` is for `blazer-server`, which
is a Linux program anyway.

`blazer update --check` and `blazer update` are built for Windows too: the
release carries `blazer-windows-x86_64.exe` next to `SHA256SUMS`, and an update
verifies the download before swapping anything. The swap is the step Windows
makes hard — it will not replace a program that is running — so the updater
moves the running `blazer.exe` aside to `blazer.old-<pid>.exe` and renames the
new one into its place. That leftover stays locked until the Blazer that was
open exits, and the next start deletes it.

## What works

| What | On Windows |
|---|---|
| the TUI, direct mode | yes: files, shell, git, memory, skills, sessions, sub-agents, MCP servers running locally, images and video generation |
| the TUI, server mode | yes: the server relays the model and keeps the book; your tools still run on your machine ([`connection-modes.md`](connection-modes.md)) |
| the shell tools | `pwsh` if it is installed, else Windows PowerShell, else `cmd` — the agent is told which one it has and writes for it |
| command hooks | run through that same shell, with `BLAZER_EVENT`, `BLAZER_TOOL_NAME`, `BLAZER_TOOL_ARGS`, `BLAZER_SESSION_ID` and `BLAZER_WORKSPACE_DIR` |
| `blazer agents serve`, `blazer attach` | yes, over a named pipe instead of a Unix socket: `\\.\pipe\blazer-agents-<user>-<hash>` |
| clipboard | text and images through Win32 (`arboard`); `Ctrl+V` is usually the terminal's own paste, see [`terminal-keyboard-support.md`](terminal-keyboard-support.md) |
| terminals | Windows Terminal and conhost both work; that page has the per-terminal story for `Shift+Enter`, paste and image paste |

## What Windows does not have

### The jail of `auto`

`auto` is the mode where a decision model judges the risky actions and you
rarely see a question. On Linux the shell commands run inside a bubblewrap jail
behind that reviewer ([`permissions.md`](permissions.md)). **There is no
bubblewrap on Windows**, so on Windows `auto` runs commands with your own
permissions — the reviewer still judges the risky ones, and nothing else
contains them.

The session says it once, and `/status` keeps it visible for as long as the
mode lasts: a line under `Mode` says there is no jail on this platform and that
commands run with your permissions. It is not a warning you can fix by
installing something, and it is not the Linux sentence about a missing package
either: on Windows there is nothing to install.

`yolo` never contains a command, on any platform. On Linux it is told nothing
about that — it is what the mode means, not a fault. On Windows the `/status`
line is about the machine instead, so it appears in `yolo` too and says that
neither `auto` nor `yolo` isolates anything there.

### The server and the runner

`blazer-server` and `blazer-runner` are Linux deployments: the runner is a
bubblewrap jail with cgroup limits, which only Linux has, and the server is
shipped as a Linux container. Neither is tested on Windows. What depends on
them, therefore, does not run on Windows:

| Feature | Where it lives |
|---|---|
| coder jobs (clone, branch, push, unattended) | `blazer-server` + `blazer-runner` |
| the web chat's sandboxed commands (`workspace_exec`) | `blazer-runner` |
| the web app | `blazer-server`; a browser on Windows opens it, the work is on that machine |

A Windows TUI can use all of that: run the server on a Linux machine, in a
container, or in WSL2, and point the TUI at it with `/server` and `/login`. The
model calls then go through that server and its spending ledger; your files and
your shell stay here.

### Computer use

The computer-use tools are compiled into the Windows build, and they ask their
library for a backend before touching the screen. The sessions that library is
documented for are X11 and Wayland, so a Windows desktop is **untested**:
`/tools computer-use` turns the tool set on; the first call either works or
answers with the backend detection that failed.

### Notifications

The toast code is compiled only on Windows and has **not been run on a Windows
desktop** by the people who wrote it. If notices do not appear,
`BLAZER_NOTIFY=off` is the switch that turns the whole mechanism off, and the
TUI keeps working without it ([`notifications.md`](notifications.md)).

## Paths

| What | Where |
|---|---|
| the binary | `%LOCALAPPDATA%\Programs\Blazer\blazer.exe` |
| everything Blazer keeps | `%USERPROFILE%\.blazer` — `client.toml`, the credential store, sessions, memory, the ledger, agents. `BLAZER_HOME` moves the whole folder |
| the agents pipe | `\\.\pipe\blazer-agents-<user>-<hash>`. The user and the folder's hash, the same hash the Unix socket path uses: two hosts with different `BLAZER_AGENTS_DIR` do not answer on one pipe |
| a project's own files | `.blazer\permissions.json`, `providers.json` and its agents, inside the project |

`~/.blazer` in the documentation means that folder: `%USERPROFILE%\.blazer`, or
`BLAZER_HOME`.

## What is not verified here

Said plainly, because a promise nobody tested is worse than a limit:

- **The `cargo test` suites have only ever run on Linux.** There is a workflow
  for Windows now — `.github/workflows/windows-tests.yml`, on GitHub's
  `windows-latest` — and it has never been launched: until its first run comes
  back green, everything this page calls unverified is exactly that. The release
  job still only builds the binary.
- **The toasts** have never been thrown on a Windows desktop (see above).
- **Computer use** on Windows (see above).
- **Replacing a running `blazer.exe`** is the step Windows refuses, and neither
  path has been run on a Windows machine. The installer stages the new file and
  asks you to close Blazer when the rename is refused; `blazer update` moves the
  running binary to `blazer.old-<pid>.exe` first. Both are written for what
  Windows documents, not observed there.
- **`justfile`** mirrors the Unix quickstart (`./target/release/blazer`,
  `test -f`, `bash`); on Windows run the `cargo` lines it wraps.

The PowerShell installer has a test of its own that runs on Windows:
`scripts/tests/install-ps1.test.ps1` — in the release workflow, and in the
Windows one above.
