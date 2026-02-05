# Codex - Architecture Documentation

## System Overview

Codex is a client-server AI coding agent with a clean separation between the LLM inference (server) and tool execution (client).

```
┌──────────────────────────────────────────────────────────────┐
│                         CODEX SYSTEM                          │
├─────────────────────────────┬────────────────────────────────┤
│         CLIENT (TUI)        │        SERVER (GPU)            │
│                             │                                │
│  ┌───────────────────────┐  │  ┌──────────────────────────┐ │
│  │   User Interface      │  │  │   WebSocket Handler      │ │
│  │   (ratatui + theme)   │  │  │   (axum + tokio-tungstenite) │
│  └───────────────────────┘  │  └──────────────────────────┘ │
│             │               │               │                │
│             ▼               │               ▼                │
│  ┌───────────────────────┐  │  ┌──────────────────────────┐ │
│  │   WebSocket Client    │◄─┼─►│   Agent Orchestrator     │ │
│  │   (tokio-tungstenite) │  │  │   (mode + context mgmt)  │ │
│  └───────────────────────┘  │  └──────────────────────────┘ │
│             │               │               │                │
│             ▼               │               ▼                │
│  ┌───────────────────────┐  │  ┌──────────────────────────┐ │
│  │   Tool Executor       │  │  │   LLM Provider           │ │
│  │   (local fs, bash)    │  │  │   (Ollama/LMStudio)      │ │
│  └───────────────────────┘  │  └──────────────────────────┘ │
│             │               │                                │
│             ▼               │                                │
│  ┌───────────────────────┐  │                                │
│  │   Session Manager     │  │                                │
│  │   (SQLite)            │  │                                │
│  └───────────────────────┘  │                                │
│             │               │                                │
│             ▼               │                                │
│  ┌───────────────────────┐  │                                │
│  │   File Indexer        │  │                                │
│  │   (workspace scan)    │  │                                │
│  └───────────────────────┘  │                                │
└─────────────────────────────┴────────────────────────────────┘
```

## Component Breakdown

### 1. Client (codex-client)

**Status**: 🟠 UI Finalized / Logic In-Progress
**Purpose**: Provide a beautiful TUI and execute tools locally on the user's machine.

**Responsibilities**:
- Render chat interface with WhatsApp-style messages (Implemented)
- Handle user input (text, @mentions, /commands) (Basic UI implemented)
- Execute tools locally (read files, write files, run bash) (Skeletal)
- Manage sessions per workspace (SQLite schema defined)
- Index workspace files for autocomplete (Basic walkdir)
- Request approval for destructive operations (UI implemented)

**Mock System**:
The client includes a `MockAgent` that simulates server responses, allowing for UI development and testing without a functional LLM backend. It supports streaming tokens, thinking blocks, and tool call visualization.

### 2. Server (codex-server)

**Status**: 🔴 Skeletal
**Purpose**: Coordinate LLM inference and orchestrate tool calls.

**Responsibilities**:
- Maintain WebSocket connections with clients (Basic setup)
- Inject appropriate system prompts per mode (Prompts ready)
- Stream LLM responses in real-time (Pending implementation)
- Parse tool calls from LLM output (Pending implementation)
- Request tool execution from client (Pending implementation)
- Manage context window and optimize tokens (Pending implementation)

### 3. Common (codex-common)

**Purpose**: Shared types and protocol between client and server.

**Key Files**:
- `src/protocol.rs` - WebSocket message definitions
- `src/tools.rs` - Tool type definitions
- `src/types.rs` - Shared types (modes, config, etc)

## Communication Flow

### Message Sending Flow

```
1. User types message in TUI
   ↓
2. Client sends ClientMessage::SendMessage { content, mentions }
   ↓ WebSocket
3. Server receives message
   ↓
4. Agent builds prompt (system + history + new message)
   ↓
5. LLM generates response with potential tool calls
   ↓ Stream
6. Server sends ServerMessage::TokenChunk { content }
   ↓ WebSocket
7. Client renders chunks in real-time
```

### Tool Execution Flow

```
1. LLM generates tool call in response
   ↓
2. Server parses tool call
   ↓
3. Server sends ServerMessage::RequestToolExecution {
      id, tool, args, requires_approval
   }
   ↓ WebSocket
4. Client receives request
   ↓
5. If requires_approval:
     Show modal → User approves/rejects
   Else:
     Execute immediately
   ↓
6. Client executes tool locally
   ↓
7. Client sends ClientMessage::ToolResult { id, result }
   ↓ WebSocket
8. Server receives result
   ↓
9. Server adds result to context
   ↓
10. LLM continues with tool result in context
```

## Mode System

Each mode has:
- **System Prompt**: Expert persona and instructions
- **Temperature**: Creativity vs determinism
- **Tools**: Which tools are available
- **Auto-approve**: Which tools don't need user approval
- **Context Strategy**: How to manage context window

### Mode Examples

```rust
rust_embedded:
  - Temperature: 0.1 (very deterministic)
  - Tools: ReadFile, WriteFile, EditFile, Bash, Search, Git
  - Auto-approve: ReadFile, Search
  - Focus: ESP32, no_std, embassy

typescript:
  - Temperature: 0.3 (slightly creative)
  - Tools: ReadFile, WriteFile, EditFile, Bash, Search, Git
  - Auto-approve: ReadFile, Search
  - Focus: React, Node.js, modern web

debug:
  - Temperature: 0.2 (mostly deterministic)
  - Tools: ReadFile, Bash, Search, Git
  - Auto-approve: All (read-only tools)
  - Focus: Error analysis, debugging

architect:
  - Temperature: 0.4 (creative for planning)
  - Tools: ReadFile, Search, Git (NO WRITE TOOLS)
  - Auto-approve: All
  - Focus: Planning, architecture, design
```

## Context Management

### Problem
LLMs have limited context windows (e.g., 16k tokens). We need to fit:
- System prompt (~1k tokens)
- Repository structure (~2k tokens)
- Chat history (variable)
- Current task

### Solution: Smart Context Strategy

```
Total Budget: 16,384 tokens

┌──────────────────────────────────────┐
│ System Prompt (1024 tokens)    6%   │ ← Always included
├──────────────────────────────────────┤
│ Repository Map (2458 tokens)  15%   │ ← AST-based, compressed
├──────────────────────────────────────┤
│ Recent Messages (12,000 tokens) 73% │ ← Reverse chronological
├──────────────────────────────────────┤
│ Reserved (902 tokens)          6%   │ ← Safety buffer
└──────────────────────────────────────┘
```

**Repository Map**:
- Tree-sitter AST parsing
- Extract function signatures, types, imports
- Compress into compact representation
- Update incrementally when files change

**Message Compression**:
- Keep last N messages in full
- Summarize older messages
- Preserve tool calls and results
- Discard redundant thinking blocks

## Tool Security

### Path Traversal Protection

```rust
fn sanitize_path(workspace: &Path, requested: &Path) -> Result<PathBuf> {
    let full = workspace.join(requested);
    let canonical = full.canonicalize()?;
    
    if !canonical.starts_with(workspace) {
        bail!("Path traversal detected");
    }
    
    Ok(canonical)
}
```

### Bash Command Whitelist

Three tiers:
1. **Allowed**: Auto-approved, safe read-only commands
   - `ls`, `cat`, `grep`, `git status`
   
2. **Requires Approval**: Potentially destructive
   - `rm`, `mv`, `git commit`, `cargo build`
   
3. **Forbidden**: Never allowed
   - `sudo`, `dd`, `shutdown`, `kill`

### Tool Execution Timeout

All bash commands have a configurable timeout (default: 30s) to prevent hanging.

## Session Management

Sessions are **scoped to workspaces**:

```
~/.local/share/codex/sessions.db

sessions table:
  - id (UUID)
  - name (user-friendly)
  - mode (rust_embedded, typescript, etc)
  - workspace (absolute path)
  - created_at, updated_at
  - message_count

messages table:
  - id (UUID)
  - session_id (FK)
  - role (user, assistant, system)
  - content
  - thinking (optional)
  - tools (JSON array)
  - timestamp
```

**Why workspace-scoped?**
- Each project has different context
- Prevents context pollution between projects
- Easier to manage and clean up

## Performance Optimizations

### Client Side
- **Lazy Rendering**: Only render visible chat messages
- **Incremental File Indexing**: Watch filesystem for changes
- **Message Batching**: Batch multiple WebSocket messages

### Server Side
- **Streaming Responses**: Stream tokens as they're generated
- **Connection Pooling**: Reuse LLM connections
- **Context Caching**: Cache repo maps per workspace

### Network
- **Binary WebSocket**: Use binary frames for large data
- **Compression**: Gzip large tool results
- **Heartbeat**: Keep connections alive with ping/pong

## Future Architecture Considerations

### Scaling
- Multiple server instances behind load balancer
- Redis for shared session state
- Distributed context storage

### Plugins
- Plugin API for custom tools
- WASM plugins for safety
- Plugin registry and marketplace

### Multi-Model
- Support multiple LLM providers simultaneously
- Model routing based on task type
- Fallback models for availability

## Technology Choices

### Why Rust?
- **Performance**: Fast compilation, low memory usage
- **Safety**: Prevents entire classes of bugs
- **Async**: Excellent async ecosystem (tokio)
- **Cross-platform**: Windows, Linux, macOS

### Why ratatui?
- **Modern**: Active development, great docs
- **Flexible**: Full control over rendering
- **Performant**: Efficient terminal updates
- **Beautiful**: Supports modern terminal features

### Why SQLite?
- **Embedded**: No separate database server
- **Reliable**: Battle-tested, ACID compliant
- **Fast**: Excellent for local storage
- **Portable**: Single file database

### Why WebSocket?
- **Bidirectional**: Server can push to client
- **Low latency**: Persistent connection
- **Streaming**: Perfect for LLM token streaming
- **Standard**: Well-supported everywhere

## Development Workflow

```bash
# Terminal 1: Run server in watch mode
./dev.sh watch server

# Terminal 2: Run client in watch mode  
./dev.sh watch client

# Terminal 3: Tests
./dev.sh test --watch

# Check everything before commit
./dev.sh check
```

## Deployment

### Server (GPU Machine)
```bash
# Build optimized binary
cargo build --release --bin codex-server

# Copy to server
scp target/release/codex-server server:/usr/local/bin/

# Setup systemd service
sudo systemctl enable codex-server
sudo systemctl start codex-server
```

### Client (Your PC)
```bash
# Build optimized binary
cargo build --release --bin codex

# Copy to PATH
sudo cp target/release/codex /usr/local/bin/

# Or use directly
./target/release/codex
```

---

This architecture prioritizes:
1. **Separation of Concerns**: Clear boundaries between components
2. **Security**: Path traversal protection, command whitelisting
3. **Performance**: Streaming, lazy rendering, efficient protocols
4. **User Experience**: Beautiful TUI, fast responses, clear feedback
5. **Extensibility**: Plugin system, multiple modes, configurable tools
