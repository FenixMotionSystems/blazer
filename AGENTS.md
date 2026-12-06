# Notes for agents working in this repository

Read this before changing anything in `crates/` or `web/`.

## Who executes tools

This is the rule agents get wrong most often. It is not negotiable.

**The TUI executes its own tools, always. Also when it is connected to a server.** It does not send its tools to the server to be run there, and the server never becomes the TUI's executor.

| Surface | Where the agent loop runs | Where tools run |
|---|---|---|
| TUI, direct mode | In the TUI process | In the TUI process, on the user's machine |
| TUI, server mode | In the TUI process | In the TUI process, on the user's machine (see the one exception below) |
| Web chat | In `blazer-server` | In `blazer-server`; sandboxed commands in `blazer-runner` |
| Coder jobs | In `blazer-server` | In `blazer-server` and `blazer-runner` |

What the server is to a TUI in server mode:

- **A model relay.** `POST /v1/chat/completions` (`crates/blazer-server/src/relay.rs`) forwards the request to the provider with the server's credentials and streams the answer back. It routes; it does not decide and it does not act.
- **Server-only features**: session sync, memory and project data, provider and model configuration, the spending ledger.

The agent is built locally in both modes (`AgentBuilder` in `crates/blazer-client/src/tui/mod.rs`). Files, shell commands, git, memory, skills and media generation all run on the user's machine.

### The one exception: tools that belong to the server

A fixed set of tools is the server's own: they reach external services with keys and accounts that live on the server. In server mode the TUI asks the server to run exactly these, through `POST /api/tools/execute`:

web search and fetch, YouTube, storage, contacts, GitHub, Figma and mail.

The list is `ToolType::is_server_side()` in `crates/blazer-common/src/tools.rs`, and the server refuses anything outside it. This is deliberate: the credentials stay on the server, every client gets the same integrations, and the server offers something a lone TUI does not.

**Plus the connectors the server declares its own.** An MCP server configured on the server — a Docker of its own, the mail, the bot — keeps its keys and its address there, and has nothing on the person's machine to reach it. A TUI in server mode therefore reaches it the same way, with `mcp_call` through `POST /api/tools/execute`, and only when the named server is one the server has in its `mcp.json`; a name the server does not know is refused exactly as before. The exception is about *where a connector lives*, not about what it may do:

- **Two connectors, one name: the local one wins.** The TUI's own manager answers first, and the notice says which one it used.
- **The permissions of the 42 lot are unchanged.** The card's `always_ask`, the tool's annotations and the person's rules decide whether there is a question, and the TUI is what asks it: nothing leaves the machine without the person's yes, the same as for any other `mcp_call`.
- **A connector that needs your files or your shell is local**, by definition. What a server connector may do is what its own service does.

These tools never touch the user's files or run commands on the user's machine. If a change makes the server read, write or execute something on behalf of a TUI session outside that list and the connectors it declares its own, the change is wrong.

### What follows from the rule

- **Remote control** of a TUI session is a channel for reading and writing messages. The server relays; it executes nothing and calls no model for that session.
- A feature that needs the user's files or shell belongs in the client, not behind a server endpoint.
- Do not describe server mode as "the turn runs on the server" or "the server executes the TUI's tools". Older documents that say so are out of date.

## The web chat is a chatbot, not a coding agent

Said once, here, because the other docs point at this file: the web chat is a
chatbot. It reasons, it searches, it can run things in a sandbox — it does not
take a coding job.

- It has an **isolated runner** (`blazer-runner`, a bubblewrap jail reached over
  HTTP by `workspace_exec`) for artifacts, quick analyses, and anything that is
  born out of a conversation: a script that has to run, a file that has to be
  inspected, a chart that has to be produced.
- It has **no shell and no git of its own**. The tool list is an allowlist,
  `available_host_tools_json` in `crates/blazer-server/src/host_capabilities.rs`,
  picked when the surface is `web` and the workload is `chat`; it holds no
  `Bash` and no `Git`. Its file tools are confined to the session's `repo/`,
  `artifacts/`, `scratch/` and `logs/` by `HostPathPolicy`
  (`crates/blazer-core/src/tools/mod.rs`).
- **For programming there are the TUI and the coder.** The TUI executes its own
  coding tools on the person's machine, and a coder job is the autonomous
  coding agent that clones, branches and pushes. A coder job keeps `Bash` and
  `Git` because it runs with the `autonomous` workload, not `chat` — that
  allowlist is the web chat's, not the coder's.

This does not touch the rule above: the web chat still runs in `blazer-server`
and its sandboxed commands still run in `blazer-runner`.

## Where code lives

- `crates/blazer-common` — shared types, provider clients, the wire protocol.
- `crates/blazer-core` — the agent loop and the tools.
- `crates/blazer-client` — the TUI.
- `crates/blazer-server` — the web backend, the relay and server-side tools.
- `crates/blazer-runner` — the sandbox the server runs commands in.
- `web/` — the web frontend.

## Slash commands

The TUI's orders live in one table, `COMMANDS` in
`crates/blazer-client/src/tui/utils.rs`, and each row reaches a real handler.

**Group the rare ones, not the daily ones.** What a person types every day — and
what Claude Code, Codex, opencode and Mistral Vibe already spell the same way —
is an order of its own, with that name: `/compact`, `/clear`, `/new`, `/sessions`
(`/resume`), `/model`, `/status`, `/cost`, `/usage`, `/context`, `/help`,
`/agents`, `/mcp`, `/rewind` and the rest of `DAILY_ORDERS` in
`crates/blazer-client/src/tui/command_families.rs`. It appears in the
autocomplete and in `/help` with that name, and the coordinator's prompt lists it
by that name. A family groups the rare spellings; it never hides a daily one,
and a daily order keeps its family spelling as a synonym (`/status recap` is
`/recap`).

| Family | Groups |
|---|---|
| `/compact` | `undo` |
| `/model` | `models`, `effort`, `context`, `maxoutput`, `toolmode`, `generation` |
| `/provider` | `provider`, `apiformat`, `key`, `search`, `exa`, `probe` |
| `/server` | `server`, `login`, `link`, `sync`, `workspace` |
| `/status` | `status`, `usage`, `cost`, `recap` |
| `/skills` | `pending` (the proposals), `on` / `off` (the switch, `/sk`) |
| `/tools` | `computer-use`, `browser`, `extras`, `thinking`, `coauthor` |

This table is `FAMILIES`, the one `docs/commands.md` publishes: when a family
grows, both move with it.

Loose orders, which overlap with nothing: `/mode`, `/attach`, `/ask`, `/goal`,
`/permisos`, `/todo`, `/theme`, `/lang`, `/matrix`, `/review` (the diff that is
hanging, or the last commit: Codex's and opencode's order of that name, 03-12 —
`/init` was explicitly not one). A new order that fits as a
subcommand of an existing family goes there; only one used every day gets a name
of its own, and it takes the name the other harnesses use when the order exists
there too.

**No order is named `/session`, and the session has no family at all.**
`/ses…` has to reach `/sessions`, the picker, first: a family called `/session`
sat above it in the autocomplete and offered an order no other harness has
(03-12). The `/conv` family that followed it is gone for the same reason
(03-12): Claude Code, Codex and opencode spell these orders with a name of their
own, and a family nobody else has is one more thing to learn before typing
`/new`. `/new`, `/sessions`, `/fork`, `/take`, `/rewind`, `/clear` and
`/compact` are loose orders, each under the name the other harnesses use, and
so is `/review`.

Where an action lives, when it touches a session:

- **A session in the list** is acted on inside the `/sessions` picker, with a
  key and its line in the picker's own footer. Renaming is `Ctrl+R` on the
  highlighted row, the session you are in included; there is no `/rename` order
  (03-12).
- **The conversation you are in**, in an action the other harnesses also have,
  is an order of its own: `/compact`, `/clear`, `/new`, `/rewind`, `/fork`,
  `/take`.
- An action that asks for something new about the workspace is an order of its
  own too: `/review` reads the diff and has a model write about it.

What follows from the rule:

- A family name with a subcommand (`/model effort high`) resolves to the same
  row as the order's own name (`/effort high`); the family table is `FAMILIES` in
  `crates/blazer-client/src/tui/command_families.rs`.
- A family with no subcommand never reaches the model: it opens its selector or
  lists its subcommands.
- The coordinator's prompt section lists the daily orders by their own name,
  then each family with the spellings it groups — not the daily ones again — and
  then the loose orders. `/help` and the slash autocomplete teach each family's
  subcommands.

## Working rules

- Write the failing test before the code, and watch it fail.
- Run the full suites before calling anything done: `-p blazer-common`, `-p blazer-core --lib`, `-p blazer-client --bin blazer`, `-p blazer-server`.
- A push to `main` deploys. Do not push or merge unless you were asked to.
- Never undo work with `git checkout <file>`, `git restore` or `git reset`: other people's uncommitted changes live in the same tree. Edit the file back instead.
