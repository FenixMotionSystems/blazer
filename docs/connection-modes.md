# Direct mode and server mode

`blazer`, the terminal UI, runs the agent loop itself. Always. The difference
between the modes is where the **model** lives, not where the tools run.

```toml
[connection]
mode = "direct"   # or "server", or "offline"
```

## The three modes

| Mode | The model call goes to | What you need | What you get |
|---|---|---|---|
| `direct` | the provider in this file, from this machine | an endpoint and its key, here | everything works with no server at all |
| `server` | `blazer-server`, which holds the credentials | a server URL and an account | one set of keys for every machine; sessions, memory, projects and the ledger shared |
| `offline` | nowhere | nothing | read what is already on disk; no model calls |

In `server` mode the TUI asks the server for a completion on
`POST /v1/chat/completions` (the relay) and runs the turn here. The server
resolves which provider and model that pair means, so this machine does not need
the keys, and `[connection] server_provider` / `server_model` name an entry of
the **server's** catalog, not this machine's.

## What stays local, and the one exception

A TUI in `server` mode still executes its own tools: files, shell, git, memory,
skills and media generation run on your machine, as you. The server is a model
relay plus the features that need a shared place — sessions, memory and project
data, provider and model configuration, and the spending ledger. Do not read
"server mode" as "the turn runs on the server": it does not, and a document that
says so is out of date.

The exception is a fixed set of tools whose **keys** live on the server: web
search and fetch, YouTube, storage, contacts, GitHub, Figma and mail, plus the
MCP servers the server declares its own. Only those go through
`POST /api/tools/execute`, and the list is `ToolType::is_server_side()` in
`crates/blazer-common/src/tools.rs`. Two consequences worth knowing:

- A connector that needs your files or your shell is local: the TUI's own MCP
  manager answers first when both have the same name.
- A permission card is still shown by the TUI, and your `permissions.json` still
  decides. Nothing leaves the machine without your yes.

## The web chat is a third surface, not a mode

`blazer-server` runs the loop for the **web chat**, with its own tool allowlist
(`available_host_tools_json` in `crates/blazer-server/src/host_capabilities.rs`):
no `Bash`, no `Git`, file tools confined to the session's `repo/`, `artifacts/`,
`scratch/` and `logs/`, and sandboxed commands in `blazer-runner`. It is a
chatbot that can run things in a jail, not a coding agent. For programming there
are the TUI and the coder, and a coder job keeps `Bash` and `Git` because it runs
with the `autonomous` workload.

## Choosing one

- One machine, one model, no accounts: `direct`.
- Several machines, one GPU box, keys you do not want on a laptop: `server`,
  and connect the TUI to it.
- A browser as the interface: run `blazer-server` and use the web app; the TUI
  can be connected to the same server at the same time.

## See also

- [`providers.md`](providers.md) — what a provider needs, and the key order
- [`permissions.md`](permissions.md) — rules, modes and what the jail covers
- [`architecture/ARCHITECTURE.md`](architecture/ARCHITECTURE.md) — the crates and
  the loop, in one page
