# Blazer Coder — Architecture

> Cross-session reference. Three parallel chats build this project:
> - **Chat Core/Server** (this one) — crates, agent pipeline, server, hardware
> - **Chat TUI** — `codex-client` ratatui app
> - **Chat Web UI** — SvelteKit frontend + `chat-server`
>
> Each chat should keep its section up to date.

---

## Project Overview

**Blazer Coder** — local-first AI coding agent. CLI binary: `blaze`.
- Runs fully local (llama.cpp). Cloud is opt-in, off by default.
- Key differentiator: `blazer-remote` — autonomous agent clones repo, works in git worktree, commits, opens PR. No user interaction needed. Runs on your GPU machine 24/7.

Codebase prefix is still `codex-*` — rename to `blazer-*` pending (not urgent).

---

## Monorepo Structure

```
crates/
  codex-common/     # Shared types: LlmProvider trait, ProviderConfig, tools, protocol
  codex-core/       # Agent loop, tool executor, session JSONL, compaction, sub-agents
  codex-client/     # TUI (ratatui) — embeds codex-core directly
  codex-server/     # WebSocket server — embeds codex-core, serves web UI
  chat-server/      # Lightweight web chat server (separate binary)
web/                # SvelteKit SPA (adapter-static) — built to web/build/
```

### Dependency graph
```
codex-common
    └── codex-core
            ├── codex-client  (TUI binary: blaze)
            ├── codex-server  (server binary)
            └── chat-server
```

---

## Provider Architecture

### Single client for everything: `OpenAiCompatClient`

All LLM backends — including llama.cpp — use the OpenAI-compat `/v1/chat/completions`
endpoint. The legacy llama.cpp `/completion` endpoint has been removed.

`"llamacpp"` in TOML config is accepted as an alias; it creates the same `OpenAiCompatClient`
pointed at the llama.cpp `/v1` server. This keeps old configs working without changes.

```
Provider string in TOML          →  Client created
──────────────────────────────────────────────────
llamacpp / openai_compat /        →  OpenAiCompatClient  (all the same)
lmstudio / ollama / vllm /
sglang / lemonade
```

### Two ways to connect a core instance to an LLM

| Mode | Setup | Capabilities |
|------|-------|--------------|
| External provider | Core → any OpenAI-compat endpoint directly | Chat + tools. No FIM routing, no OracleCall from server |
| blazer-server | Core → codex-server → llama.cpp | Full: 31B agent + FIM + vision + OracleCall + blazer-remote |

### Multi-provider routing (baseline implemented)

`codex-server` can now load several named provider presets and switch the active
one at runtime through `/api/backend` + `/api/backend/select`.

Multiple `Arc<dyn LlmProvider>` instances can point to different endpoints:

```toml
[agent]
provider  = "openai_compat"
base_url  = "http://localhost:8081"   # main 31B agent
model_name = "qwen3.5-27b"

[fim]
provider  = "openai_compat"
base_url  = "http://localhost:8082"   # 1.5B FIM model
model_name = "deepseek-coder-1.3b"
format    = "deepseek"                 # deepseek | starcoder | codellama
enabled   = true

[tools.image_analysis]
provider  = "openai_compat"
base_url  = "http://localhost:8082"   # Gemma 3n e2b (vision)
model_name = "gemma-3n-e2b"
```

Each entry creates an `Arc<dyn LlmProvider>` via `create_provider()`. The current
implementation switches the main agent provider at runtime; dedicated FIM/vision/oracle
routing is still the next step.

### `allow_outbound_api` toggle (server-side)
| Value | Behaviour |
|-------|-----------|
| `false` (default) | Full local, zero cloud |
| `true` | Local primary + OracleCall escalation + WebSearch enabled |

API keys live on the server. Browser/TUI never holds them. Server proxies all outbound requests.

### OracleCall tool (TODO — not yet implemented)
Small local model curates context → asks large cloud model for help.
- Auto-enabled when routing to local model (assumed weaker)
- Privacy by design: model only sends what it chooses, not the full codebase
- Config: `oracle_provider = "openrouter"`, `oracle_model = "anthropic/claude-opus-4"`

### FIM / Autocomplete (TODO — Phase 2)

FIM is a **separate path from the agent loop** — direct call, not a tool call:

```
User types code → TUI/ScalePad detects idle → FimProvider::complete() → insert
```

FIM requires a local model running. Each FIM format needs its own token layout:
- DeepSeek-Coder:  `<｜fim▁begin｜>{prefix}<｜fim▁hole｜>{suffix}<｜fim▁end｜>`
- StarCoder2:      `<fim_prefix>{prefix}<fim_suffix>{suffix}<fim_middle>`
- CodeLlama:       `<PRE> {prefix} <SUF>{suffix} <MID>`

FIM is NOT available in the web UI (requires local model). TUI + ScalePad only.

### ScalePad / Tauri clients (TODO — Phase 3)

Tauri apps embed `blazer-core` directly via `invoke()` — no HTTP between UI and core:

```
ScalePad UI (SvelteKit in webview)
  ├── invoke("agent_send")    → blazer-core::Agent → OpenAiCompatClient → llama.cpp :8081
  ├── invoke("fim_complete")  → blazer-core::FimProvider → OpenAiCompatClient → :8082
  └── (vision via tool)       → blazer-core::ImageAnalysisTool → OpenAiCompatClient → :8082
```

Config is shared: TUI and ScalePad both read `~/.blazer/config.toml`.
When a local surface wants to use a remote Blazer server only as the model
runtime, it still embeds `codex-core` locally and builds the LLM provider with
`codex_core::llm::server_relay_provider_config(server_url, model)`. That
points to the server's OpenAI-compatible `/v1/chat/completions` relay while
tools, sessions, memory, and approvals remain local.
`codex-server` and `codex-client` now also auto-load `.env.local`, `.env`, and `~/.blazer/codex.env`, plus `${VAR}` / `${VAR:-fallback}` placeholders inside TOML strings.
Tools always execute on the machine where the core runs (dev PC for TUI/ScalePad).

---

## Agent Loop (codex-core)

File: `crates/codex-core/src/agent.rs`

```
run_autonomous_loop(user_input)
  └── loop (max_iterations):
        1. history.push("user", input) + session.append(User)
        2. ChatInput { system: tool_defs + system_prompt, messages: history }
        3. main_provider.stream_completion() → stream ResponseChunks
        4. collect full_response → history + JSONL
        5. parse_tool_calls(full_response)           ← Hermes XML format
        6. if empty → ResponseComplete → break
        7. for each tool_call:
             a. ToolRequest event (requires_approval flag for UI)
             b. tool_executor.execute()
             c. ToolCompleted event
             d. session.append(ToolCall)
        8. history.push("user", tool_results_block)  ← model sees results
        9. check_and_trigger_compaction()
```

### Tool call format (Hermes XML — works with any instruction-tuned model)
```
<tool_call>{"name": "ReadFile", "arguments": {"path": "src/main.rs"}}</tool_call>
```

### Available tools
`ReadFile`, `WriteFile`, `EditFile`, `Grep`, `Glob`, `Bash`, `Git`
+ planned: `WebFetch`, `WebSearch`, `ImageAnalysis`, `SubAgent`, `LSP`, `OracleCall`, `MemorySearch`
+ todo tools: `TodoCreate`, `TodoEdit`, `TodoDelete`, `TodoComplete`, `TodoReorder`, `TodoRead`

---

## Session Persistence

File: `crates/codex-core/src/session.rs`

- Session transcript format: append-only JSONL
- **Local Storage (TUI & ScalePad)**: `~/.blazer/workspaces/<workspace_id>/<session_id>/conversation.jsonl` (with an `assets/` subfolder for raw images/files, avoiding base64).
- **Server Storage (Web & blazer-remote)**: Managed on the server. Web uses a scratching system with temp directories per session to deliver artifacts. blazer-remote clones repos into a workspace and works autonomously.
- **Global Memory**: A shared memory store exists (e.g., `~/.blazer/` for local surfaces, or server-side memory) allowing sessions to be passed from local to server or shared across devices by linking project names.
- Entry types include `user`, `assistant`, `tool_call`, `compaction`, `attachment`
- Sessions stay provider-agnostic; provider selection is runtime/backend state, not session identity
- Session folders can also hold attachments, artifacts, scratch data, and logs next to the transcript
- `workspace_exec` uses these folders explicitly:
  - `attachments` = session inputs
  - `scratch` = temporary working area
  - `artifacts` = final downloadable outputs
  - `logs` = execution records and stdout/stderr captures
- Memory is layered separately from the session transcript:
  - `workspaces/<workspace_id>/memory` = workspace/project memory shared across sibling sessions
  - `memory/platforms/<surface>` = surface-level memory such as all web chats on the same server
  - `memory/global` = cross-surface memory shared by web, TUI, ScalePad, and other server-backed clients
- Current status:
  - the server already indexes these layers and exposes them through `host_capabilities("memory")`
  - prompt construction already sees them as distinct scopes
  - explicit “save this to memory” tooling is still the next step; writes are not fully productized yet
- On `surface=web`, the intended runtime model is artifact-centric:
  - attachments are immutable inputs
  - scratch is where conversions/scripts/experiments happen
  - artifacts are the only user-facing outputs
  - logs keep execution traces and diagnostics
- When `bubblewrap` is present, `workspace_exec` on the web surface is confined to those session directories instead of running as a loose process over the repo/host

---

## Configuration

### Per-app (each app loads its own config)
```
codex-client.toml           ← blaze TUI (project local)
~/.blazer/client.toml       ← blaze TUI (global fallback)
~/.blazer/tui.toml          ← legacy TUI fallback
codex-server.toml           ← codex-server
```

Tauri/native apps build `CoreConfig` from their own settings store — no TOML needed.

Recommended mental model:

- `direct`: the app embeds the core and talks to the provider itself
- `server`: the app talks to `codex-server`, and the server owns provider routing

Shared rule for future embedders like Hypr-Link:

- model/provider selection should exist at the app level for `direct`
- direct provider catalogs should be app-local and data-driven (`.blazer/providers.json`, `codex-providers.json`, or app-native settings storage)
- server provider routing should be data-driven too: shared provider catalog plus optional TOML overrides
- server URL plus backend provider selection should exist for `server`
- API keys may live inline for local-only app configs, but `api_key_env` stays the preferred path for server-owned secrets
- credentials should be resolved from a separate auth store (`~/.blazer/auth.json`) with per-app namespaces like `server`, `tui`, and `shared`
- workloads such as `agent`, `fim`, and `vision` now share the same route shape in server mode, with fallbacks `vision -> fim -> agent`

This is the same split we want for future Hypr-Link integration, where `agent`, `fim`, and `vision` may point at different workloads/providers.

### codex-server.toml structure
```toml
[server]
host = "0.0.0.0"
port = 8080
web_dir = "web/build"       # serves the SvelteKit SPA; omit to disable

[backend]
active_provider = "openrouter"  # agent/chat/coder route
# fim_provider = "p100-local"   # optional FIM override
# vision_provider = "p100-local-vision"  # optional image-analysis override

[providers.openrouter]
provider = "openai_compat"
base_url = "https://openrouter.ai/api/v1"
model_name = "google/gemma-4-26b-a4b-it:free"
context_size = 32768
vision_supported = true

[providers.p100-local]
provider = "llamacpp"
base_url = "http://localhost:8081"
model_name = "qwen3.5-27b"
context_size = 32768
vision_supported = false

[agent]
max_iterations = 50
auto_approve_read_only = true
assistant_name = "Blazer"
default_surface = "web"
default_workload = "chat"
system_prompt = "Extra host instructions appended after the generated prompt profile."

[storage]
sessions_dir = "./data/sessions"
worktrees_dir = "./data/worktrees"
```

Routing fallback rules:

- `agent` always uses `backend.active_provider`
- `fim` uses `backend.fim_provider` when set, otherwise `active_provider`
- `vision` uses `backend.vision_provider` when set, otherwise `fim_provider`, otherwise `active_provider`

### Credential Store

Blazer keeps provider configuration separate from secrets:

- provider catalogs: `.blazer/providers.json`, `codex-providers.json`, or app-native settings
- server provider overrides: `[providers.<id>]` in `codex-server.toml`
- credentials: `~/.blazer/auth.json` by default

Auth store lookup order:

- direct/native app: `api_key` -> `api_key_env` -> auth store namespace -> `shared`
- server: `api_key` -> `api_key_env` -> auth store namespace -> `shared`

Default namespaces:

- `tui` for `codex-client`
- `server` for `codex-server`
- `shared` as cross-app fallback

### Session Workspace Execution

The server now has a first real session-bound execution primitive:

- tool: `workspace_exec`
- default model:
  - `docs_lab` -> scratch/docs-style work
  - `python_lab` -> scratch/scripted analysis and generation
  - `git_lab` -> isolated session repo worktree when available
- logs are persisted per run
- environment variables are sanitized before process launch

This is intentionally described as a constrained process environment, not a VM and not a hard sandbox.

For `surface=web`, the preferred production shape is Linux server-side execution:

- recommended host: Ubuntu Server
- acceptable dev host: Arch Linux
- acceptable compatibility layer: WSL on Windows
- clients on Windows/macOS/Linux only need network access to the server; the sandbox itself is Linux-first

Artifacts are now a first-class server entity too:

- files written directly into `artifacts/` can be discovered automatically
- scratch outputs can be promoted with `POST /api/artifacts/publish/:session_id`
- every artifact gets sidecar metadata so web/TUI/Tauri can list and download outputs consistently
- artifact downloads are exposed through `GET /api/artifacts/download/:session_id/:artifact_id`

Multimodal image inspection is now a first-class server tool too:

- tool: `image_analysis`
- accepts either a session `file_id` or a workspace-local `image_path`
- validates that the image stays inside the current session workspace
- sends the image plus a focused prompt to the configured vision route
- returns text observations back into the agent loop as a normal tool result

### Server REST config endpoints
```
GET  /health      → status + capabilities: ["agent", "fim", "vision"]
GET  /api/backend → current backend/provider state (no secrets)
POST /api/backend/select { providerId, modelName? }
POST /api/backend/refresh-models { providerId }
POST /api/backend/update { providerId, provider?, baseUrl?, modelName?, apiKey?, apiKeyEnv? }
POST /api/backend/routes { activeProviderId?, fimProviderId?, visionProviderId? }
GET  /api/artifacts/:session_id
POST /api/artifacts/publish/:session_id { sourcePath, label?, moveSource? }
GET  /api/artifacts/download/:session_id/:artifact_id
POST /api/fim { prefix, suffix?, surface?, model?, maxTokens?, temperature?, stop[] }
```

---

## Streaming: ThinkingChunk vs ResponseChunk

- **ThinkingChunk** = `<think>...</think>` tokens. Internal model reasoning. Collapsible in UI. Only on reasoning models (DeepSeek-R1, Qwen3, April, etc.).
- **ResponseChunk** = text the model deliberately outputs before tool calls. Always visible. e.g. "I need to read this file first:"
- Streaming parser must detect `<think>` tags and route accordingly (TODO).

---

## Prompt Profiles

The server no longer needs to rely on a single flat `system_prompt`. The prompt stack is now:

1. base identity
2. execution mode (`server` vs `direct`)
3. client surface (`web`, `tui`, `tauri`, `hypr_link`, `blazer_remote`)
4. workload (`chat`, `coding`, `autonomous`, `fim`)
5. optional host-specific append-only instructions from config

`WS /ws/chat` accepts optional `surface` and `workload` fields on each `message` payload so different embedded apps can share the same backend while still getting surface-specific behavior.

---

## Hardware Target

- **Hardware**: The server target is a single **MI50 GPU**. (Previous 2x P100 plans have been discarded).
- **Stack**: Native `llama.cpp` is the primary path. OpenAI and Anthropic compatible APIs are supported as alternatives/fallbacks.
- **Model**: Large agent models + FIM/vision.

---

## Testing Plan

- **LM Studio**: Previous testing using LM Studio on Windows has been successfully concluded. It was a temporary test that is now finished.
- **Current Stage**: Moving towards native `llama.cpp` on the MI50 on Linux.
- **blazer-remote**: Autonomous testing in isolated worktrees cloning repos and delivering PRs.

---

## TUI (codex-client)

Binary: `codex` (future alias: `blaze`). Fullscreen terminal UI built with **ratatui 0.25** + crossterm. Runs on Windows (PowerShell / WT) and Linux.

### Current state

| Feature | Status |
|---------|--------|
| Splash screen (matrix rain + ASCII logo) | ✅ working |
| Chat rendering — user + assistant messages | ✅ working |
| `▌` prefix on every wrapped row of AI output | ✅ working |
| Markdown code fence rendering (` ``` ` → `── lang ──────`) | ✅ working |
| ThinkingChunk blocks (`[think]` collapsible, toggle with click) | ✅ working |
| Tool execution cards (icon, path, status, duration) | ✅ working |
| Inline diff preview (collapsed `[diff]` button on tool header) | ✅ working |
| Diff modal (side-by-side Original / Nuevo with line numbers) | ✅ working |
| Tool approval panel (allow once / session / deny) | ✅ working |
| Approval: ↑↓ navigate, Enter confirm, 1/2/3 shortcuts, mouse click | ✅ working |
| "Explain why not" input box on deny (queues reason to agent) | ✅ working |
| Slash command menu (`/`, Tab/→ to complete, ↑↓ navigate) | ✅ working |
| `@` mention popup for file references | ✅ working |
| Message queue while model generates (drain on completion) | ✅ working |
| Scrollbar + mouse click | ✅ working |
| Line virtualization (MAX_RENDER_LINES=70) | ✅ working |
| Stay-at-bottom on resize | ✅ working |
| LLM client (Ollama/LM Studio compat, streaming NDJSON) | ✅ working |
| Mock agent (offline testing, realistic tool call simulation) | ✅ working |
| Session history persistence (`~/.blazer/client/history.json`) | ✅ working |
| `/clear` command | ✅ working |
| **codex-core agent loop wired into TUI** | ✅ working (AgentBuilder, real tool execution) |
| Tool approval routed to real core agent | ✅ Phase 1 (approve/deny dismisses panel; ToolCompleted arrives via AgentMessage) |
| `/mode`, `/thinking` commands | ❌ stub only |
| `~/.blazer/tui.toml` config file loading | ❌ not yet |
| Text stream throttle (100ms batch, reduce flicker) | ❌ not yet |
| Clipboard copy (arboard) | ❌ not yet |
| FIM/autocomplete inline ghost text | ❌ not yet |

**TUI is currently in "hybrid mock mode":** the LLM client (env vars below) drives real streaming text from any Ollama-compat endpoint, but tool calls are intercepted and routed through `MockAgent` (not the real `codex-core` `ToolExecutor`). Visually indistinguishable from real operation — useful for UI development without needing a full server.

### Key files

| File | Responsibility |
|------|---------------|
| `crates/codex-client/src/main.rs` | Binary entry: terminal setup, `run_app()` |
| `crates/codex-client/src/tui/mod.rs` | Everything: `App` struct, event loop, all rendering functions |
| `crates/codex-client/src/tui/theme.rs` | Color palette (`Theme` struct, dark theme default) |
| `crates/codex-client/src/llm.rs` | Ollama/LM Studio HTTP client (NDJSON streaming). Reads `CODEX_LLM_ENDPOINT` + `CODEX_LLM_MODEL` |
| `crates/codex-client/src/session/mod.rs` | Local history persistence |
| `crates/codex-client/src/workspace/mod.rs` | Workspace/file index (for `@` mentions) |
| `crates/codex-core/src/mock.rs` | Mock agent: realistic fake responses + tool calls for offline dev |

### How to run

```bash
# Pure mock mode (no LLM needed — all responses are scripted)
cargo run -p codex-client

# With real LLM (Ollama or LM Studio on localhost)
CODEX_LLM_ENDPOINT=http://localhost:11434 \
CODEX_LLM_MODEL=qwen2.5-coder:8b \
cargo run -p codex-client

# LM Studio (same vars, different port)
CODEX_LLM_ENDPOINT=http://localhost:1234 \
CODEX_LLM_MODEL=local-model \
cargo run -p codex-client
```

Tool-trigger inputs (e.g. "lee el fichero X", "busca Y en Z") always go through MockAgent even with LLM configured — natural-language chat goes to the LLM. Controlled by `is_tool_trigger()` heuristic in `mod.rs`.

### Pending TUI work

1. **Wire `AgentBuilder` from `codex-core`** — replace `MockAgent` + `LlmClient` with the real `run_autonomous_loop()`. The TUI needs to receive `AgentEvent` from core and render them (tool requests, approval callbacks, responses).
2. **Approval callback to core** — when user approves/denies, signal back to the agent loop (currently just updates mock state).
3. **`<think>` streaming parser** — detect `<think>...</think>` in real stream chunks and route to ThinkingChunk vs ResponseChunk.
4. **Text throttle (100ms)** — batch stream chunks before pushing to UI to reduce flicker on fast models.
5. **Clipboard (arboard)** — copy tool output / code blocks with `y` or a copy button.
6. **`~/.blazer/tui.toml` config** — load LLM endpoint, model, theme, keybinds from file instead of env vars.
7. **`/mode` + `/thinking` commands** — currently stubs.
8. **FIM ghost text** — inline autocomplete rendering (requires FIM endpoint running).
9. **Session list** — `/sessions` command to load/switch past sessions.
10. **Rename logo** — `CODEX → BLAZE` in `BLAZER_LOGO` constant once crate rename happens.

### Design decisions / gotchas

- **ratatui 0.25**: use `f.size()` not `f.area()`. `Span::styled()` needs owned `String`, not `&str` from local scope (`Cow<str>` lifetime issue → `.clone()`).
- **Visual line height**: `if len == 0 { 1 } else { (len + width - 1) / width }` — used everywhere for scroll math and click regions.
- **Pre-split AI lines** at `(inner.width - 2)` chars before pushing to `lines` — ratatui `Paragraph::wrap` can't re-apply span prefixes on continuation rows.
- **Click regions** use `screen_y = current_y as i32 - app.scroll_offset as i32` — only register if `screen_y >= 0 && screen_y < inner.height`.
- **Async recursion avoided**: `handle_submit` must not call itself. Message queue drained via `pending_submit: bool` flag checked at top of main loop.
- **`cargo build` on Windows**: TUI process must be closed first or the build will fail with "Access Denied" (locked binary).

---

## Web UI (SvelteKit + chat-server)

### Current state

`web/` is **wired to the real server** — WebSocket manager live, all message types handled,
config persists to localStorage, tool approval UI implemented. No mock data remains.

| Feature | Status |
|---------|--------|
| Chat view — messages, attachment chips, tool rows, markdown/code render | ✅ |
| Attachment popover (Media / Documents / Code & Text) | ✅ |
| Attachment modal previews (image, PDF text, audio waveform) | ✅ |
| Coder view — job form (idle), pipeline steps + logs + diffs (running) | ✅ |
| Agent log panel with ping animation on live-dot | ✅ |
| Settings view — connection mode, server URL + Test, capability badges | ✅ |
| Sidebar — session list, job list, theme toggle, Coder capability-gated | ✅ |
| Light / dark mode toggle | ✅ |
| `probeServer()` hits `GET /api/capabilities` → populates model pill | ✅ wired, server pending |
| `ws.svelte.ts` — WebSocket manager `/ws/chat`, all server message types | ✅ wired, server pending |
| Tool approval UI — approve/deny buttons on `requires_approval` tool_requests | ✅ |
| `conn.config` persists to `localStorage` (key: `blazer_conn_config`) | ✅ |
| SSR disabled (`+layout.ts` `ssr = false`) — pure SPA, no SSR crashes | ✅ |
| ThinkingChunk collapsible block — `✦ Thinking` toggle, collapsed by default | ✅ |
| GitHub OAuth flow | ❌ UI exists, no backend |
| Session history loaded from server JSONL | ❌ not yet |
| Real blazer-remote job pipeline via WS | ❌ not yet |

### Connection modes (UI-level)

| Mode | Coder tab | Notes |
|------|-----------|-------|
| `local` | available (optimistic) | default, dev |
| `remote` | available (optimistic) | tunnel / VPN / LAN |
| `direct` | locked 🔒 | core → external provider, no blazer-remote |
| `offline` | locked 🔒 | no LLM |

Coder locked only when `conn.status === 'connected' && !conn.caps.coder`.
Before first probe: optimistic (unlocked).

### Key files

```
web/
  src/
    lib/
      stores/
        app.svelte.ts          ← Global reactive state (single $state object, no mocks)
        connection.svelte.ts   ← Server config + ServerCapabilities + probeServer() + persistConfig()
        ws.svelte.ts           ← WebSocket manager: connectWs, sendChatMessage, approveTool, rejectTool
      types.ts                 ← All shared TS types (Mode, ServerCapabilities, ConnectionConfig, …)
      components/
        Sidebar.svelte         ← Mode tabs, session/job lists, footer conn status
        chat/
          ChatView.svelte      ← Message list, tool rows, markdown render
          ChatInput.svelte     ← Auto-grow textarea, pending attachments, send
          AttachPopover.svelte ← Attachment type selector popover (opens upward)
        coder/
          CoderView.svelte     ← Dot-grid bg + accent top-line, idle/running switch
          JobForm.svelte       ← Repo, branch, prompt, GitHub banner
          Pipeline.svelte      ← Steps, expandable logs, diff chips, PR card
          AgentLog.svelte      ← Agent message stream with warnings
        settings/
          SettingsView.svelte  ← Connection config, capability display
        ui/
          Modal.svelte         ← Attachment preview modal (img/pdf/audio)
    routes/
      +layout.svelte           ← Imports app.css
      +page.svelte             ← Shell: Sidebar + views (chat/coder/settings)
    app.css                    ← All CSS custom properties (--bg, --accent, --border-*, …)
  svelte.config.js             ← adapter-static, fallback: index.html (SPA mode)
  vite.config.ts               ← /api + /ws proxied to localhost:8080 in dev
```

### Running

```bash
# Dev — hot reload, /api + /ws proxied → localhost:8080
cd web && bun install
cd web && bun run dev         # → http://localhost:5173

# Production build → web/build/  (served by blazer-server via ServeDir)
cd web && bun run build
```

### Server integration contract (ready to implement in Rust)

**`GET /api/capabilities`** — called by `probeServer()` on first load / Test button:
```json
{
  "chat": true, "coder": true, "fim": false,
  "vision": false, "webSearch": false, "oracleCall": false,
  "agentModel": "Qwen3-30B-A3B-Q4_K_M"
}
```

**Chat WebSocket** `WS /ws/chat` — web UI fully implements this contract:
```
// Client → Server
{ "type": "message",                "content": "…", "session_id": "…", "attachments": [], "surface": "web", "workload": "chat" }
{ "type": "approve_tool_execution", "id": "…" }
{ "type": "reject_tool_execution",  "id": "…" }

// Server → Client (streaming)
{ "type": "chunk",        "content": "…" }
{ "type": "thinking",     "content": "…" }   ← <think> block, stored in thinkingContent
{ "type": "tool_request", "id": "…", "name": "ReadFile", "args": {…}, "requires_approval": true }
{ "type": "tool_result",  "id": "…", "output": "…" }
{ "type": "done",         "tokens_used": 123, "duration_ms": 456, "tokens_per_sec": 7.8, "estimated_context_tokens": 2048, "max_context_tokens": 32768, "compaction_trigger_tokens": 21401 }
{ "type": "error",        "message": "…" }
```
Note: `codex-common/src/protocol.rs` `ServerMessage` already serializes to these exact `type` tags.

**Coder / blazer-remote** REST + WS — planned:
```
POST /api/coder/jobs        { repo, branch, prompt }
GET  /api/coder/jobs        → CoderJob[]
WS   /ws/coder/:id          streaming step/log/agentMessage updates
```

### Pending Web UI work

- [x] Wire WebSocket chat to `codex-server` (`ws.svelte.ts`, `/ws/chat`)
- [x] Stream ThinkingChunk — collapsible `✦ Thinking` block, default collapsed
- [x] Tool approval UI — approve/deny buttons, optimistic update
- [x] `conn.config` persisted to localStorage
- [x] Model selector populated from `GET /api/capabilities` response
- [ ] GitHub OAuth flow (connect → browser → deep link → token server-side)
- [ ] Real blazer-remote job submission + live pipeline updates via WS
- [ ] Session list loaded from server JSONL audit log

### Dev proxy (vite.config.ts)
```
/api  → http://localhost:8080   (REST: /api/capabilities, /health)
/ws   → ws://localhost:8080     (covers /ws/chat — prefix match)
```
In production, server binary serves everything at port 8080 directly (no proxy needed).

---

## Pending (cross-session)

### Core / Server
- [ ] `ReadFile`-before-`EditFile` enforcement in `ToolExecutor`
- [ ] ThinkingChunk streaming parser (`<think>` tag detection) — strip raw tags from TUI display too
- [ ] Wire sub-agents into `run_autonomous_loop()`
- [ ] `ImageAnalysis` tool — calls a vision-capable `OpenAiCompatClient` (separate config section)
- [ ] `FimProvider` struct — separate from agent, `[fim]` config section, format-aware token builder
- [ ] OracleCall tool — `[oracle]` config section, `allow_outbound_api` guard
- [ ] `GET /config` + `PATCH /config` REST endpoints on server
- [ ] `/health` advertise capabilities: `["agent", "fim", "vision", "oracle"]`
- [ ] CWD config search: walk CWD → parents → `~/.blazer/` (TUI & server)
- [ ] Cross-session `MemorySearch` tool (usearch + llama.cpp embeddings)

### TUI
- [ ] Strip `<tool_call>...</tool_call>` XML from rendered assistant text
- [ ] `<think>` streaming parser wired into TUI (model ThinkingChunk vs ResponseChunk)
- [ ] `~/.blazer/tui.toml` config (replace env vars)
- [ ] Text stream throttle (100ms batch)
- [ ] Clipboard copy (arboard)
- [ ] FIM ghost text inline

### ScalePad / Tauri (Phase 3)
- [ ] Tauri plugin / sidecar wrapping blazer-core
- [ ] `invoke("agent_send")` + `invoke("fim_complete")` Tauri commands
- [ ] Shared `~/.blazer/config.toml` between TUI and ScalePad

### Housekeeping
- [ ] Rename codebase `codex-*` → `blazer-*` (not urgent)
- [ ] Rename TUI logo CODEX → BLAZE
