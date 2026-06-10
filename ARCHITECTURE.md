# Blazer — Architecture

A self-hosted AI agent platform: one core, several surfaces, your model.

## Crates (Rust workspace)

| Crate | Responsibility |
|-------|----------------|
| `blazer-common` | Shared types: `LlmProvider` trait, provider config, the tool protocol, the bubblewrap sandbox builder. |
| `blazer-core` | The agent: the loop, the tool executor, sessions (JSONL), context compaction, sub-agents, and the **memory** + **self-improving skills** engines. |
| `blazer-client` | The terminal UI (`blazer` binary, ratatui). Embeds the core in `direct` mode, or talks to the server in `server` mode. |
| `blazer-server` | WebSocket server (`/ws/chat`) that embeds the core and serves the web SPA from `web_dir`. |
| `blazer-mcp` | MCP (Model Context Protocol) client — connect external tool servers. |
| `blazer-runner` | Sandboxed "workspaces" daemon: clone & run commands inside a bubblewrap jail. |
| `web/` | SvelteKit SPA (chat + a CodeMirror canvas). |

## The agent loop (`blazer-core/src/agent.rs`)

```
1. build the system prompt (profile + memory index + skills index + host capabilities)
2. stream a completion from the active provider
3. parse tool calls from the model output  (XML tool-call format, model-agnostic)
4. execute each tool (local file ops, bash, memory/skills, MCP, …) with approval rules
5. feed results back and loop — until the model answers with no more tool calls
6. on a successful non-trivial turn: reflect → maybe author/score a skill
```

Sessions are appended as JSONL; context compaction summarises older turns when the
window fills. A sub-agent mechanism lets the agent spawn focused read-only helpers,
and an optional "oracle" escalation lets a stronger model rescue a stuck turn.

## Surfaces and connection modes

- **Web** — served by `blazer-server`; chat over `/ws/chat` plus the canvas.
- **TUI** (`blazer`) — `direct` (embeds the core, talks to the provider itself),
  `server` (sends chat to `blazer-server`, which owns provider routing), or
  `offline`.

The same sessions, memory and skills back every surface.

## Providers

Any **OpenAI-compatible** endpoint: a local `llama.cpp`/Ollama/LM Studio, or a cloud
relay (OpenRouter, MiniMax, …). Configured under `[providers.*]`; multiple presets
can be defined and switched via `active_provider`. Secrets resolve from
`api_key_env` or `~/.blazer/auth.json`, never the config file.

## Memory & skills

Both are plain Markdown with YAML frontmatter. A one-line index per item is injected
into the system prompt; full bodies load on demand. Memory captures durable facts;
skills are reusable procedures the agent **writes, scores by outcome, and prunes**.
See [docs/how-it-learns.md](docs/how-it-learns.md).

## Sandboxing

`blazer-runner` executes workspace commands inside a **bubblewrap** jail: read-only
system, read-write only the workspace dirs, `HOME`/`TMP` redirected to scratch, a
wall-clock timeout, and (in the container) resource caps. See
`crates/blazer-common/src/sandbox.rs`.
