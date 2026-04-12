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
│  - Your PC      │                    │  - 2x Tesla P100 │
│  - Tools Exec   │                    │  - Ollama/LMStudio
│  - Sessions     │                    │  - Agent Logic   │
└─────────────────┘                    └──────────────────┘
```

## Installation

### Prerequisites

- **Rust** 1.75+ (install from [rustup.rs](https://rustup.rs))
- **Server**: Ollama or LMStudio with a model like `april-v1.6` or `glm-4.7b-flash-reap`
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

First, ensure Ollama is running with your model:

```bash
# Pull the model (if not already)
ollama pull april-v1.6

# Start Ollama (it runs on localhost:11434 by default)
ollama serve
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
provider = "ollama"  # or "llamacpp" / "openai_compat"
base_url = "http://localhost:11434"
model_name = "april-v1.6"
temperature = 0.2
max_tokens = 4096
top_p = 0.95
```

For multi-provider server mode, define named presets and let the UI switch the active one:

```toml
[backend]
active_provider = "${CODEX_ACTIVE_PROVIDER:-p100-local}"
allow_outbound_api = true

[providers.p100-local]
label = "P100 local"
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
- refresh the provider's real `/v1/models` catalog
- keep the secret inline for the current runtime or point the server at an env var like `OPENROUTER_API_KEY`

For browser deployments, keep provider credentials on the server side. `direct` is reserved for embedded/native apps that own their own local settings store.

The practical split is:

- provider catalog = what providers/models/endpoints exist
- auth store = which secret belongs to which provider/app namespace

That matches the pattern used by tools like Claurst and OpenCode: config and credentials are separate.

Prompting now follows the same split. The active system prompt is composed from `assistant_name + surface + workload + execution_mode`, so `web`, `tui`, `tauri`, `hypr-link`, `blazer-remote`, and `fim` can diverge cleanly without hand-maintaining one giant prompt. The contract and future direction live in [PROMPTING.md](/home/user/proyectos/codex/PROMPTING.md).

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

## Claurst Reference

`claurst/` is now cloned inside this repo as a permanent reference. The current shortlist of ports worth bringing over lives in [docs/porting/CLAURST_PORTING.md](./docs/porting/CLAURST_PORTING.md), and the file-by-file tracker lives in [docs/porting/to-migrate.md](./docs/porting/to-migrate.md).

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
