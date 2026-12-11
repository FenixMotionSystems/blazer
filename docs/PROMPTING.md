# Prompt Profiles

Blazer builds system prompts from a small shared contract instead of a single flat string.

The shape is:

- `assistant_name`
- `workload`
- `surface`
- `execution_mode`
- optional project memory index
- optional `[person]` instructions from the person
- optional host-specific `additional_instructions`

In code, the effective order is (`build_system_prompt_with_options` in
`crates/blazer-common/src/prompting.rs`):

1. base identity
2. workload (`chat`, `coding`, `autonomous`)
3. surface (`web`, `tauri`, `tui`, `fenixpad`, `blazer_remote`)
4. execution mode (`server` vs `direct`)
5. project/workspace memory index
6. the person's own `[person] instructions`
7. host append-only instructions from config

The environment (operating system, shell, date) is not a section of its own: the
tool block carries it, and repeating it would be the same facts twice. `fim` is
the exception to the stack: a completion is not a conversation, so that workload
gets its own prompt and nothing else.

That means yes: the prompts concatenate, but in a controlled stack instead of one giant handwritten blob.

That prompt stack is consumed today by:

- `blazer-server` chat sessions
- `blazer-server` FIM calls
- `blazer-client` in direct mode
- `web` direct mode with a lightweight mirror of the same contract

## Surfaces

- `web`: browser UX, server-owned tools/workspaces, no implicit local-machine control
- `tauri`: desktop UX, may expose local OS integrations if the host provides them
- `tui`: terminal-first coding assistant
- `fenixpad`: editor-oriented coding assistant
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

The server falls back to `agent.default_surface` and `agent.default_workload` from `blazer-server.toml` if the client omits them.

For server-managed runs, `blazer-server.toml` contributes the host-level append-only tail via `agent.system_prompt`. This is the right place for rules like:

- backend-owned capabilities
- server-only policies
- workspace/artifact conventions
- product-level identity tweaks

Surface-specific prompts stay in the shared prompt profiles, so `web`, `tauri`, `tui`, and `fenixpad` can differ without duplicating the whole host prompt.

`POST /api/fim` is the route of the `fim` workload. Its body is
`FimInfillRequest`, in `crates/blazer-server/src/main.rs` — `input_prefix`,
`input_suffix`, `n_predict`, `temperature`:

```json
{
  "input_prefix": "fn add(a: i32, b: i32) -> i32 {\n    ",
  "input_suffix": "\n}\n",
  "n_predict": 64,
  "temperature": 0.1
}
```

`input_prefix` is required. `input_suffix` defaults to empty and either one may
be blank, but not both (`400`). `n_predict` defaults to `64`, `temperature` to
`0.1`, and `model` is filled in from the provider that serves the `fim`
workload. The server forwards that body to the provider's llama.cpp infill
endpoint (`/infill`, `infill_url_from_base` in `crates/blazer-server/src/util.rs`)
and returns the provider's own JSON body. There is no `surface` field: the
route does not change with the surface, and an unknown field is ignored.

## Why this matters

This is the foundation for the product split you described:

- `web`: general assistant plus server-side artifact generation
- `tauri`: similar to web, but with optional local-machine integrations
- `tui`: coding-first local UX
- `fenixpad`: embedded coding help plus a separate FIM lane
- `blazer_remote`: strict autonomous coding worker

## Tools And Prompting

Tool descriptions should stay concise. The prompt should not dump every server tool in full detail.

Instead:

- the prompt says the host may expose server-side tools and structured runtime capabilities
- the model calls `host_capabilities(topic)` when it needs session-specific facts
- the model calls `tool_search(query, include_schema?)` when it needs exact tool names or schemas

This is especially important now that the server has first-class:

- `workspace_exec`
- `artifact_list`
- `artifact_publish`
- attachments, artifacts, scratch, logs, memory, and MCP-backed integrations

So the mental model is:

- shared prompt stack says what kind of host/surface/workload this is
- dynamic host/tool calls say what this exact runtime can do right now

## Next logical steps

- move direct-mode web prompting onto a fully shared source instead of a lightweight TS mirror
- let clients choose workload explicitly in more places than chat/FIM
- attach tool manifests to prompt profiles so each surface only advertises the tools it truly has
- add first-class artifact workspaces for server-generated outputs such as scripts, CAD assets, SVG/canvas exports, and engineering files
