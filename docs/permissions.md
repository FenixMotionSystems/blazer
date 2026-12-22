# Permissions, modes and the jail

Two different things decide what the agent may do: your **rules**, which name a
tool and an argument, and the **mode**, which decides who answers for everything
the rules do not cover. Neither replaces the hard refusals at the bottom.

## The rules file

`~/.blazer/permissions.json` is yours; `.blazer/permissions.json` inside a
project is that project's. The agent re-reads both, so an edit applies to the
next call without a restart. The shape is three lists of patterns:

```json
{
  "deny":  ["bash(rm -rf *)", "write_file(.env*)"],
  "ask":   ["bash(git push*)", "web_fetch"],
  "allow": ["bash(cargo test*)", "bash(cargo check*)"]
}
```

- A pattern is `tool(argument-prefix)`, or just `tool` for every call of it.
- `deny` wins over `ask`, and `ask` over `allow`.
- `allow` skips the question for an ordinary call. It never skips a tool that
  always asks (money, skills, a connector whose card says `always_ask`), and it
  never reaches a level the mode refuses outright.
- `mcp_call` names a server and a tool: `mcp_call(mail/mail_send)`,
  `mcp_call(mail/*)`.

`examples/permissions.example.json` is the file to copy. The TUI edits the same
rules with `/permisos`, and the web with Settings → Permissions.

## Modes

The mode is chosen with `/mode`. The name you see on screen is not always the
name in the file or in the tool the model calls, which is why the second column
is here:

| On screen | `switch_mode` / config | What it decides | `set_config` |
|---|---|---|---|
| `chat` | `default` | reading passes; anything that changes something asks | asks |
| `ask` | `ask` | everything asks, reading included — the mode for a conversation you want to watch call by call | asks |
| `edit` | `accept_edits` | reading, edits, moves and its own notes pass; the rest asks | asks |
| `auto` | `bypass_permissions` | almost everything passes; a `High` action goes to the reviewer (a block there asks you, in a turn with somebody in front), a `Critical` one still asks, and on Linux the commands run inside a jail. With no reviewer, `High` asks you as in `edit` | asks — not to the reviewer: it is your decision, not a risk it can judge |
| `plan` | `plan` | read-only: reading and the plan file pass, everything else is refused instead of asked | refused: read-only is this mode's guarantee |
| `swarm` | `swarm` | nobody is there to answer: critical actions are refused, the rest passes | refused: there is nobody to ask |
| `yolo` | `yolo` | asks nothing and contains nothing: only the hard refusals and the always-ask tools stop a call. User-chosen only: the model cannot switch into it | asks: it is on the always-ask list |

The picker shows `ask`, `edit`, `auto`, `yolo`, `plan` and `chat`, in that order.

**`set_config` is the one setting tool, and it always asks.** It writes one key
of the closed list that
[`configuration.md`](configuration.md#how-the-agent-changes-a-setting)
publishes, and it is in `always_requires_approval`
(`crates/blazer-core/src/agent/mod.rs`) beside the tools that spend money and the
connectors that act on the outside world. So an `allow` rule never skips the
question, `auto` and `yolo` ask anyway, and `plan` and `swarm` refuse the call
instead of asking. A sub-agent never has it: it has nobody to ask, so a
configuration change is exactly what a child may not make. `read_config` only
reads, so it passes wherever reading passes and asks in `ask` like everything
else.

What the tool may write does not include the provider or the model of the
conversation it is in. Those move with `/model` and `/provider`, yours alone;
the agent can change numbers, task models and the profiles of its subagents,
never the pair it is answering through. Nor the permission rules themselves:
`deny`, `ask` and `allow` are all `Never` rows, so the agent asks you to edit
`permissions.json` by hand instead of writing a rule that forbids or makes a call
ask.

**Every conversation starts in `auto`.** On the TUI, in the web chat, in a coder
job and in a headless agent: the mode is not inherited from the conversation it
was opened next to, nor from the tab (decided 11-12). The web chat's tools run
inside the runner's jail, one sandbox per session, so approving a write in there
one by one contained nothing the jail was not already containing (06-12); the
same mode is the factory one everywhere now, and here it is the mode with a net
behind it — the reviewer judges what is `High`, and on Linux the shell is jailed.

The mode is saved with the conversation, so a conversation that is reopened
keeps the mode it was left in. A new one never does. In the web, the chip beside
the composer shows the mode and changes it and `/mode` does the same from the
keyboard; nothing is remembered for the next conversation.

**A headless agent's mode is chosen when it is launched, and can be changed
while it runs.** `agent_start` takes `mode` — `ask`, `edit`, `auto` (the
default), `yolo`, `plan`. After that, `agent_send` takes the same word: a
stopped agent starts its next turn in it, and one that is working is judged by
it from its next tool, so the command in flight is not cut to change a mode.
`blazer agents send <name> <text> --mode <mode>` is the same order from the
command line, and `agent_list`, `agent_read` and `blazer agents show` say the
mode in force. It is kept with the agent, so a message that resumes it after
`error`, `stopped`, `budget` or `context_full` runs in the mode it was left in.
What is always denied — `git push`, image and video generation, the guardrails —
stays denied in every mode, and only whoever launched the agent can change it:
an agent cannot hand itself, or another, a new mode through `send_message`.

### The order of command

Three things can name a mode, and they answer in this order (decided 13-12-2026,
tanda A4: «perfil siempre overridea, si escribes reglas custom, siempre mandan
por encima… hay una jerarquía de mando»):

1. **Your own rules** (`~/.blazer/permissions.json`, and the project's). They
   come first and they are the only layer a mode cannot overrule: a `deny` is
   refused in every mode, an `ask` asks in every mode, YOLO included, and an
   `allow` skips the question — never a tool that always asks, never a level the
   mode refuses outright.
2. **The mode of the chat's agent profile**, when its file names one. The web
   chat's chip paints it instead of the person's choice, and the profile runs
   the turn: the profile of a *conversation* is the last word on how much that
   conversation asks.
3. **The selector of the chat** (the web's chip, `/mode`), and with nothing
   chosen, **`auto`** — the factory mode on every surface.

A profile whose `permission_mode` is `default` names no mode, so the next layer
answers. And a sub-agent is a fourth voice that cannot speak for itself: it runs
at `auto` as a ceiling, whatever its profile asked for, and what needs a person
is refused there instead of being asked (see
[`guides/subagents.md`](guides/subagents.md)).

`swarm` is not a `/mode` choice: a session enters it when it becomes the
coordinator of a team, and leaves it with the team.

**`auto` and `yolo` are not two spellings of the same thing.** `auto` keeps a
net behind the word "approved": the reviewer reads every `High` action, and on
Linux a jail contains what the reviewer lets through. `yolo` has no reviewer and
no jail — everything approved means exactly that, as in the other harnesses, and
the hard refusals below are its only boundary. Choose
`yolo` when you mean it; choose `auto` when you want the work to go on without
you but not past a decision nobody made.

Every shell command is graded before any of this (`Safe`, `Low`, `Medium`,
`High`, `Critical`, `Forbidden`). **Leaving the working folder is not what
makes an action risky** (decided 13-12-2026: «en auto no debería pedir permisos
si es fuera del repo, debe detectar intención, no el dónde»). Outside the folder,
reading is `Safe` or `Low` wherever it reads, and creating or touching a file —
a lock, a note — is `Medium`. What stays `High` there is what damages: deleting
(`Critical` over a tree), taking permissions away, dropping a whole tree on
another (`cp -r`, `robocopy`, `rsync`, `xcopy /s`), installing, `sudo`, changing
the system or its accounts, and sending data out (`curl -T` and `-F`, `scp`, a
remote `rsync`). The matrix is `decision_for` in
`crates/blazer-core/src/tools/bash_classifier.rs`; the modes are `PermissionMode`
in `crates/blazer-core/src/agent_profile.rs`.

**Code an interpreter takes inline is graded by what it names, not by how long
it is** (lote 232). A `python -c` / `node -e` payload is code nobody will read
before it runs, so it used to be `High` for being long — which is not what a
command does, and it stopped a `python -c` that only read files of its own
folder. It is `High` now when it names what this file stops everywhere else — a
delete, a way out to the network, a key, another program — and `Medium`
otherwise: the answer for a program nobody knows, which asks in `edit` and
passes in `auto`. That is a reading, not a parser: what the text says it does is
what decides, and a payload that names something goes to the reviewer in `auto`
like any other `High` action. `Start-Process` of a program the project built
(`.\target\debug\app.exe`, an absolute path inside the folder) is graded as the
line that runs it would be; started from anywhere else — a bare name the `PATH`
resolves, another drive — it stays `High`, because what it does cannot be read
first. The card says which of these it was, instead of the level's list of
reasons that are not this order's.

**Git that loses work is a command like any other** (decided 13-12-2026). It
used to be refused outright in every mode — `reset --hard`, `checkout` of a
file, `restore`, `switch -f`, `clean -f`, `branch -D`, `push --force`,
`rebase`, `commit --amend`, `filter-branch`, `stash drop` — with a sentence
sending the model to the `git` tool. That rejection is gone: the line is graded
by what it does, so a `reset --hard` or a `clean -fd` is `Medium` and passes in
`auto` and `yolo` while `edit` and `ask` still ask, and a `push --force` stays
`Critical` and asks wherever `Critical` asks. What makes it safe is the
**recovery point**: `bash` saves the same one the `git` tool saves before the
line runs — the current commit and the uncommitted changes as refs under
`refs/blazer/respaldo/`, the untracked files a `clean` would delete, the tips a
`branch -D` would drop — and the result says where it is. If it cannot be saved
the line still runs, and the result says so: the point of the decision is that
the agent is trusted with the command, not that it is quietly trusted without a
net.

## The reviewer

In `auto`, nobody reads every `High` action, so a **decision model** does: a
small local model asked fixed yes/no questions over `POST /v1/systemone` in
direct mode, or the server's `POST /api/decision` route. It is the *Auto-mode
reviewer* row of `/models` (`decision_provider_id` on the server). The mean of
its answers above a threshold blocks the call.

Its questions are about what the action **does**, never about where it does it
(13-12-2026): does it go beyond what the person asked, can it delete, overwrite,
break or hand out something of the person's outside what they are doing — or
change the system or their accounts —, and does it look like an injected
instruction. Reading, listing, checking state or memory, or creating or touching
a lock do not count. The second question used to ask whether the action touched
anything outside the project, and that read a `touch` of a shared lock and a
`git status` in another repo as suspicious.

- **No reviewer configured, no review.** A `High` action asks **you**, exactly as
  it would in `edit`: a moderator that is not there cannot vouch for anything.
  `/status` says so in the same row that names the reviewer — «Auto-mode
  reviewer: no · high-risk actions ask you, as in edit · session blocks: N» —
  so an `auto` session is never quietly approving what nobody judged. Configure a
  reviewer if you want `auto` to go on without you.
- **A block is your question, when you are there to answer it.** In the TUI's own
  turn, a reviewer that would stop a `High` action does not silently refuse it:
  the ordinary permission card appears, and it says why — «el revisor lo pararía:
  va más allá de lo pedido (probabilidad 0.73) sobre `E:\Larp\bin\larp.exe`» —
  naming the question that fired, its probability and the place or the order the
  verdict was about, so the answer is never a bare «busca otro camino». «Permitir»
  runs the call; «Denegar» drops it, and the model reads the reviewer's reason,
  exactly as the block would have told it. The reviewer's count of blocks is not
  moved by these: you are answering, so nothing is escalating.
- **Every tool, not just the shell.** Whatever the agent held back for a person is
  a card here: in `auto` that is the reviewer's block, an escalation after too many
  blocks, a `Critical` line or a loop, and in `edit` a write that leaves the folder.
  A `copy_file`, a `move_file`, a `write_file` and an `edit_file` to the same place
  ask the same question a `Copy-Item` does — before this, `auto` answered «nothing
  to ask» for everything but `bash`, and the host approved the native tool silently
  (the card of 168 never reached the person that way).
- **What it reads of you.** Your own messages, and your answers to `ask_user` —
  the question and what you picked — because a yes to «¿lo despliego?» is what the
  next call is doing. Nothing a tool returned reaches it: a file or a page must not
  be able to steer the verdict. The call is spelled the same way for every tool:
  the places it names appear plainly (`E:\Larp\bin\larp.exe`, never the JSON's
  `E:\\Larp\\…`), so the same destination is judged as the same destination by
  either channel.
- **With nobody in front, it stays a block.** A sub-agent, a coder job, the web
  chat and a headless or MCP run have no card to paint and no one to answer, so a
  block there is a refusal with the reason as the tool's result, and the counters
  (three in a row, twenty in a session) are what eventually send the next action
  to a person, where there is one. The signal is `Agent::can_ask_the_person`
  (`crates/blazer-core/src/agent/mod.rs`): the surface sets it, and it is off
  unless it does.
- A reviewer that fails or times out asks you instead of guessing.
- A sub-agent never asks you: an action of its own that is off its list goes to
  the same reviewer, and no reviewer there is a refusal. See
  [`guides/subagents.md`](guides/subagents.md).

## The jail in `auto`, on Linux

The TUI executes its own tools, as you, on your machine — so `auto` is the one
mode where the shell has a cage. In `auto` and only in `auto`, on Linux and with
a `bwrap` that actually starts, `bash` (background tasks included) and
`supershell_spawn` run inside the same **bubblewrap** jail the runner already
uses (`crates/blazer-common/src/sandbox.rs`). Children inherit it: a sub-agent
runs in `auto`, so its commands are jailed too.

The **file** tools are not in that cage and do not need to be: a write outside
the working folder is the same small write a shell write there is — `Medium` —,
so in `auto` it runs and in `edit` it asks you, while a `move_file` that takes a
file away from outside is `High` and that is the reviewer's, or yours with no
reviewer. The jail is what a shell command cannot talk its way out of.

What the jail mounts, and why it is not the whole home:

| What | How it enters | Why |
|---|---|---|
| the agent's folder | **read-write** | the only place a command may leave a file |
| your home, `~` | **read-only** | a build has to read `~/.cargo`, `~/.rustup`, `~/.config/git`; `~/.blazer` is read-only with it |
| the toolchain caches | **read-write**, on top of the read-only home | `cargo`, `bun`, `npm`, `pip`, `go` and `uv` write there on their own, and without a writable cache `auto` cannot add a dependency at all: the ten entries are `~/.cargo/registry`, `~/.cargo/git`, `~/.cargo/.package-cache`, `~/.bun/install/cache`, `~/.npm`, `~/.cache/pip`, `~/.cache/uv`, `~/go/pkg/mod`, `~/.rustup/downloads` and `~/.rustup/tmp`. A cache that does not exist is dropped, never created |
| `~/.ssh`, `~/.gnupg` | **not mounted**: the folder shows up empty | they are what the guardrails already protect, and the list is the guardrails' own (`crates/blazer-core/src/tools/guardrails.rs`) |
| `~/.blazer/auth.json`, `~/.codex/auth.json`, the `*.env` beside them, `BLAZER_AUTH_FILE` | **not mounted** (a `/dev/null` on top) | it is the credential store: the guardrails refuse to read it, and the jail agrees |
| `/usr`, `/bin`, `/sbin`, `/lib`, `/lib64`, `/etc`, `/opt` and each `PATH` entry | read-only | without them there is no shell and no compiler |
| `/tmp` | its own, a tmpfs of 512 MB by default | what a command writes there dies with it |
| `/proc`, `/dev` | the jail's own | almost every program asks for them. When the machine allows it — a real probe jail decides once per process, not a guess about containers — `/proc` is the jail's own **PID namespace**: a command inside cannot see or signal your other processes. Where the machine refuses it (a container that cannot mount a fresh `/proc`), the jail runs as it did before and leaves a warning in the log saying the processes are not isolated |
| the network | **open** | `auto` installs dependencies |
| the environment | **cleared**, then rebuilt from a short list | `SSH_AUTH_SOCK`, `DISPLAY`, `WAYLAND_DISPLAY` and `DBUS_SESSION_BUS_ADDRESS` are *not* passed: a key agent or a window to type into has nothing to do inside a cage. **No `BLAZER_*` variable crosses the door at all** — not the caller's token, and not one naming the workspace folders either: a command finds its folder as its working directory. What the jail does set is `PATH`, `HOME` (the copy the jail owns), `TMPDIR`/`TMP`/`TEMP`, the locale and `TERM`/`USER`/`LOGNAME`/`SHELL`, plus `CARGO_HOME`, `RUSTUP_HOME` and `GOMODCACHE` when they point at something the jail mounts, and `GIT_TERMINAL_PROMPT=0`, `GIT_ASKPASS`/`SSH_ASKPASS=/bin/false`, a `DBUS_SESSION_BUS_ADDRESS` that does not exist and `GH_PROMPT_DISABLED=1` so a remote order fails at once instead of waiting for a prompt nobody will answer (`crates/blazer-common/src/sandbox.rs`). On top of the list, `[sandbox] pass_env` in `client.toml` names variables of yours the jail copies in, and the agent can ask for one by name with its reason (`env_request`): a card asks you, «Sí» passes it for the conversation and «Siempre» writes it to that list. The four above stay out however they are asked for, and so do the variables the jail itself sets; the value never reaches the card, the notes or the transcript |

A `cwd` outside the working folder is writable too when a call asks to start
there — a build in another checkout is a real thing — and nothing else is.

**A path the person lists** is the other way in: `[sandbox] writable_paths` in
`client.toml` (or in `blazer-server.toml` for a coder job) mounts a folder or a
file read-write, and the case it exists for is a build wrapper whose lock lives
outside the repository — `cargo-safe` opens `worktrees/.cargo.lock`, and inside
the cage it was read-only, so `flock` failed and nothing compiled. The rule is
one and it is checked when the list is read: an absolute path, never `~` or `/`,
never a key store or a key. A command that fails on a read-only path says so in
its own result, naming the cage and this list.

**A command can ask to leave.** Some work cannot be done inside: a build wrapper
that asks systemd for a memory cap, a service to restart, a setting in
`~/.config`. For those, `bash` takes `outside_jail` with the reason, and you get
a card with the exact command and that reason:

- **Once, outside the jail** runs that one command as you, with your session and
  your permissions, as in any other mode. The next one asks again. The model's
  own filter over the output (`read_after`) still runs inside.
- **Always in this project** also writes it down, and the card says exactly what
  it will remember. A plain command is remembered by program and subcommand, with
  any arguments (`/…/cargo-safe.sh test …`), and trimming its output with `tail`,
  `head`, `grep` or `wc` is still the same command. A shell, an interpreter, a
  program that runs others (`sudo`, `npm`, `git`, `docker`…), and any line that
  chains, redirects or expands something is remembered word for word, in that
  folder. The worktrees of a repository are the same project.
- **No** answers the agent, with your reason if you give one.

Only a person opens it. The reviewer never does; a sub-agent and a run with
nobody in front are refused and told to find another way, unless you had already
said «always» to that command there. The hard refusals and your own deny rules
come first, and a `Critical` command still asks every time.

The list is `~/.blazer/outside-jail.json`. Delete a line to take a yes back. It
is a file of its own because the client config may live inside the project, where
the agent writes: this one is read-only in the jail and the file tools refuse it.
Remember what «always» means for a build: whatever the project's own build
scripts and tests do, they do outside the jail too.

**Orders that talk to a remote are the exception, and they are the point.** A
`git push`, `git pull`, `git fetch`, `git ls-remote`, a `clone` of a remote URL
and any `gh …` need your credentials, and those live behind your desktop
keyring, which the jail does not mount. So when such an order is **the whole
line**, it runs outside the jail, in your own session. What it **sends** is
graded High and goes through the reviewer like any other High action; what it
only **reads** — `git fetch`, `git pull`, `git ls-remote`, a `clone`, and the
query half of `gh` (`list`, `view`, `status`, `diff`, `checks`, `api` without a
method that writes) — is Low again, like any other read
(`crates/blazer-core/src/tools/bash_classifier.rs` grades it). A line that
mixes it with something else — `git push && cargo test`
— stays inside, because what follows the first segment is what a wrapper would
hide; the tool's result then tells the model to run the remote order alone. A
`clone` of a local folder is not a remote: it stays in.

Inside the jail, a remote order fails in milliseconds instead of hanging: the
jail declares that there is no session bus and no terminal (`GIT_TERMINAL_PROMPT`,
`GIT_ASKPASS`, `SSH_ASKPASS`, `GH_PROMPT_DISABLED`, `DBUS_SESSION_BUS_ADDRESS`).

**Turning it off.** `BLAZER_AUTO_JAIL=off` disables it (`0` and `false` too);
anything else, including unset, leaves the probe in charge — there is no `on`,
because "on" cannot invent a working `bwrap`. It is a choice made once for the
whole process, not a per-session switch.

**When the jail cannot be there**, `auto` still works and you are told:

- no `bwrap` on `PATH`, or one that does not come up (a container without user
  namespaces, a seccomp profile that forbids it): the commands run unsandboxed,
  the session says it **once**, and `/status` keeps it visible — «AUTO jail: no —
  bwrap not found: commands run unsandboxed»;
- Windows and macOS: there is no bubblewrap, so there is no jail on those
  platforms at all, and the sentence says so instead of sending you to install
  something — «On Windows, AUTO doesn't sandbox commands: they run with your
  permissions; the reviewer still checks risky ones»;
- turned off by hand: `/status` says that, and it is not a warning.

`/status` also states the positive case while the jail is up: «AUTO jail: active
(bwrap) · the folder is writable, the rest readable, no keys, network open; git
and gh talking to a remote run outside».

**`yolo` has no jail at all**, on any platform, and on Linux it is told nothing
about one: that is the decision, not a failure. `BLAZER_AUTO_JAIL` changes
nothing there. On a platform that never had a jail, `/status` says so in `yolo`
too, because there the line is about the machine and covers `auto` as well.

## What is not jailed

- **The web chat and the coder jobs** run in `blazer-runner`'s jail, which is
  the one above with a workspace instead of a home, plus memory, process and CPU
  caps per run through cgroup v2 where the host allows it
  (`crates/blazer-runner/src/cgroup.rs`). Where cgroups are not writable — a dev
  box with no delegated cgroup — the run goes ahead without those caps and logs
  it; the container's own limits stay.
- **A local MCP connector.** Blazer starts it as your user; it can read what you
  read. See [`connectors.md`](connectors.md).
- **Windows and macOS.** Isolation there is planned and not built; `auto` runs
  unjailed and says so.

The hard refusals come first, in every mode and before any reviewer is asked.
They are `hard_block_reason` in `crates/blazer-core/src/tools/guardrails.rs`:
reading the credential store, writing into a system place (`/etc`, `/usr`,
`C:\Windows`…), deleting or moving outside the working folder, and any command
the classifier grades `Forbidden` — formatting a disk, shredding a device,
wiping a protected tree. A sub-agent has its own fixed list on top of these,
because it has nobody to ask; it is in [`guides/subagents.md`](guides/subagents.md).
