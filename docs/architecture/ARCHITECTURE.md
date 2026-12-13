# Blazer — Architecture

A self-hosted AI agent platform: one core, several surfaces, your model.

## Crates (Rust workspace)

| Crate | Responsibility |
|-------|----------------|
| `blazer-common` | Shared types: providers and their catalogues, the three wire formats, the tool protocol, workloads, the auth store and the sandbox builder. |
| `blazer-core` | The agent: the loop (`agent/`), the tool executor and its parsers, sessions (JSONL), context compaction, sub-agents and the swarm, memory and the self-improving skills engine, hooks and LSP. |
| `blazer-rag` | The knowledge store: chunking, an HTTP embedder, and Blazer's own append-only vector store. |
| `blazer-client` | The terminal UI (`blazer` binary, ratatui). Embeds the core in `direct` mode, or talks to the server in `server` mode. |
| `blazer-server` | The web backend: chat over `/ws/chat`, the model relay, sessions, memory, the ledger and the server-side tools. Serves the SPA from `web_dir`. |
| `blazer-runner` | Sandboxed "workspaces" daemon: clone and run commands inside a bubblewrap jail, reached over HTTP. |
| `blazer-extras` | Optional connectors (YouTube, storage, contacts, GitHub, Figma, mail). Not core: behind `blazer-core`'s `extras` feature (on by default), each switched on per person. |
| `blazer-mcp` | MCP (Model Context Protocol) client: connect external tool servers. |
| `web/` | SvelteKit SPA: chat, settings, the canvas. |

## The agent loop (`blazer-core/src/agent/`)

`agent/mod.rs` holds the loop type and `agent/run_loop.rs` the turn; `agent/builder.rs`
assembles an agent, `agent/helpers.rs` the pieces it shares, and the specialised
concerns (goals, doom-loop detection, skill reflection, sub-agent policy) have a
file each.

```
1. build the system prompt (identity + mode + surface + workload + memory index + skills index + host capabilities)
2. stream a completion from the active provider
3. get tool calls from the model: native function calling when the provider supports it,
   otherwise the text parser (the `<tool_call>` shapes local models emit)
4. execute each tool (files, bash, git, memory/skills, MCP, …) under the approval rules
5. feed the results back and loop — until the model answers with no more tool calls
6. on a successful non-trivial turn: reflect → maybe author/score a skill
```

Sessions are appended as JSONL; context compaction summarises older turns when the
window fills (a ladder of levels, see `context_metrics.rs`). A sub-agent mechanism
lets the agent spawn focused helpers, and the swarm runs several of them durably.

## Where tools run

This is the rule that is easiest to get wrong, and the one that shapes the crates.

| Surface | Where the agent loop runs | Where tools run |
|---|---|---|
| TUI, direct mode | In the TUI process | In the TUI process, on your machine |
| TUI, server mode | In the TUI process | In the TUI process, on your machine |
| Web chat | In `blazer-server` | In `blazer-server`; sandboxed commands in `blazer-runner` |
| Coder jobs | In `blazer-server` | In `blazer-server` and `blazer-runner` |

A TUI in `server` mode still executes its own tools: the server is a model relay
(`POST /v1/chat/completions`) plus the features that need a shared place —
sessions, memory, provider configuration, the ledger. It is not the TUI's executor.

The exception is the fixed set of tools that belong to the server because their
keys do: web search and fetch, YouTube, storage, contacts, GitHub, Figma and mail,
plus the MCP servers the server declares its own. The list is
`ToolType::is_server_side()` and a TUI reaches it through `POST /api/tools/execute`.
`AGENTS.md` at the repository root has the long version.

The web chat is a chatbot, not a coding agent: no `Bash`, no `Git`, file tools
confined to the session's `repo/`, `artifacts/`, `scratch/` and `logs/`. For
programming there are the TUI and the coder.

## Surfaces and connection modes

A page of its own: [`../connection-modes.md`](../connection-modes.md).

- **Web** — served by `blazer-server`; chat over `/ws/chat`, plus settings and the
  canvas. The same server answers the TUI's relay calls.
- **TUI** (`blazer`) — `[connection] mode`: `direct` (embeds the core and talks to
  the provider itself), `server` (relays completions through `blazer-server`, which
  holds the credentials), or `offline` (no model; inspect what is already there).

Sessions, memory and skills are files, so every surface reads the same ones.

## Providers

Any **OpenAI-compatible** endpoint — a local `llama.cpp`/Ollama/LM Studio, or a
cloud relay — plus Anthropic's Messages API and OpenAI's Responses API, each with
its own wire shape (`docs/architecture/llm-wire-formats.md`). Configured under
`[providers.*]`, several presets, one active. Keys resolve from `api_key_env` or the
auth store (`~/.blazer/auth.json`, see `ops/AUTH.md`), never from the config file.

## Knowledge, memory and skills

Two different things that both look like "memory":

- **Knowledge** — a project's own documents, chunked and embedded, read with
  `knowledge_search` (leads) and `knowledge_read` (the document). See
  [`knowledge-retrieval.md`](knowledge-retrieval.md).
- **Memory and skills** — plain Markdown with YAML frontmatter. A one-line index per
  item goes into the system prompt; full bodies load on demand. Memory captures
  durable facts; skills are reusable procedures the agent **writes, scores by
  outcome, and prunes**. See [`../how-it-learns.md`](../how-it-learns.md).

## Permissions, modes and the reviewer

Every shell call is graded (`crates/blazer-core/src/tools/bash_classifier.rs`), and the
grade is about what the call does: a small write outside the working folder —
a lock, a note — is `Medium`, while deleting, overwriting a tree, changing the
system or sending data out is `High`. The mode × level
matrix (`decision_for`) says who decides — the person, or nobody at all.

In `auto`, a `High` action goes to a **decision model** instead of passing
silently: the *Auto-mode reviewer* row of the TUI's `/models` (direct mode) or the
server's `POST /api/decision` route. It is a small local model asked fixed yes/no
questions over `POST /v1/systemone` — does this go beyond what the person asked,
can it break, overwrite or hand out something of theirs, does it look like an
injected instruction — and it blocks when the mean of the answers passes a
threshold.
With no reviewer configured the action passes, as before that reviewer existed;
a reviewer that fails or times out asks the person. The reviewer itself is
`crates/blazer-core/src/reviewer.rs`, and the TUI talks to it in
`crates/blazer-client/src/tui/app_reviewer.rs`.

A sub-agent is the exception, because there is nobody to ask: it never turns an
action into a question. What is not on its short list goes to the same reviewer,
asked one question instead of three — *is this action necessary and coherent
with the brief I was given, without going outside it?* — with the brief and the
call in the state and no tool result in sight. It approves at or above the same
threshold and refuses below it, with the reason handed back to the child. No
reviewer, no answer or an escalation is a refusal on the child. See
[`../guides/local-swarm.md`](../guides/local-swarm.md).

## Sandboxing

`blazer-runner` executes workspace commands inside a **bubblewrap** jail: read-only
system, read-write only the workspace dirs, `HOME`/`TMP` redirected to scratch, a
wall-clock timeout, and (in the container) resource caps. The builder it shares with
the rest of the workspace lives in `crates/blazer-common/src/sandbox.rs`. The TUI has no such jail yet: it runs
commands as you, on your machine.
