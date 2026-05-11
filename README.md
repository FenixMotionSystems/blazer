# Codex - AI Coding Agent

A beautiful, performant TUI-based AI coding agent optimized for local LLM deployment.

## Project Status: 🛠️ Alpha / UI Mockup

**Codex is currently in active development.**
The TUI, server, and web UI are now all real codepaths, but the product is still evolving quickly and some deeper autonomous/tooling flows remain in progress.

You can explore the interface using **Demo Mode**:
```bash
cargo build --release --features demo
./target/release/codex --demo
```

---

## Features

- 🎨 **Beautiful TUI** - Modern, WhatsApp-style interface with Catppuccin Mocha theme
- 🖱️ **Mouse Support** - Interactive scrollbars, clickable tool cards, and collapsible blocks
- 🔍 **Side-by-Side Diffs** - View file changes in a clear, dual-pane layout within your terminal
- 🚀 **Client-Server Architecture** - Designed to run LLM on powerful GPU servers while interacting from any machine
- 🔧 **Local Tool Execution** - All file operations happen on your client machine (security first)
- 💾 **Session Management** - Persistent conversations scoped to workspaces and sessions (JSONL)
- 🎯 **Multiple Modes** - Rust Embedded, TypeScript, Debug, Architect
- 📁 **File Mentions** - @ autocomplete for file references
- ⚡ **Command Palette** - / commands for quick actions
- 🔍 **Smart Context** - AST-based repository mapping using tree-sitter

## Architecture

```
┌─────────────────┐                    ┌──────────────────┐
│  Client (TUI)   │◄───WebSocket──────►│  Server (GPU)    │
│  - Your PC      │                    │  - MI50 GPU      │
│  - Tools Exec   │                    │  - llama.cpp     │
│  - Sessions     │                    │  - Agent Logic   │
└─────────────────┘                    └──────────────────┘
```

## Installation

### Prerequisites

- **Rust** 1.75+ (install from [rustup.rs](https://rustup.rs))
- **Server**: Native `llama.cpp` running on a MI50 GPU.
- **Client**: Any machine with terminal access

### Build from Source

```bash
# Clone the repository
git clone https://github.com/yourname/codex.git
cd codex

# Build release binaries
cargo build --release

# Binaries will be in target/release/
# - codex-server (run on GPU machine)
# - codex (client, run on your PC)
```

### Web UI Tooling

The SvelteKit frontend now uses Bun as the default package manager:

```bash
cd web
bun install
bun run dev
```

## Quick Start

### 1. Start the Server (GPU Machine)

First, ensure `llama.cpp` is running with your model on your server:

```bash
# Start llama.cpp server
./llama-server -m your-model.gguf --host 0.0.0.0 --port 8081
```

Then start the Codex server:

```bash
./target/release/codex-server
# Server will listen on 0.0.0.0:8080
```

### 2. Run the Client (Your PC)

```bash
# Navigate to your project directory
cd /path/to/your/project

# Run codex
./target/release/codex

# Or with custom server URL
./target/release/codex --server ws://192.168.1.100:8080
```

### 3. Demo Mode (No Server Required)

Want to try the UI without setting up the server? Use demo mode:

```bash
cargo build --release --features demo
./target/release/codex --demo
```

**Demo mode features:**
- ✅ Full UI mockup with beautiful rendering
- ✅ Simulated LLM responses
- ✅ Tool execution visualization
- ✅ Perfect for UI development and testing
- ✅ Works on Windows without any setup

**See [WINDOWS.md](WINDOWS.md) for detailed Windows setup and demo instructions.**

### 3. Start Coding!

```
╭─────────────────────────────────────────────╮
│ CODEX • my-project • rust_embedded          │
├─────────────────────────────────────────────┤
│                                             │
│                              You • 14:23    │
│              ┌──────────────────────────┐   │
│              │ Add PWM to motor.rs      │   │
│              │ @src/motor.rs            │   │
│              └──────────────────────────┘   │
│                                             │
│  Assistant • 14:23                          │
│  ┌───────────────────────────────────────┐  │
│  │ I'll add PWM functionality...         │  │
│  │                                       │  │
│  │ ╭─ read_file ─────────── ✓ 450ms ─╮  │  │
│  │ │ 🔧 src/motor.rs                 │  │  │
│  │ ╰─────────────────────────────────╯  │  │
│  └───────────────────────────────────────┘  │
│                                             │
│  ▸ @src/  Type your message...             │
├─────────────────────────────────────────────┤
│ ● 2.4k/16k tok • 850ms • 1.4 tok/s         │
╰─────────────────────────────────────────────╯
```

## Configuration

### Server Config

Create `~/.config/codex/server.toml`:

```toml
[server]
host = "0.0.0.0"
port = 8080

# Legacy single-provider mode still works:
[llm]
provider = "llamacpp"
base_url = "http://localhost:8081"
temperature = 0.2
max_tokens = 4096
top_p = 0.95
```

For multi-provider server mode, define named presets and let the UI switch the active one:

```toml
[backend]
active_provider = "${CODEX_ACTIVE_PROVIDER:-p100-local}"
# Optional route overrides:
# fim_provider = "${CODEX_FIM_PROVIDER:-openrouter}"
# vision_provider = "${CODEX_VISION_PROVIDER:-openrouter}"
allow_outbound_api = true

[providers.p100-local]
label = "llama.cpp LAN"
provider = "llamacpp"
source = "lan"
base_url = "http://192.168.1.50:8081"
model_name = "qwen-coder-32b"
models = ["qwen-coder-32b", "qwen-coder-14b"]
temperature = 0.2
max_tokens = 8192
top_p = 0.95
context_size = 32768
stop_sequences = ["<|im_end|>"]

[providers.openrouter]
label = "OpenRouter"
provider = "openai_compat"
source = "cloud"
base_url = "${OPENROUTER_BASE_URL:-https://openrouter.ai/api/v1}"
api_key_env = "OPENROUTER_API_KEY"
model_name = "${OPENROUTER_MODEL:-google/gemma-4-26b-a4b-it:free}"
models = ["google/gemma-4-26b-a4b-it:free", "arcee-ai/trinity-large-preview:free", "anthropic/claude-sonnet-4", "openai/gpt-4o-mini"]
temperature = 0.2
max_tokens = 8192
top_p = 0.95
context_size = 32768
stop_sequences = []

[providers.minimax]
label = "MiniMax"
provider = "openai_compat"
source = "cloud"
base_url = "${MINIMAX_BASE_URL:-https://api.minimax.io/v1}"
api_key_env = "MINIMAX_API_KEY"
model_name = "${MINIMAX_MODEL:-MiniMax-M2.7}"
context_size = 200000

[agent]
assistant_name = "Blazer"
default_surface = "web"
default_workload = "chat"
# system_prompt = "Extra host instructions appended after the generated prompt profile."
```

`codex-server` and the TUI now auto-load secrets from `.env.local`, `.env`, or `~/.blazer/codex.env`. A practical setup is:

```bash
cat > .env.local <<'EOF'
OPENROUTER_API_KEY=your_key_here
OPENROUTER_MODEL=google/gemma-4-26b-a4b-it:free
CODEX_ACTIVE_PROVIDER=openrouter
EOF
```

That keeps the API key out of the TOML while still allowing `${VAR}` or `${VAR:-fallback}` placeholders in config strings.

For long-lived setups, Blazer also supports a dedicated credential store in `~/.blazer/auth.json` (or `CODEX_AUTH_FILE` / `BLAZER_AUTH_FILE`). See [docs/ops/AUTH.md](./docs/ops/AUTH.md).

### Client Config

Create `codex-client.toml` in the project root or `~/.blazer/client.toml`:

```toml
[connection]
mode = "direct"
provider = "openrouter"
auth_namespace = "tui"
# api_key_env = "OPENROUTER_API_KEY"
```

Direct mode now resolves provider IDs from a catalog stack instead of forcing every app to hardcode a tiny preset list:

1. built-in fallback seeds
2. `~/.blazer/providers.json`
3. nearest `.blazer/providers.json` in the project tree
4. nearest `codex-providers.json` in the project tree
5. `CODEX_PROVIDERS_FILE` / `BLAZER_PROVIDERS_FILE`

Use [codex-providers.example.json](/home/user/proyectos/codex/codex-providers.example.json) as the template. If a provider entry defines `baseUrl`, `defaultModel`, `apiKeyEnv`, `source`, `contextSize`, or `visionSupported`, the TUI can inherit them from the catalog and `codex-client.toml` only needs `provider = "openrouter"` or `provider = "minimax"`.

Credentials are resolved separately from the provider catalog. Direct/native apps use this order:

1. inline `api_key`
2. `api_key_env`
3. auth store lookup in `auth_namespace`, then `shared`

For the TUI, the default namespace is `tui`.

`codex-server` now reads the same provider catalog stack too. The effective backend provider set is built like this:

1. provider catalog entries from the stack above
2. `[providers.<id>]` from `codex-server.toml` overriding matching IDs
3. `[llm]` only as the final fallback when no providers exist anywhere

That means you can run the server from a shared `codex-providers.json`, from a hand-written TOML, or from both at once.

Server-managed memory is now layered too:

- `workspaces/<workspace_id>/memory` = workspace/project memory shared across sessions for that workspace
- `memory/platforms/<surface>` = platform memory, for example the default memory layer for the web UI
- `memory/global` = cross-surface memory shared by web, TUI, ScalePad, and other server-backed apps

Today, the server exposes these layers as indexed/readable memory through the prompt and `host_capabilities("memory")`. Explicit write/save tools are still the next step.

Server routing now has three channels:

- `active_provider` = the main `agent/chat/coder` route
- `fim_provider` = optional dedicated FIM route
- `vision_provider` = optional dedicated image-analysis/vision route

Fallbacks are intentionally simple:

- if `fim_provider` is unset, FIM uses `active_provider`
- if `vision_provider` is unset, vision uses `fim_provider`
- if both are unset, vision also uses `active_provider`

That lets you keep one backend for everything, route `fim + vision` together to a faster/smaller model, or split all three later without changing the prompt model.

On the server side, credentials resolve like this:

1. inline `api_key` in the active runtime/TOML provider
2. `api_key_env`
3. auth store lookup in `backend.auth_namespace`, then `shared`

For `codex-server`, the default namespace is `server`.

`codex-client` resolves config in this order:

1. `CODEX_LLM_ENDPOINT` + `CODEX_LLM_MODEL` + optional `CODEX_LLM_API_KEY`
2. `codex-client.toml` / `~/.blazer/client.toml`
3. `~/.blazer/tui.toml`
4. `codex-server.toml`

The product split is now:

- browser web UI: app -> codex-server -> provider
- embedded/native apps (`codex-client`, future Tauri, Hypr-Link): either `direct` or `server`

In `server` mode, the settings screen can now update the active backend at runtime:

- switch provider / endpoint / model without restarting the server
- switch the `agent`, `fim`, and `vision` routes independently when needed
- refresh the provider's real `/v1/models` catalog
- keep the secret inline for the current runtime or point the server at an env var like `OPENROUTER_API_KEY`

For browser deployments, keep provider credentials on the server side. `direct` is reserved for embedded/native apps that own their own local settings store.

The practical split is:

- provider catalog = what providers/models/endpoints exist
- auth store = which secret belongs to which provider/app namespace

That matches the pattern used by tools like Claurst and OpenCode: config and credentials are separate.

The server runtime also exposes a workspace-oriented execution path for autonomous or artifact-heavy tasks:

- `workspace_exec` runs commands inside the current session workspace
- default profiles like `docs_lab`, `python_lab`, and `git_lab` choose sensible working directories
- outputs are expected to flow through `attachments` -> `scratch` -> `artifacts`
- logs are persisted inside the session workspace
- `host_capabilities(topic?)` and `tool_search(query, include_schema?)` keep tool discovery dynamic instead of inflating the base prompt
- `web_fetch(url, format?, timeout?)` now uses browser-like headers, format-aware `Accept`, and a Cloudflare fallback pass inspired by OpenCode
- `web_search(query, max_results?, provider?)` prefers Brave when `BRAVE_SEARCH_API_KEY` exists, otherwise tries Exa MCP, then falls back to DuckDuckGo instant answers
- `image_analysis(prompt, file_id?|image_path?)` now works server-side against the configured vision route, so image attachments can be inspected without switching the main chat backend manually
- the server now tracks artifacts explicitly:
  - `GET /api/artifacts/:session_id`
  - `POST /api/artifacts/publish/:session_id`
  - `GET /api/artifacts/download/:session_id/:artifact_id`
- in `surface=web`, raw repo/filesystem mutation tools are not preloaded in the prompt and `workspace_exec` prefers an artifact workflow rooted in `attachments`, `scratch`, `artifacts`, and `logs`
- when `bubblewrap` is available, `workspace_exec` on the web surface runs inside a real filesystem sandbox bound to those session directories
- this is still not a microVM or full container runtime yet, but it is a much tighter server-side artifact sandbox than the old unrestricted process model
- the intended production server target is Linux, ideally Ubuntu Server or Linux under WSL; Windows clients only need to talk to the server, not host the sandbox themselves

Prompting now follows the same split. The active system prompt is composed from `assistant_name + surface + workload + execution_mode`, so `web`, `tui`, `tauri`, `hypr-link`, `blazer-remote`, and `fim` can diverge cleanly without hand-maintaining one giant prompt. The contract and future direction live in [PROMPTING.md](/home/user/proyectos/codex/PROMPTING.md).

One practical note about context windows: Blazer does not reliably learn token limits from `/v1/models`, because most OpenAI-compatible backends do not expose a trustworthy `context window` field there. In practice the active `context_size` comes from your provider catalog or TOML. For MiniMax, the examples and seeded catalog now default to `200000` so the server/TUI do not artificially clamp it to `32768`.

When a server-backed turn finishes, the `done` event now carries context metrics too: `estimated_context_tokens`, `max_context_tokens`, and `compaction_trigger_tokens`. That keeps autocompaction decisions server-owned while giving any client enough data to render a token/context meter if it wants one.

The TUI now mirrors that direct-mode flow with:

- `/model <id>`
- `/provider <provider-id|custom>`
- `/provider api-key <token>`
- `/provider api-key-env <ENV_VAR>`
- `/provider models`
- `/server <http://host:8080>` to switch the TUI into server mode
- `/server direct` to switch the TUI back to direct mode

If `codex-client.toml` exists in the project root, the TUI reads it automatically. A local project config can now point the TUI straight at `codex-server`:

```toml
[connection]
mode = "server"
server_url = "http://localhost:8080"
provider = "openrouter"
```

## Hardware Target

- **Hardware**: 1x MI50 GPU, Linux Server
- **Stack**: llama.cpp direct (CUDA/ROCm build)
- **Model**: Large agent models (fits within VRAM depending on quantization)

---

## Testing Plan

- **LM Studio on Windows**: Concluded. Served as initial validation for agent loop and UI.
- **MI50 on Linux**: Current stage. Full stack: server → agent loop → tool calls → JSONL → autonomous PR generation via `blazer-remote`.r lives in [docs/porting/CLAURST_PORTING.md](./docs/porting/CLAURST_PORTING.md), and the file-by-file tracker lives in [docs/porting/to-migrate.md](./docs/porting/to-migrate.md).

## Agent Modes

### Rust Embedded
Specialized for ESP32, no_std, embassy, embedded-hal development.
```
/mode rust_embedded
```

### TypeScript Full Stack
React, Node.js, modern web development.
```
/mode typescript
```

### Debug Assistant
Analyze errors, trace bugs, suggest fixes.
```
/mode debug
```

### Code Architect
Planning, design, system architecture (read-only).
```
/mode architect
```

## Keyboard Shortcuts

### Global
- `Ctrl+C` - Quit
- `Ctrl+N` - New session
- `Ctrl+S` - Switch session
- `Ctrl+M` - Change mode
- `Ctrl+/` - Help

### Chat
- `Enter` - Send message
- `Esc` - Cancel input
- `@` - File mention autocomplete
- `/` - Command palette

### Tool Approval
- `y` or `Enter` - Approve
- `n` or `Esc` - Reject
- `v` - View full details

## Commands

```
/sessions          - List all sessions for current workspace
/new <name>        - Create new session
/switch <name>     - Switch to session
/mode <mode>       - Change agent mode
/clear             - Clear chat history
/stop              - Stop current generation
/undo              - Undo last tool execution
/help              - Show help
```

## Development

### Project Structure

```
codex/
├── crates/
│   ├── codex-common/      # Shared types & protocol
│   ├── codex-server/      # Server (LLM & orchestration)
│   └── codex-client/      # Client (TUI & tools)
├── prompts/               # System prompts for modes
│   └── modes/
│       ├── rust_embedded.md
│       ├── typescript.md
│       ├── debug.md
│       └── architect.md
└── themes/                # TUI color themes
    └── default.toml
```

### Adding a New Mode

1. Create system prompt in `prompts/modes/yourmode.md`
2. Add mode definition in `codex-common/src/types.rs`:

```rust
impl AgentMode {
    pub fn your_mode() -> Self {
        Self {
            id: "your_mode".into(),
            name: "Your Mode".into(),
            description: "Description".into(),
            system_prompt: include_str!("../../../prompts/modes/yourmode.md").into(),
            // ... configure tools and settings
        }
    }
}
```

### Adding a New Tool

1. Add tool type in `codex-common/src/tools.rs`:

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ToolType {
    // ... existing tools
    YourTool,
}
```

2. Implement execution in `codex-client/src/tools/mod.rs`:

```rust
impl ToolExecutor {
    async fn your_tool(&self, args: &serde_json::Value) -> Result<ToolExecutionResult> {
        // Implementation
    }
}
```

## Contributing

Contributions are welcome! Please read CONTRIBUTING.md for details.

## License

MIT License - see LICENSE file for details.

## Credits

Built with:
- [ratatui](https://github.com/ratatui-org/ratatui) - Amazing TUI framework
- [tokio](https://tokio.rs) - Async runtime
- [axum](https://github.com/tokio-rs/axum) - Web framework
- Inspired by Claude Code, OpenCode, and Cline

## Roadmap

- [ ] Complete LLM streaming implementation
- [ ] Full tool execution (edit, bash, search, git, lsp)
- [ ] Session persistence with SQLite
- [ ] Context compression and optimization
- [ ] Multiple LLM provider support
- [ ] Plugin system
- [ ] Voice input support
- [ ] Web UI alternative

---

Made with ❤️ by Javier for the embedded Rust community
