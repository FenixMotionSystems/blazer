# Codex - AI Coding Agent

A beautiful, performant TUI-based AI coding agent optimized for local LLM deployment.

## Project Status: 🛠️ Alpha / UI Mockup

**Codex is currently in active development.** 
The TUI is highly polished and feature-complete for visualization, but the LLM server and real tool execution are being implemented. 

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
- 💾 **Session Management** - Persistent conversations scoped to your workspaces (SQLite)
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
[llm]
provider = "ollama"  # or "lmstudio"
base_url = "http://localhost:11434"
model = "april-v1.6"
temperature = 0.2
max_tokens = 4096

[server]
host = "0.0.0.0"
port = 8080
```

### Client Config

Create `~/.config/codex/client.toml`:

```toml
[connection]
server_url = "ws://192.168.1.100:8080"

[ui]
theme = "default"  # themes/default.toml

[modes]
default = "rust_embedded"

[workspace]
max_context_tokens = 16384
```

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
