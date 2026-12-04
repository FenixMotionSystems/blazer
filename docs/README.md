# Docs

Documentation index for Blazer.

The `docs/` tree contains repository documentation plus a few explicitly marked
local-only handoffs. Working plans, audits and architectural memory live in the
Git-ignored `docs/superpowers/` tree; its entry point is
`docs/superpowers/README.md` on development machines. The local
`docs/organized/` tree is an editorial staging area: curated summaries intended
to be promoted here later, not copies of the internal plans.

The maintainer's own documents — the pending-fixes notes, the coordination
roadmap and the archive of retired plans — are not in this repository. They
live in the project's private repository, outside `docs/`, so nothing here
points at them: this tree is what is published.

## Architecture

- `architecture/ARCHITECTURE.md` — high-level system overview, crates, surfaces
- `architecture/ARCHITECTURE_VISION.md` — platform-wide design vision and goals
- sessions and memory: the on-disk layout is the one in
  `architecture/ARCHITECTURE_VISION.md` ("Memory & Storage System"); the internal
  session-memory design notes are not published in this repo
- `architecture/project-memory-workspace-contract.md` — accepted public
  contract for projects, runner workspaces, memory and session sync

## Operations

- `ops/AUTH.md` — accounts auth setup
- `ops/MCP_AUTOCONFIG.md` — MCP setup: the config file, remote servers with a
  key, the topologies and the commands
- `ops/` — operational docs for MCP, runtime behavior, host-facing flows

## Features & Design

- `ocr-architecture.md` — local-only OCR subsystem handoff
- `ocr-endpoint.md` — OCR endpoint docs
- `mcp-server.md` — MCP server integration
- `notifications.md` — the desktop notices: when one appears, why none of them
  stays on screen, and the one switch (`[notify] desktop`, `BLAZER_NOTIFY=off`)
  that turns all of them off
- `connectors.md` — the "Conector Blazer v1" contract, in English and Spanish:
  what a connector is, the card Blazer reads, permissions, how to register
  one, versioning, the licence of the examples and the curated list
- `how-it-learns.md` — learning/context system
- `specs/client-app-remote-control-tab.md` — correct purpose for the web tab that controls Fenix AI Nexus devices remotely

## Configuration

- `configuration.md` — where `client.toml` lives, and the settings that are not
  written for you: `[recap]`, the recap you get when you come back to a session
  (off unless you ask for it)

## Reference

- `terminal-keyboard-support.md` — what Shift+Enter, Ctrl+V, Ctrl+Shift+V, Alt+V,
  text paste and image paste do in kitty, WezTerm, Windows Terminal, conhost,
  VS Code, Warp, GNOME Terminal/VTE, Alacritty, iTerm2 and Ghostty
- `contributions-welcome.md` — ideas we would welcome as contributions but do not plan to build

- `audit-2026-06-17.md` — security audit record

## Power users

- `guides/local-swarm.md` — durable local swarm lifecycle, delivery, reuse and
  per-member provider/model profiles
- `guides/power-users/browser-drivers.md` — browser selection and BiDi driver
  setup

## Authority

For current behavior, trust the code and tests first, then
`architecture/`. Feature specs describe intended behavior and may lag behind
implementation; dated audits and implementation plans are historical evidence,
not contracts.

## Entry points

- `README.md` (repo root)
- `QUICKSTART.md`, `PROMPTING.md` (this folder)
- `../examples/` — every example config (`server.example.toml`, `client.example.toml`, the `*.example.json` files)
