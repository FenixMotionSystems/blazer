# Docs

Documentation index for Blazer. This tree is the published one: what someone
who runs Blazer or works on it needs to know. Design specs, implementation
plans, night audits and the maintainer's own notebooks are not here — they live
in the project's private repository, and nothing below points at them.

## Architecture

- `architecture/ARCHITECTURE.md` — how the pieces fit: the crates, the agent
  loop, the surfaces, and where each tool runs
- `architecture/knowledge-retrieval.md` — how `knowledge_search` indexes and
  retrieves a project's documents and the agent's memory
- `architecture/llm-wire-formats.md` — the wire shapes Blazer speaks (Chat
  Completions, Anthropic Messages, OpenAI Responses), reasoning and auth
- `architecture/project-memory-workspace-contract.md` — the accepted contract
  between project, runner workspace, session and memory
- `architecture/surface-integration-overview.md` — how the TUI, the editor and
  the web reach the server: capabilities, auth, memory, `routes.json`

## Operations

- `ops/AUTH.md` — the credential store, separate from the provider config, and
  its namespaces
- `ops/MCP_AUTOCONFIG.md` — MCP setup: the config file, remote servers with a
  key, the topologies and the commands

## Features

- `how-it-learns.md` — memory and the skills that write, score and prune
  themselves
- `connectors.md` — the "Conector Blazer v1" contract, in English and Spanish:
  what a connector is, the card Blazer reads, permissions, versioning and the
  licence of the examples
- `notifications.md` — the desktop notices: when one appears, why none stays on
  screen, and the one switch (`[notify] desktop`, `BLAZER_NOTIFY=off`) that
  turns all of them off
- `local-model-reasoning.md` — the card Blazer keeps for a local model: its
  effort ladder, whether its thinking is replayed, the two token budgets, and
  the sampling each mode uses. Which answer wins, why a card is declared whole
  or not at all, and how the replay interacts with compaction
- `mcp-server.md` — the local MCP server that exposes the safe tools
- `ocr-endpoint.md` — `POST /api/ocr` for images and PDFs, with no agent loop
- `terminal-keyboard-support.md` — what Shift+Enter, Ctrl+V, Ctrl+Shift+V, Alt+V,
  text paste and image paste do in kitty, WezTerm, Windows Terminal, conhost,
  VS Code, Warp, GNOME Terminal/VTE, Alacritty, iTerm2 and Ghostty

## Configuration

- `configuration.md` — where `client.toml` lives, and the settings that are not
  written for you: `[recap]`, the recap you get when you come back to a session
  (off unless you ask for it), and `[chatgpt] signin`, which of the two ChatGPT
  sign-in paths this machine uses

## Reference

- `install.md` — installing, updating and uninstalling the terminal UI, and the
  server (compose and example configs)
- `PROMPTING.md` — how the system prompt is assembled, layer by layer
- `QUICKSTART.md` — from a config file to a running TUI, built from source
- `contributions-welcome.md` — ideas we would welcome as contributions but do
  not plan to build

## Power users

- `guides/chatgpt-subscription.md` — the ChatGPT plan's two sign-in paths
  (official «Sign in with ChatGPT» and the hidden Codex one), which is the
  default, and how a server gets a credential it cannot obtain itself
- `guides/local-swarm.md` — durable local swarm lifecycle, delivery, reuse and
  per-member provider/model profiles
- `guides/power-users/browser-drivers.md` — browser selection and BiDi driver
  setup

## Authority

For current behavior, trust the code and tests first, then `architecture/`.
Where a document and the code disagree, the code is right.

## Entry points

- `README.md` (repo root)
- `install.md`, `QUICKSTART.md`, `PROMPTING.md` (this folder)
- `../examples/` — every example config (`server.example.toml`, `client.example.toml`, the `*.example.json` files)
