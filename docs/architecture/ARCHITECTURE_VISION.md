# Blazer Platform — Architecture Vision

> This document captures the intended architecture for the Blazer platform across all surfaces and execution modes. It serves as a living reference for development priorities and design decisions.

---

## Surface Hierarchy

The platform is organized in three layers of increasing agency:

| Surface | Role | Host | Agency Level |
|---|---|---|---|
| **Web (Blazer chat)** | Chatbot with a sandboxed runner for artifacts and quick analyses — **not a coding agent** | `blazer-server` + `blazer-runner` | Conversational — writes stay inside the session workspace; no shell of its own |
| **Coder (blazer-remote)** | Autonomous coding agent | `blazer-server` | Full coding — creates branches, PRs |
| **Desktop (Tauri app)** | Full agent with PC/browser control | Tauri + embedded core | Full autonomy — filesystem, browser, multi-agent |

### Web (Blazer Chat)
- **Not an agent, and not a coding agent.** A high-quality chatbot that can reason, search the web, and create artifacts in a sandbox.
- **What the isolated runner is for:** artifacts, quick analyses, and anything that is born out of a conversation — a script that has to run, a file that has to be inspected, a chart that has to be produced. Those commands run in `blazer-runner`'s bubblewrap jail over HTTP (`workspace_exec`), not on the server's own filesystem.
- **No shell and no git of its own.** The web-chat tool list is an allowlist — `available_host_tools_json` in `crates/blazer-server/src/host_capabilities.rs` — and it carries no `bash` and no `git`; file tools are confined to the session's `repo/`, `artifacts/`, `scratch/` and `logs/`. A coder job is not restricted that way because it runs with the `autonomous` workload, not `chat`.
- **For programming, the TUI and the coder.** The TUI runs its own tools on the person's machine (see `AGENTS.md`); the coder is the autonomous coding job with branches and PRs. The web chat does not take that work.
- Features a **scratching system** with independent temporary directories per session to work and deliver artifacts.
- Sessions are stored directly on the server.
- The experience should rival commercial chatbots (ChatGPT, Claude) but running fully local.

### Coder (blazer-remote)
- Reimplementation/extension of the core for autonomous coding work.
- Sessions are stored directly on the server.
- Works on isolated git worktrees per session where it clones the repo and works autonomously.
- Creates branches, commits, and can open PRs.
- Has full access to `WriteFile`, `EditFile`, `Bash`, `Git`, `Grep`, `Glob`, etc.
- Browser control tool (`browser_screenshot`) is relevant here for **UI development debugging** — the agent can take a screenshot of the frontend it's building and verify visually.

### Desktop (Tauri App)
- Essentially the web app with extra powers.
- Embeds `blazer-core` with MCPs and tools, but sandboxed appropriately.
- Hosts the **agent mode**: full PC control, browser automation, multi-agent orchestration.
- Windows and Linux support. Browser control should be cross-platform; PC control can be Windows-first if needed.
- Reuses parts of the web frontend for chat UI, but adds agent-specific views.
- Important: this is the right home for **client-local MCPs** that depend on heavyweight desktop software or graphical sessions.
  - Examples: KiCad, CAD suites, local browser automation, design tools, media tools, desktop-native assistants.
  - These should not be forced through `blazer-server` if they fundamentally depend on the user's installed software stack.

---

## Clients Embedding blazer-core

All these embed the core engine which has the full tool inventory:

| Client | Type | Notes |
|---|---|---|
| TUI | Terminal | Coding-first, keyboard-driven |
| ScalePad | DevTool | Specialized developer tool |
| Tauri App | Desktop | Full agent with browser/PC control |
| blazer-remote | Server worker | Autonomous coding agent |

The core (`blazer-core`) owns:
- All tool implementations (file ops, bash, git, workspace_exec, web, vision, etc.)
- The agent loop (stream → parse tool calls → execute → loop)
- Tool approval/rejection state machine
- `ask_user` for interactive questioning
- Session persistence and compaction
- Todo/planning system
- The shared MCP abstraction, including both:
  - **server-hosted MCPs** for headless/shared capabilities
  - **client-hosted MCPs** for local heavyweight app integrations

## MCP Placement Principle

MCPs are not automatically "server features".

We want two deployment classes:

1. **Server-side MCPs**
   - Run near `blazer-server`
   - Good for shared, headless, low-UI integrations
   - Examples: docs, search, GitHub, indexing, remote automation

2. **Client-side MCPs**
   - Run near the client surface embedding `blazer-core`
   - Good for local graphical or heavyweight software integrations
   - Examples: KiCad, CAD, browser control, creative desktop apps

Design consequence:
- the MCP layer should belong conceptually to the **core runtime**
- each host surface decides which MCP servers it can actually launch or connect to
- TUI/Tauri/Hypr-Link should be able to use client-local MCPs even when `blazer-server` is absent or intentionally minimal

---

## Planned: `browser_screenshot` Tool

### Purpose
Allow the agent to take screenshots of web pages during development, enabling visual verification of frontend work.

### Use Cases
1. **Coder mode**: Agent builds UI → takes screenshot → runs `image_analysis` → decides if it matches requirements → iterates.
2. **Agent mode (Tauri)**: Agent controls browser → takes screenshot → uses `ask_user` to show user and ask for feedback before continuing.

### Proposed Flow (Agent Mode)
```
1. Agent modifies frontend code
2. Agent calls browser_screenshot({url, selector?, viewport?})
3. Agent calls image_analysis({image_path, prompt: "Does this match the user's request?"})
4. If uncertain → ask_user({
     question: "Is this what you wanted?",
     options: ["Yes, looks good", "No, change X"],
     // with screenshot attached/referenced
   })
5. User sees screenshot in Tauri app and responds
6. Agent iterates or finalizes
```

### Key Design Decision
The agent should **never** claim "it looks great" without visual verification. The `ask_user` + screenshot pattern forces a human checkpoint for visual work, preventing the agent from confidently shipping broken UIs.

### Platform Support
- **Browser control**: Cross-platform (Linux + Windows) — likely via headless Chromium or Playwright integration
- **PC control (screenshots, input)**: Can be Windows-first, Linux support via X11/Wayland APIs

---

## Planned: `ask_user` in Web Frontend

### Current State
- ✅ `ask_user` is fully implemented in `blazer-core` (parse, normalize, state machine)
- ✅ The agent loop pauses and waits for `HostMessage::UserInputResponse`
- ✅ `blazer-server` now forwards `AskUserQuestion` as a real `ServerMessage`
- ✅ The TUI already renders `ask_user` prompts with options and optional freeform input
- ❌ No UI component in the web frontend renders agent questions yet

### What's Needed
1. **Frontend**: Render a question card in the chat with option buttons + optional freeform input
2. **Frontend**: Send the response back through WebSocket as a `UserInputResponse`
3. **Product decision**: keep deciding which surfaces should stay fully autonomous vs interactive

### Priority
- **Web chatbot**: Low priority (chatbot doesn't typically need to ask questions)
- **Tauri app**: High priority (essential for the screenshot + visual verification flow)

---

## Memory & Storage System

### Local Storage (ScalePad & Blazer TUI)
All local app sessions are stored in `~/.blazer/` (`BLAZER_HOME` moves that root).
- **Global Service Memory**: Lives directly in `~/.blazer/` and is shared around all local apps (TUI, ScalePad).
- **Workspace Data**: Lives in `~/.blazer/workspaces/<workspace_id>/`. This folder contains project-specific memory and config. `<workspace_id>` is the project directory with everything but letters and digits turned into dashes — `/home/user/my_app` → `home-user-my_app` (`workspace_id_from_path` in `crates/blazer-core/src/session.rs`).
- **Sessions**: `~/.blazer/workspaces/<workspace_id>/sessions/<uuid>/` — one folder per session, inside the workspace's `sessions/` folder, not directly under the workspace root (`blazer_sessions_dir_for_project`, same file).
  - Contains `conversation.jsonl` (raw session data, append-only).
  - Contains an `assets/` subfolder where raw images/assets are stored (base64 embeddings are strictly avoided to save space).

### Server Storage (Web & Blazer Remote)
The server maintains its own storage for web and remote sessions, along with a **general shared memory** accessible by all surfaces.
- **Sessions**: `<sessions_dir>/<surface>/<uuid>/`, built by `sessions_dir_for_surface` in `crates/blazer-server/src/main.rs`. `[storage] sessions_dir` is `./data/sessions` in `examples/server.example.toml`; `<surface>` is the run's own surface — `web` unless `agent.default_surface` says otherwise. There is **no workspace level** on the server, and each session folder holds the same `conversation.jsonl` and `assets/` as the local ones.
- **Everything else** — projects, coder jobs, shadow git — lives under `[storage] worktrees_dir` and `[storage] shadow_git_dir`, not inside the session folders.

### Session Linking (Cross-Device/Cross-Surface)
A major feature is the ability to share sessions between local and remote.
You can talk about a project on the web, then move to the TUI and carry it out locally.
By "linking" a project with name `N` on one PC and `N` on another PC to the same memory store on the server, users can seamlessly transition sessions without being forced into a strictly local or strictly remote workflow.

---

## Server Stack & Hardware
- **Hardware**: The server aims to run `llama.cpp` efficiently. The target hardware is a single **MI50 GPU** (replacing the old 2x P100 plans).
- **Compatibility**: The server accepts OpenAI-compatible and Anthropic-compatible APIs as fallback or alternatives.
- **Note**: Previous tests with `LM Studio` were temporary and have been concluded. The main path forward is native `llama.cpp`.

---

## Development Status
- **Phases C and D**: ✅ COMPLETED.
- **Internal Naming**: The ecosystem is officially called **Blazer**, but internal crate names using `codex` (e.g., `blazer-core`, `blazer-server`) remain perfectly fine and will not be renamed just for the sake of it.

---

## Frontend Reuse Strategy

The Tauri desktop app should reuse the Blazer web frontend components where possible:

| Component | Reuse? | Notes |
|---|---|---|
| Chat UI (messages, input, streaming) | ✅ Yes | Same visual, different prompt/tools |
| Model Selector | ✅ Yes | Same component |
| Sidebar (sessions, history) | ✅ Yes | Same component |
| Markdown renderer | ✅ Yes | Same component |
| Agent mode view | ❌ New | New view for PC/browser control, multi-agent orchestration |
| Screenshot preview | ❌ New | Inline preview of browser screenshots |
| `ask_user` dialog | ❌ New | Question card with options + freeform |
| Tool approval UI | 🔄 Enhanced | Existing approve/reject, but richer for destructive ops |

---

## Summary: What's NOT an All-in-One

The explicit goal is to avoid building a monolithic "do-everything" tool. Instead:

- **Blazer web** = ChatGPT/Claude equivalent, local, with artifact sandbox
- **blazer-remote** = Devin/Codex equivalent, autonomous coding
- **Tauri app** = Computer-use agent, browser automation, multi-agent

Three distinct experiences sharing one core engine (`blazer-core`) and one backend (`blazer-server`). Not three separate ugly tools — one ecosystem with clear separation of agency levels.
