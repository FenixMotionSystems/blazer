# Prompt Profiles

`codex` now builds system prompts from a small shared contract instead of a single flat string.

The shape is:

- `assistant_name`
- `surface`
- `workload`
- `execution_mode`
- optional host-specific `additional_instructions`

That prompt stack is consumed today by:

- `codex-server` chat sessions
- `codex-server` FIM calls
- `codex-client` in direct mode
- `web` direct mode with a lightweight mirror of the same contract

## Surfaces

- `web`: browser UX, server-owned tools/workspaces, no implicit local-machine control
- `tauri`: desktop UX, may expose local OS integrations if the host provides them
- `tui`: terminal-first coding assistant
- `hypr_link`: editor-oriented coding assistant
- `blazer_remote`: strict autonomous coding worker

## Workloads

- `chat`: interactive conversational help
- `coding`: implementation-focused assistance
- `autonomous`: remote-worker style execution and delegation
- `fim`: raw fill-in-the-middle completion, no prose

## Current wire contract

`WS /ws/chat` messages may now include:

```json
{
  "type": "message",
  "content": "Add rate limiting",
  "session_id": "optional-session-id",
  "attachments": [],
  "surface": "web",
  "workload": "chat"
}
```

The server falls back to `agent.default_surface` and `agent.default_workload` from `codex-server.toml` if the client omits them.

`POST /api/fim` may include:

```json
{
  "prefix": "fn add(a: i32, b: i32) -> i32 {\\n    ",
  "suffix": "\\n}\\n",
  "surface": "hypr_link"
}
```

## Why this matters

This is the foundation for the product split you described:

- `web`: general assistant plus server-side artifact generation
- `tauri`: similar to web, but with optional local-machine integrations
- `tui`: coding-first local UX
- `hypr_link`: embedded coding help plus a separate FIM lane
- `blazer_remote`: strict autonomous coding worker

## Next logical steps

- move direct-mode web prompting onto a fully shared source instead of a lightweight TS mirror
- let clients choose workload explicitly in more places than chat/FIM
- attach tool manifests to prompt profiles so each surface only advertises the tools it truly has
- add first-class artifact workspaces for server-generated outputs such as scripts, CAD assets, SVG/canvas exports, and engineering files
