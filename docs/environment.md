# Environment variables

Every `BLAZER_*` variable Blazer reads, what it does, its default and where it
is read. Nothing here is required: an install with no variables set works, and
the defaults in this table are the ones it uses.

A value can come from three places, and the first one wins:

1. **the process environment** — your shell, `docker compose`, a systemd unit;
2. **`$BLAZER_HOME/blazer.env`**, read when the TUI starts;
3. **`.env.local` or `.env` beside a config file**, read when that file is
   loaded (`blazer-server.toml`, `client.toml`). The server's TOML also
   understands `${NAME}` and `${NAME:-default}` inside its values, so a name can
   appear in `examples/server.example.toml` without being a variable the code
   knows.

None of those files overrides your shell: a variable already set in the process
stays. The `CODEX_*` names of the tool this grew out of are *not* a general
fallback — `CODEX_PROVIDERS_FILE` is still read, as an **alias** of
`BLAZER_PROVIDERS_FILE`: the Blazer name wins when both are set, and a session
says so once when the old one is the only one there. `CODEX_AUTH_FILE` is not
read at all.

## Where things live

| Variable | Default | What it does | Read in |
|---|---|---|---|
| `BLAZER_HOME` | `~/.blazer` | the folder every file of Blazer's own lives in: config, credentials, sessions, memory, ledger, agents | `blazer-common/src/machine_guard.rs` |
| `BLAZER_AUTH_FILE` | `$BLAZER_HOME/auth.json` | the credential store | `blazer-common/src/auth.rs` |
| `BLAZER_ACCOUNTS_FILE` | `$BLAZER_HOME/accounts.json` | the server's local accounts (the people who log in to the web) | `blazer-common/src/accounts.rs` |
| `BLAZER_PERMISSIONS_FILE` | `$BLAZER_HOME/permissions.json` | the permission rules; a project's `.blazer/permissions.json` is added on top of them | `blazer-common/src/permission_rules.rs` |
| `BLAZER_PROVIDERS_FILE` | `$BLAZER_HOME/providers.json` | the provider catalog the pickers write and read | `blazer-common/src/llm.rs` |
| `BLAZER_ROUTES_FILE` | `routes.json` beside the providers file | which provider serves which workload | `blazer-common/src/llm.rs` |
| `BLAZER_RESEARCH_SETTINGS_FILE` | `research-settings.json` beside the providers file | the deep-research settings the web writes | `blazer-common/src/llm.rs` |
| `BLAZER_SKILLS_SETTINGS_FILE` | `skills-settings.json` beside the providers file | the skills on/off switch the web writes | `blazer-common/src/llm.rs` |
| `BLAZER_COAUTHOR_SETTINGS_FILE` | `coauthor-settings.json` beside the providers file | the commit co-author switch the web writes | `blazer-common/src/llm.rs` |
| `BLAZER_PERSONALIZATION_FILE` | `personalization.json` in the Blazer directory | the person's own instructions, nickname and tone (`[person]` in `client.toml` is the terminal's copy) | `blazer-common/src/personalization.rs` |
| `BLAZER_CONNECTORS_FILE` | `$BLAZER_HOME/connectors.json` | which connectors are on, and where each one lives | `blazer-common/src/connectors.rs` |
| `BLAZER_CONNECTOR_CARDS_FILE` | `$BLAZER_HOME/connector-cards.json` | the connector cards Blazer reads | `blazer-mcp/src/asks.rs` |
| `BLAZER_GENERATION_FILE` | `$BLAZER_HOME/generation.json` | the nicknames and tiers of the image and video models | `blazer-common/src/generation/tiers.rs` |
| `BLAZER_GENERATION_MODELS_FILE` | `$BLAZER_HOME/generation-models.json` | the image and video models imported from a provider | `blazer-common/src/generation/catalog.rs` |
| `BLAZER_AGENTS_DIR` | `$BLAZER_HOME/agents` | where the headless host keeps its agents. Its socket is **not** here on Unix: it lives at `$XDG_RUNTIME_DIR/blazer/<hash>.sock` — short enough for the kernel's limit, hashed from the folder so every client of one host agrees — and under `$TMPDIR/blazer-<uid>/` when there is no session runtime dir. On Windows it is the pipe `\\.\pipe\blazer-agents-<user>-<hash>` | `blazer-client/src/host.rs` |
| `BLAZER_BUNDLED_SKILLS_DIR` | `/opt/blazer` | skills shipped inside a deployment, the lowest precedence of every source | `blazer-core/src/tools/skills.rs` |
| `BLAZER_CONTACTS_PATH` | `$BLAZER_HOME/contacts.json` | the contacts store | `blazer-extras/src/contacts/mod.rs` |
| `BLAZER_MAIL_STORE_PATH` | `$BLAZER_HOME/mail_store.json` | the local mailbox a mail tool reads | `blazer-extras/src/mail/mod.rs` |
| `BLAZER_STORAGE_CONFIG` | `$BLAZER_HOME/storage.json` | the storage remotes (local folder, WebDAV, rclone) | `blazer-extras/src/storage/mod.rs` |

## The terminal UI

| Variable | Default | What it does | Read in |
|---|---|---|---|
| `BLAZER_NOTIFY` | on | `off`, `0`, `no` or `false` closes every desktop notice for this process, whatever `[notify] desktop` says | `blazer-client/src/tui/desktop_notice.rs` |
| `BLAZER_LANG` | the system's language | `es` or `en`: what the terminal, its commands, the agents and the installers speak. Without it, the language chosen with `/lang`, then the system's; English when that is neither. For the server it sets the language of its own notices, Spanish when unset | `blazer-client/src/tui/i18n.rs`, `blazer-server/src/main.rs`, `install.sh`, `install.ps1` |
| `BLAZER_BROWSER` | detect | `chromium`, `firefox`, `edge` or `safari`: which installed browser the browser tools open. Without it, one browser is detected and several are a question | `blazer-core/src/tools/browser.rs` |
| `BLAZER_AUTO_JAIL` | on | `off`, `0` or `false` turns the jail of `auto` off. There is no `on`: a machine where the jail cannot start runs unjailed and says so | `blazer-core/src/tools/jail.rs` |
| `BLAZER_COAUTHOR` | on | `off`, `0`, `no` or `false` stops signing commits with the co-author line; `on` keeps it | `blazer-core/src/tools/bash.rs` |
| `BLAZER_KEYBOARD_PROTOCOL` | probe | `off` refuses the kitty keyboard flags even when the probe succeeded; `on` forces them | `blazer-client/src/tui/terminal.rs` |
| `BLAZER_BLOCK_PRIVATE_FETCH` | on | `0` (or `off`, `false`, `no`) lets the web tools reach loopback and private addresses. On, they refuse | `blazer-core/src/tools/web.rs` |

The `BLAZER_*` variables above are **not visible inside the jail**: a sandboxed
command runs with a cleared environment, rebuilt with `PATH`, `LANG`, `HOME`,
`TMPDIR`, `TMP`, `TEMP` and the six a workspace needs
(`BLAZER_WORKSPACE_ROOT`, `BLAZER_ATTACHMENTS_DIR`, `BLAZER_ARTIFACTS_DIR`,
`BLAZER_SCRATCH_DIR`, `BLAZER_LOGS_DIR`, `BLAZER_WORKSPACE_EXEC_PROFILE`).

## The headless host

`blazer agents serve` runs the agents nobody is typing at (the MCP launches them,
the swarm too). It reads its folder from `BLAZER_AGENTS_DIR` and has one setting
of its own.

| Variable | Default | What it does | Read in |
|---|---|---|---|
| `BLAZER_AGENT_PROVIDER_LIMITS` | unset (no ceiling) | per-provider ceilings for the host, as `local=1,mistral=2`. The environment wins over `[agent_limits]` in `client.toml`; a pair nobody can read is skipped rather than stopping the host. Read when the host starts, so a running one keeps the numbers it had | `blazer-client/src/host.rs` |

The host closes its folder to everybody but this user (`0700`) and leaves a
`token` in it, `0600`, before it starts listening; the file is removed when it
stops. Every order has to carry that credential — the MCP server and the TUI read
it from the same folder — and one that does not is refused with `unauthorized`
instead of being run. A host that left no credential cannot be asked for
anything: `blazer agents list` says so and stops, rather than starting agents
with nobody's permission.

On Windows there are no mode bits: the folder lives under the person's own
profile, whose ACL already leaves other users out, and the credential (still
created `600` through the same helper) is what decides who may give an order.

## Diagnostics

Each of these writes a file or a log line and nothing else; all are off unless
you set them.

| Variable | Default | What it does | Read in |
|---|---|---|---|
| `BLAZER_INPUT_TRACE` | unset | `1` writes `$BLAZER_HOME/input-trace.log` with every raw terminal event, for a key that never arrives | `blazer-client/src/tui/input_trace.rs` |
| `BLAZER_RENDER_TRACE` | unset | `1` logs the frame's section timings, for a transcript that draws slowly | `blazer-client/src/tui/run_loop.rs` |
| `BLAZER_WIRE_LOG` | unset | a file path, or `1` for `blazer-wire.jsonl` in the logs folder: every provider request and response, redacted | `blazer-common/src/wire_log.rs` |
| `BLAZER_LOGS_DIR` | the temp folder | where `BLAZER_WIRE_LOG=1` writes. It is also the logs folder Blazer hands a command it runs in a sandbox | `blazer-common/src/wire_log.rs` |
| `BLAZER_TOOL_CALL_PARSE_LOG_FULL` | unset | set to anything: a tool call whose JSON has to be repaired dumps the whole candidate into the log, not a fragment of it | `blazer-core/src/tools/parser.rs` |

## Money

| Variable | Default | What it does | Read in |
|---|---|---|---|
| `BLAZER_LEDGER` | on | `off`, `0`, `false` or `no` turns the spending ledger off, in the TUI and in the headless runs as well as in `blazer-server` | `blazer-common/src/ledger.rs` |
| `BLAZER_LEDGER_DIR` | `$BLAZER_HOME/ledger` | where the book lives, for the TUI and for the server | `blazer-common/src/ledger.rs` |
| `BLAZER_PRICE_BOOK` | `$BLAZER_HOME/prices.json` | the prices a provider published about itself, recorded by `/probe` and the periodic refresh | `blazer-common/src/price_book.rs` |
| `BLAZER_PRICE_REFRESH_HOURS` | `6` | hours between reads of each provider's price table; `0` turns the reading off | `blazer-client/src/tui/app_probe.rs` |

[`spending.md`](spending.md) is the page: what a line carries, what the marks
mean and where each price comes from.

## Calling a server

| Variable | Default | What it does | Read in |
|---|---|---|---|
| `BLAZER_SERVER_URL` | — | the address a server-side agent, the CLI or the coder uses to call back into the server. The server exports it into its own process so the agents it spawns inherit it | `blazer-core/src/tools/workspace.rs` |
| `BLAZER_API_TOKEN` | unset | the bearer a headless host or the CLI sends to a server. The TUI keeps its own token in the credential store, written at `/login`; this variable is not the server's and does not protect it | `blazer-client/src/server_agent.rs` |
| `BLAZER_INTERNAL_TOKEN` | minted per process | the server's own bearer for `/api/tools/execute`, exported by the server and never written to disk | `blazer-server/src/api_auth.rs` |
| `BLAZER_RUNNER_URL` | unset | where the sandboxed runner listens. Unset: nothing runs in a sandbox and the coder refuses the job | `blazer-server/src/runner.rs` |
| `BLAZER_RUNNER_TOKEN` | unset | the shared key the server and the runner open each other with; the runner refuses to start without it | `blazer-common/src/runner_auth.rs` |
| `BLAZER_SNIPPET_RUNNER_URL` | unset | the dedicated snippet runner. Unset, every `run.start` is answered `rejected` and the web keeps its in-browser engines | `blazer-server/src/run_snippets.rs` |
| `BLAZER_BIND_ADDRESS` | `127.0.0.1` | read by `deploy/server/docker-compose.yml` for the published port, not by the binary | `deploy/server/docker-compose.yml` |
| `BLAZER_VAPID_SUBJECT` | the project page | the `mailto:` or `https:` contact a web-push signature carries | `blazer-server/src/push.rs` |
| `BLAZER_PANDOC_BIN` | `pandoc` on `PATH` | the converter behind document export | `blazer-server/src/doc_convert/export.rs` |
| `BLAZER_OCR_FULL_URL` | `http://glmocr:5002` | the OCR service | `blazer-server/src/ocr_handlers.rs` |
| `BLAZER_OCR_TMP_DIR` | `/ocr-tmp` | where OCR pages are written before the service reads them | `blazer-server/src/ocr_handlers.rs` |
| `BLAZER_OCR_GLMOCR_URL_PREFIX` | `file:///models/blazer-ocr-tmp` | how that folder is named to the OCR service | `blazer-server/src/ocr_handlers.rs` |
| `BLAZER_OCR_FULL_TIMEOUT_SECS` | `1800` | how long one OCR job may take | `blazer-server/src/ocr_handlers.rs` |

## The runner

`blazer-runner` is the sidecar that runs commands in a sandbox for the server.
It has no configuration file: these are its settings.

| Variable | Default | What it does | Read in |
|---|---|---|---|
| `BLAZER_RUNNER_PORT` | `5100` | the port it listens on, on every interface | `blazer-runner/src/main.rs` |
| `BLAZER_RUNNER_TOKEN` | unset | the key every request must carry (same variable as above) | `blazer-common/src/runner_auth.rs` |
| `BLAZER_RUNNER_ALLOW_NO_TOKEN` | off | `1`, `true` or `yes` lets it start with no token. It logs an error, because then anything that reaches the port runs code | `blazer-runner/src/main.rs` |
| `BLAZER_WORKSPACES_DIR` | `/workspaces` | the folder the workspaces hang from | `blazer-runner/src/main.rs` |
| `BLAZER_RUNNER_EPHEMERAL_TTL_SECS` | `604800` (7 days) | how long an idle throwaway workspace is kept before it is reaped. Persistent ones are never reaped | `blazer-runner/src/main.rs` |
| `BLAZER_RUNNER_MAX_WORKSPACE_MB` | unset | also reap a throwaway workspace that grows past this many MiB | `blazer-runner/src/main.rs` |
| `BLAZER_RUNNER_EXEC_MEMORY_MB` | `6144` | memory cap for one command; `0` lifts it and leaves the container's own limit | `blazer-runner/src/exec.rs` |
| `BLAZER_RUNNER_EXEC_MAX_PROCS` | `512` | process cap for one command; `0` lifts it. A `cargo build -j4` peaks near 31, a fork bomb does not | `blazer-runner/src/exec.rs` |
| `BLAZER_RUNNER_EXEC_TIMEOUT_SECS` | `300` | a ceiling for one command. Unset, a command gets the budget it asked for and 300 s when it asks for none; set, nothing may run longer | `blazer-runner/src/exec.rs` |
| `BLAZER_RUNNER_CGROUP_ROOT` | `/sys/fs/cgroup` | where the cgroup limits are created; the runner falls back to its own delegated folder | `blazer-runner/src/cgroup.rs` |
| `BLAZER_RUNNER_TMPFS_MB` | `512` | the jail's `/tmp`; `0` lifts it | `blazer-common/src/sandbox.rs` |
| `BLAZER_RUNNER_SECCOMP` | on | `0` (or `off`, `false`, `no`) skips the seccomp filter. The snippet profile keeps it whatever this says | `blazer-common/src/sandbox.rs` |
| `BLAZER_RUNNER_OOM_WATCHDOG` | on | `0`, `off` or `false` turns the watchdog off | `blazer-runner/src/watchdog.rs` |
| `BLAZER_RUNNER_OOM_FLOOR_MB` | `512` | the kill threshold is never below this much memory, and never above half of what is free; `0` removes the floor | `blazer-runner/src/watchdog.rs` |
| `BLAZER_RUNNER_OOM_SHARE` | `16` | the victim must be using more than 1/16 of the free memory | `blazer-runner/src/watchdog.rs` |
| `BLAZER_RUNNER_OOM_POLL_SECS` | `2` | how often it looks | `blazer-runner/src/watchdog.rs` |

**The watchdog lives in the runner and nowhere else.** It is the jail's own
guard: the server's commands (`workspace_exec`, a coder job's `bash`) run
through `blazer-runner`, and the runner watches the machine's memory while they
do. A command it kills comes back to the turn as an error saying so, and that is
the whole of it — nobody is paged for it (decision of 13-12-2026, which took the
inbox line of 11-12 away). The TUI's own shell has no watchdog, because it is
not in that jail: it runs in the person's session, where the person is the one
watching, and an agent's command there is stopped by the person or by its own
timeout.

## Connectors and their tools

| Variable | Default | What it does | Read in |
|---|---|---|---|
| `BLAZER_MAIL_HUB_URL` | unset | a mail bridge over HTTP: when it is set, that is the only mail account | `blazer-extras/src/mail/mod.rs` |
| `BLAZER_MAIL_HUB_TOKEN` | unset | the bearer for that bridge; `CONTROL_API_KEY` and the `mail_hub` entry of the credential store are the fallbacks | `blazer-extras/src/mail/mod.rs` |
| `BLAZER_NAS_DIR` | unset | a local folder registered as a storage remote called `nas` | `blazer-extras/src/storage/mod.rs` |
| `BLAZER_STORAGE_DIR` | unset | the same, read when `BLAZER_NAS_DIR` is not set | `blazer-extras/src/storage/mod.rs` |
| `BLAZER_WEBDAV_URL` | unset | a WebDAV folder registered as the remote called `webdav` | `blazer-extras/src/storage/mod.rs` |
| `BLAZER_WEBDAV_USER` | unset | its user | `blazer-extras/src/storage/mod.rs` |
| `BLAZER_WEBDAV_PASSWORD` | unset | its password — the name the driver reads; `~/.davpass` is the fallback | `blazer-extras/src/storage/mod.rs` |
| `BLAZER_WEBDAV_TOKEN` | unset | a bearer instead of a password | `blazer-extras/src/storage/mod.rs` |
| `BLAZER_RCLONE_REMOTE` | unset | an rclone remote registered as the remote called `cloud` | `blazer-extras/src/storage/mod.rs` |
| `BLAZER_YTDLP_BIN` | `yt-dlp` on `PATH` | the binary YouTube transcripts and downloads use | `blazer-extras/src/youtube/mod.rs` |
| `BLAZER_FFMPEG_BIN` | `ffmpeg` on `PATH` | the binary that cuts the frames | `blazer-extras/src/youtube/mod.rs` |
| `BLAZER_SPEECH_BIN` | `speech` on `PATH`, or `$BLAZER_HOME/dictation/speech` | the speech.cpp binary the TUI's dictation listens with | `blazer-client/src/dictation/config.rs` |
| `BLAZER_PARAKEET_MODEL` | `$BLAZER_HOME/dictation/parakeet.gguf` | the Parakeet TDT 0.6B v3 GGUF | `blazer-client/src/dictation/config.rs` |
| `BLAZER_DICTATION_DEVICE` | `gpu` | `gpu`, `auto` or `cpu` for the ear | `blazer-client/src/dictation/config.rs` |
| `BLAZER_DICTATION_KEY` | `ctrl+space` | `ctrl+space` or `alt+m`: the key that turns dictation on | `blazer-client/src/dictation/config.rs` |
| `BLAZER_DICTATION_THRESHOLD` | `0.02` | where a frame counts as voice, of full scale | `blazer-client/src/dictation/config.rs` |
| `BLAZER_GITHUB_API_URL` | `https://api.github.com` | where the GitHub tools go, for an enterprise host | `blazer-extras/src/github/mod.rs` |
| `BLAZER_FIGMA_API_URL` | `https://api.figma.com/v1` | where the Figma tools go | `blazer-extras/src/figma/mod.rs` |
| `BLAZER_FIGMA_TOKEN` | unset | a Figma key, after `FIGMA_TOKEN` and `FIGMA_API_KEY` | `blazer-extras/src/figma/mod.rs` |

## Knowledge, plans and models

| Variable | Default | What it does | Read in |
|---|---|---|---|
| `BLAZER_CHATGPT_HOST_ID` | minted, kept in `$BLAZER_HOME/chatgpt_host_id` | the machine id the ChatGPT plan sign-in sends; pin it when one machine must look like another | `blazer-common/src/chatgpt_oauth.rs` |
| `BLAZER_RAG_MAX_CHUNK_TOKENS` | `1024` | the token budget of one chunk when a project is indexed; raise it only with the embedding server's batch raised too | `blazer-rag/src/engine.rs` |
| `BLAZER_RAG_EMBED_CONCURRENCY` | `2` (at most 16) | how many embedding requests are in flight at once | `blazer-rag/src/embed.rs` |

## Endpoints, for mirrors and the suite

These point a request somewhere else. A normal install leaves every one unset.

| Variable | Default | What it does | Read in |
|---|---|---|---|
| `BLAZER_FAL_PRICING_URL` | `https://api.fal.ai/v1/models/pricing` | where fal's price table is read | `blazer-common/src/generation/pricing.rs` |
| `BLAZER_FAL_ESTIMATE_URL` | `https://api.fal.ai/v1/models/pricing/estimate` | where the typical cost of a call is asked for | `blazer-common/src/generation/pricing.rs` |
| `BLAZER_FAL_OPENAPI_BASE` | `https://fal.ai` | where the schemas of an imported fal model come from | `blazer-common/src/generation/import.rs` |
| `BLAZER_FAL_QUEUE_BASE` | the fal queue | the queue an image or video job is submitted to | `blazer-core/src/tools/generate.rs` |
| `BLAZER_OPENROUTER_BASE` | the OpenRouter generation API | the same, for an image or video through OpenRouter | `blazer-core/src/tools/generate.rs` |

## Install and update

| Variable | Default | What it does | Read in |
|---|---|---|---|
| `BLAZER_VERSION` | the latest published release | the tag `install.sh` / `install.ps1` installs | `install.sh`, `install.ps1` |
| `BLAZER_INSTALL_DIR` | `~/.local/bin`, `%LOCALAPPDATA%\Programs\Blazer` on Windows | where the scripts put the binary | `install.sh`, `install.ps1` |
| `BLAZER_NO_MODIFY_PATH` | unset | with any value, `install.ps1` does not add its folder to the user's `PATH` | `install.ps1` |
| `BLAZER_REPO` | `FenixMotionSystems/blazer` | the repository the releases are read from: the installers and `blazer update` alike | `install.sh`, `install.ps1`, `blazer-client/src/update.rs` |
| `BLAZER_API_BASE` | `https://api.github.com` | the release metadata base, for a mirror | `install.sh`, `install.ps1` |
| `BLAZER_RELEASE_BASE` | `https://github.com/<repo>/releases/download` | the asset base, for a mirror | `install.sh`, `install.ps1` |
| `BLAZER_UPDATE_REPO` | unset | the name `blazer update` read on its own before it read `BLAZER_REPO`; still honoured, and `BLAZER_REPO` wins when both are set — it is not a second repository | `blazer-client/src/update.rs` |
| `BLAZER_GITHUB_TOKEN` | unset | a GitHub token for a repository the world cannot read; read by both the scripts and `blazer update`, and the last fallback of the GitHub tools (`GITHUB_TOKEN`, then `GH_TOKEN`) | `blazer-client/src/update.rs` |

## Not yours to set

These exist, are read, and belong to the process that sets them. Setting one
yourself reaches nothing useful.

| Variable | Who sets it |
|---|---|
| `BLAZER_WORKSPACE_ROOT`, `BLAZER_ATTACHMENTS_DIR`, `BLAZER_ARTIFACTS_DIR`, `BLAZER_SCRATCH_DIR`, `BLAZER_LOGS_DIR`, `BLAZER_WORKSPACE_EXEC_PROFILE`, `BLAZER_REPO_DIR` | the jail, for the command it runs |
| `BLAZER_EVENT`, `BLAZER_TOOL_NAME`, `BLAZER_TOOL_ARGS`, `BLAZER_SESSION_ID`, `BLAZER_WORKSPACE_DIR` | Blazer, for a command hook it runs. That is the contract a hook script reads, not a setting |
| `BLAZER_ATTACH_AGENT` | `blazer attach <name>`, so the TUI it opens knows which agent it is bridged to |
| `BLAZER_INTERNAL_TOKEN`, `BLAZER_SERVER_URL` | the server, for the agents it spawns |
| `BLAZER_TOAST_TAG`, `BLAZER_CONPTY_READY` | the Windows toast script and the ConPTY supershell, for their own handshakes |
| `BLAZER_SERVER_PROVIDER_ID` | nothing: it is a constant in the code (`blazer-server`), not a variable |

The suite has switches of its own (`BLAZER_TEST_*`, `BLAZER_RAG_E2E_*`,
`BLAZER_PROMPT_DUMP`, `BLAZER_MEASURE_ENDPOINT`). They are not part of this
contract and change without notice.

Nearby, and not `BLAZER_*`: `RUST_LOG` sets the log filter for both binaries,
`HOME`/`USERPROFILE` decide where `~` is, and the key of a provider is read from
the variable its entry names (`apiKeyEnv` in `providers.json`, `OPENROUTER_API_KEY`
for the built-in presets).
