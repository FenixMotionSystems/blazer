# Docs

Documentation index for Blazer. This tree is the published one: what someone
who runs Blazer or works on it needs to know. Design specs, implementation
plans, night audits and the maintainer's own notebooks are not here — they live
in the project's private repository, and nothing below points at them.

## Start here

- New to Blazer: [`install.md`](install.md) to install the terminal UI or the
  server, then [`QUICKSTART.md`](QUICKSTART.md) to build both from source.
- Choosing how to run it: [`connection-modes.md`](connection-modes.md) — direct,
  server or offline, and what runs where.
- Pointing it at a model: [`providers.md`](providers.md) — the required fields,
  the key order and the routes per workload.
- Deciding what it may do: [`permissions.md`](permissions.md) — your rules, the
  modes, the reviewer, and what the jail covers.
- Moving between conversations: [`sessions.md`](sessions.md) — `/sessions`,
  `/new`, `/fork`, `/take`, `/rewind`, `/clear`, `/compact`, and the keys of the
  picker.

## Architecture

- [`architecture/ARCHITECTURE.md`](architecture/ARCHITECTURE.md) — how the pieces
  fit: the crates, the agent loop, the surfaces, and where each tool runs
- [`architecture/deferred-tools.md`](architecture/deferred-tools.md) — the
  rarely used and very long tools that travel as one line and are read in
  full with `tool_search`, without changing the tool list
- [`architecture/knowledge-retrieval.md`](architecture/knowledge-retrieval.md) —
  how `knowledge_search` indexes and retrieves a project's documents and the
  agent's memory
- [`architecture/llm-wire-formats.md`](architecture/llm-wire-formats.md) — the
  wire shapes Blazer speaks (Chat Completions, Anthropic Messages, OpenAI
  Responses), reasoning, caching and auth
- [`architecture/project-memory-workspace-contract.md`](architecture/project-memory-workspace-contract.md)
  — the accepted contract between project, runner workspace, session and memory
- [`architecture/surface-integration-overview.md`](architecture/surface-integration-overview.md)
  — how the TUI, the editor and the web reach the server: capabilities, auth,
  memory, `routes.json`

## Configuration

- [`providers.md`](providers.md) — a provider block, the all-or-nothing parse,
  where the key comes from, and the per-workload routes
- [`configuration.md`](configuration.md) — where `client.toml` lives, the
  settings that are not written for you: `[recap]`, the per-model tokenizers and
  `[chatgpt] signin`, and the closed list of keys the agent may change with
  `read_config` / `set_config`
- [`environment.md`](environment.md) — every `BLAZER_*` variable: what it does,
  its default, and where it is read
- [`status.md`](status.md) — what `/status` measures, where each token figure
  comes from, and how to give a model its `tokenizer.json`
- [`permissions.md`](permissions.md) — `permissions.json`, the modes, the
  `auto`-mode reviewer and the sandbox
- [`connection-modes.md`](connection-modes.md) — `direct`, `server` and
  `offline`, and the one set of tools the server runs for a TUI

## Operations

- [`ops/AUTH.md`](ops/AUTH.md) — the credential store, separate from the provider
  config, and its namespaces
- [`ops/MCP_AUTOCONFIG.md`](ops/MCP_AUTOCONFIG.md) — MCP setup: the config file,
  remote servers with a key, the topologies and the commands

## Features

- [`how-it-learns.md`](how-it-learns.md) — memory and the skills that write,
  score and prune themselves
- [`spending.md`](spending.md) — what it cost: the spending ledger, `/cost` and
  its seven views, the CSV, the accounts, `/usage`, and where every price comes
  from
- [`connectors.md`](connectors.md) — the "Conector Blazer v1" contract, in
  English and Spanish: what a connector is, the card Blazer reads, permissions,
  versioning and the licence of the examples
- [`built-in-connectors.md`](built-in-connectors.md) — the catalogue that comes
  in the box (YouTube, Storage / NAS, Contacts, GitHub, Figma, Mail) against the
  MCP servers you add: what each tool does, its limits and the keys it needs
- [`coder.md`](coder.md) — the coder job: how it is launched, what it clones,
  where it leaves the branch, how it is followed and how it ends
- [`web.md`](web.md) — the browser interface: the sidebar, the chat, the canvas,
  the eighteen Settings sections and what each one writes
- [`remote-control.md`](remote-control.md) — `/remote`: offering a TUI session to
  the web, what the browser can do with it, the copy that survives the TUI
  (`/remote keep`), and the hand-over (`/take`)
- [`peers.md`](peers.md) — sessions leaving each other messages: the
  `list_sessions` and `send_message` tools, the `[peers] remote` policy for
  messages from another machine, and the `/peers` held screen
- [`notifications.md`](notifications.md) — the notices: when one appears, why
  none stays on screen, and the switch (`[notify] desktop`, off from the
  factory, and `/api/settings/notify` for the browser) that turns them on
- [`local-model-reasoning.md`](local-model-reasoning.md) — the card Blazer keeps
  for a local model: its effort ladder, whether its thinking is replayed, the two
  token budgets, and the sampling each mode uses
- [`tui.md`](tui.md) — the screen, its keys, the mouse, paste, and what an
  attachment is
- [`ocr-endpoint.md`](ocr-endpoint.md) — `POST /api/ocr` for images and PDFs,
  with no agent loop
- [`relay-formats.md`](relay-formats.md) — the model relay speaking Anthropic's
  `/v1/messages` and OpenAI's `/v1/responses` besides `/v1/chat/completions`:
  credential, model naming, and what each format does not admit
- [`terminal-keyboard-support.md`](terminal-keyboard-support.md) — what
  Shift+Enter, Ctrl+V, Ctrl+Shift+V, Alt+V, text paste and image paste do in
  kitty, WezTerm, Windows Terminal, conhost, VS Code, Warp, GNOME Terminal/VTE,
  Alacritty, iTerm2 and Ghostty

## Guides

- [`guides/chatgpt-subscription.md`](guides/chatgpt-subscription.md) — the
  ChatGPT plan's two sign-in paths (official «Sign in with ChatGPT», the
  default, and the hidden Codex one), and how a server gets a credential it
  cannot obtain itself
- [`guides/subagents.md`](guides/subagents.md) — children of a turn: the brief,
  the three kinds, and what one may do with nobody to ask
- [`guides/local-swarm.md`](guides/local-swarm.md) — durable local swarm
  lifecycle, delivery, reuse and per-member provider/model profiles
- [`guides/power-users/browser-drivers.md`](guides/power-users/browser-drivers.md)
  — browser selection and BiDi driver setup

## Reference

- [`commands.md`](commands.md) — every slash order, what it does, the spellings
  that reach it, the families, and what happens when you type one mid-turn
- [`install.md`](install.md) — installing, updating and uninstalling the terminal
  UI, and the server (compose and example configs)
- [`windows.md`](windows.md) — what the Windows build has and has not: the
  installer, the jail that does not exist there, and what needs a Linux server
- [`PROMPTING.md`](PROMPTING.md) — how the system prompt is assembled, layer by
  layer
- [`QUICKSTART.md`](QUICKSTART.md) — from a config file to a running TUI, built
  from source
- [`contributions-welcome.md`](contributions-welcome.md) — ideas we would welcome
  as contributions but do not plan to build

## Authority

For current behavior, trust the code and tests first, then `architecture/`.
Where a document and the code disagree, the code is right. Ten tests keep this
tree honest, all of them in `crates/blazer-core/src/repo_docs.rs`: the private
documents are not in this repository and nothing names where they used to be;
every source path a page names has to exist; no page may carry a host name, a
private address or a home directory, and the source tree has its own version of
that one; this index has to list every page and only pages; every exception
still has to name what it excuses; and the pages, the examples, the prompts and
the files under `deploy/` offer no concrete model as an example.

## Entry points

- [`../README.md`](../README.md) (repo root)
- [`install.md`](install.md), [`QUICKSTART.md`](QUICKSTART.md),
  [`providers.md`](providers.md) (this folder)
- [`../examples/`](../examples/) — every example config
  (`server.example.toml`, `client.example.toml`, `permissions.example.json`, the
  `*.example.json` files)
