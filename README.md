<div align="center">

# 🔥 Blazer

**The self-hosted AI agent platform that runs on _your_ machine, _your_ model — and learns as you use it.**

One brain (memory + skills), every surface: a web app with a live canvas, a terminal UI, and a remote client/server split so the model can live on your GPU box while you work from anywhere.

🌐 **Official Website:** [fenixmotionsystems.com/projects/blazer](https://fenixmotionsystems.com/projects/blazer)

[![License: AGPL v3](https://img.shields.io/badge/License-AGPL_v3-blue.svg)](LICENSE)
![Rust](https://img.shields.io/badge/Rust-server%20%2B%20TUI-orange)
![Svelte](https://img.shields.io/badge/Web-SvelteKit-ff3e00)
![Local-first](https://img.shields.io/badge/LLM-local--first-success)

</div>

---

## Why Blazer is not "just another AI suite"

Most AI tools rent you intelligence by the token from someone else's cloud. Blazer is the opposite:

- **🔒 Local-first, BYO-model.** It runs on your machine: point it at your own `llama.cpp` / Ollama / LM Studio endpoint and it works fully offline, with no per-token cost. Cloud providers are **optional and yours to pick** — a free OpenAI-compatible cloud model works for a zero-GPU try, and you turn one on only if you want it.
- **🧠 It learns and keeps what it learns.** A layered **memory** and a **self-improving skills** engine: the agent writes a reusable skill after it solves something non-trivial, scores it by real outcomes, and prunes the ones that don't pan out. The longer you use it, the better it gets — and it's all plain files you can read and edit. → **[How it learns](docs/how-it-learns.md)**.
- **🖥️ One brain, every surface.** The same sessions, memory and skills back a **web** app (chat + a CodeMirror **canvas**), a **terminal UI**, and a **client/server** split: keep the heavy model on a GPU server, drive it from a laptop over WebSocket.

> Cloud AI rents you intelligence by the token. Blazer grows its own, on your hardware, and keeps it.

## Architecture

```
        Surfaces (one shared brain)                     blazer-server
 ┌──────────────┐   ┌──────────────┐            ┌──────────────────────────┐
 │  Web (SPA)   │   │  TUI `blazer`│            │  web chat: loop + tools  │
 │  chat+canvas │   │  direct /    │  WebSocket │  memory (7 layers)       │
 │              │◄─►│  server mode │◄══════════►│  self-improving skills   │
 └──────────────┘   └──────────────┘  /ws/chat  │  sessions (JSONL)        │
        ▲                                        │  serves the web SPA      │
        │ served from web/build                  └────────────┬─────────────┘
        └────────────────────────────────────────────────────┘
                                                  │ OpenAI-compatible
                                          ┌───────▼────────┐
                                          │  your LLM      │
                                          │  llama.cpp /   │
                                          │  Ollama / cloud│
                                          └────────────────┘
```

- **`blazer-server`** — the web backend: runs the loop and the tools for the **web chat**, serves the SPA, exposes `/ws/chat`, and relays model calls (holding the keys) for a TUI in `server` mode.
- **web** — SvelteKit SPA: chat plus a live **canvas** (CodeMirror) for code/markdown/docs.
- **`blazer`** (TUI) — terminal client; `direct` mode embeds the core, `server` mode relays completions through `blazer-server`. In **both** modes it runs its own tools on your machine — the server never executes them for it.

## Install

The terminal UI ships as a prebuilt binary, checksum verified, no `sudo`:

```bash
curl -fsSL https://raw.githubusercontent.com/FenixMotionSystems/blazer/main/install.sh | sh
```

On Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/FenixMotionSystems/blazer/main/install.ps1 | iex
```

`blazer update` keeps it current, and uninstalling is deleting one file
(on Windows, a folder and its `PATH` entry).
Installing, updating, uninstalling and the Docker server are all in
**[docs/install.md](docs/install.md)**. This is an early version: the installer
takes the newest beta while there is no finished one, and says so when there is
nothing published. If something fails, `blazer report` prepares a file to
attach to an issue, with no keys or conversations in it.

The quickstart below builds everything from source.

## Quickstart

> Prereqs: **Rust** (`cargo`), **Bun**, and an **OpenAI-compatible LLM endpoint** — a local `llama.cpp`/Ollama/LM Studio, _or_ a free [OpenRouter](https://openrouter.ai) key for a no-GPU try.

```bash
git clone <this-repo> blazer && cd blazer

# 1. Configure: ONE of these two
cp examples/server.example.toml blazer-server.toml
#   a) your own model: edit [providers.local] base_url, model_name and models
#   b) OpenRouter, no GPU: keep the file as it is and set these three
export BLAZER_ACTIVE_PROVIDER=openrouter
export OPENROUTER_API_KEY=sk-or-...
export OPENROUTER_MODEL=...               # a model id from openrouter.ai/models

# 2. Build the web SPA (served by the server)
cd web && bun install && bun run build && cd ..

# 3. Build + run the server
cargo build --release -p blazer-server
./target/release/blazer-server            # → http://localhost:8080
```

Open **http://localhost:8080**, create the admin account it asks for, and start
chatting. It only listens on this machine: to reach it from others, create that
account first and then set `host = "0.0.0.0"` in `blazer-server.toml`. The model's answers, your sessions, memory and any skills it learns all live under `./data/`.

### Optional: the terminal UI

```bash
cargo build --release -p blazer-client    # binary: `blazer`
cp examples/client.example.toml blazer-client.toml # mode = "direct" or "server"
export OPENROUTER_API_KEY=sk-or-...       # the example talks to OpenRouter
./target/release/blazer
```

For another provider or your own model, open `/provider` inside, or copy
`examples/blazer-providers.example.json` to `~/.blazer/providers.json`.

## Where things are

| Folder | What's inside | Go there to… |
|--------|---------------|--------------|
| `crates/` | The Rust code: `blazer-core` (the agent), `blazer-server`, `blazer-client` (the terminal UI), `blazer-common`, `blazer-extras` (optional connectors: YouTube, GitHub, mail…), `blazer-rag`, `blazer-mcp`, `blazer-runner` (the sandbox) | read or change how Blazer works |
| `web/` | The web app (SvelteKit) | change the browser UI |
| `examples/` | Every example config, ready to copy | set Blazer up |
| `docs/` | Architecture, guides and reference — start at [docs/README.md](docs/README.md) | learn how something works |
| `deploy/` | Docker images and a production compose — see [deploy/README.md](deploy/README.md) | run Blazer on a server |
| `prompts/` | The system prompts per mode and profile | tune what the agent is told |
| `skills/` | Skills shipped with Blazer | see or add built-in skills |
| `themes/` | Terminal UI color themes | add a theme |

Your own config (models, keys, server addresses) never goes in the repo: it lives in `~/.blazer/` or on your server.

## Configuration

- **`blazer-server.toml`** — `[server]` host/port + `web_dir`; `[providers.*]` (local llama.cpp, OpenRouter, MiniMax, …); `[storage]` data dirs; `[agent]` behaviour. Secrets come from `api_key_env` or `~/.blazer/auth.json`, never the file.
- **`blazer-client.toml`** — TUI: `connection.mode` (`direct`/`server`/`offline`), which provider/model each mode uses, language and theme, the skills toggle, and per-model context/output-token overrides. Tool permissions are **not** here — they are deny/ask/allow rules in `~/.blazer/permissions.json` (and `.blazer/permissions.json` per project), editable from Settings → Permissions in the web or `/permisos` in the TUI; see `examples/permissions.example.json`.
- **`examples/blazer-providers.example.json`** — the provider catalog (copy and edit).

See `examples/server.example.toml` / `examples/client.example.toml` for fully commented examples.
The required fields, the order a key is looked up in and the per-workload routes are in
**[docs/providers.md](docs/providers.md)**; the rules, the modes and what the sandbox covers, in
**[docs/permissions.md](docs/permissions.md)**.

## Status — what's real vs in progress

Blazer is used daily; it's also moving fast. Honest state:

| Area | State |
|------|-------|
| Web app (chat + canvas), sessions, memory | ✅ working, daily-driver |
| `blazer-server` + `/ws/chat`, direct & server modes | ✅ working |
| Self-improving skills (auto-author, outcome scoring, prune) | ✅ working |
| Custom **Agentes** (instructions + tool policy + per-project knowledge, built via a conversational builder) | ✅ working — create/edit agents, upload knowledge (docx/pdf/xlsx → text) |
| Knowledge **RAG** (semantic retrieval over an agent's knowledge, server-side) | ✅ working — `blazer-rag` engine (chunk + embed + its own vector store), prompt manifest + `knowledge_search` tool, wired into the server's tool roster |
| Sub-agents & **swarm** (spawn focused child agents — blocking / async / parallel) | ⚙️ working |
| **Coder** (autonomous coding jobs that ingest spec docs and push to a branch) | 🧪 newer, less battle-tested |
| Terminal UI | ⚙️ working, rougher edges |
| Token accounting | ⚙️ the provider's `usage` when it reports one; llama.cpp's `/tokenize` or your model's own `tokenizer.json` (`[connection.model_tokenizers]`) when it does not, and a correction learned from the turns that did report | 
| Sandboxed web "workspaces" (clone & investigate repos in a bwrap jail) | ✅ wired: web-chat `workspace_exec` routes to the runner jail (clone + isolated exec + templates + idle GC), surfaced in capabilities/prompt; opt-in toggle + persistent-workspace UI still pending |
| **ChatGPT subscription** (link a ChatGPT account instead of an API key) | 🧪 experimental, **not announced as available** — the code is in the tree, but the feature is not offered as supported until OpenAI gives permission. Linking a provider with your own API key is the supported path |
| Browser tools (drive a Chromium window) | 🧪 experimental, off in every session until `/tools browser` — works for simple flows (open → navigate → screenshot), heavy on vision tokens |
| Computer-use tools | 🧪 experimental, off in every session until `/tools computer-use` — rough |
| Hosted/auto-deploy, OCR endpoint | 🚧 infra, optional |

More on the broader vision (desktop, office suite, and where this is heading): **[fenixmotionsystems.com](https://fenixmotionsystems.com)**.

## Feedback and security

Bug reports and ideas are welcome as [issues](CONTRIBUTING.md); code
contributions are not accepted for now. For a vulnerability, write in private:
[SECURITY.md](SECURITY.md).

## License

[AGPL-3.0-only](LICENSE) — © 2025. Built with local models, for people who want to own their stack. The AGPL means: run it, fork it, build on it — but if you offer a modified Blazer as a network service, you share your source too.

Two parts are derived from other projects and keep their licences: the ChatGPT
sign-in flow and the agent-lifecycle model come from [OpenAI
Codex](https://github.com/openai/codex) (Apache-2.0), and the provider-option
lowering comes from [opencode](https://github.com/sst/opencode) (MIT). See
[`NOTICE`](NOTICE) for what was taken and which files carry it.
