---
name: customize-blazer
description: Use ONLY when editing or creating blazer's own configuration: blazer-server.toml, blazer-client.toml, providers.json, or files under ~/.blazer/. Do NOT use for the user's own application code, for projects that merely run inside blazer, or for general Rust/LLM questions.
category: builtin
---

# Customizing blazer

Authoritative reference for blazer's config schemas. Fields not listed here do
NOT exist — never invent them. When unsure, read the source structs named in
each section instead of guessing.

## First: can a tool change it?

Call `read_config` before opening any file. It answers with the closed list of
settings you may change, each one's value now, the file it lives in, and whether
a change is felt now, next turn, next session or at restart. If the setting is a
row of that list, write it with `set_config` and stop there: one key per call,
`null` removes it, the person sees a diff and says yes first, and the writer
keeps every comment and every key it does not know. `read_config` never returns
a credential and `set_config` never writes one.

Use the schemas below for everything else: a key `read_config` does not print, a
whole table or a new block (a provider, a server, an MCP entry), or a file the
surface you are in does not own. Never rewrite a file to change one setting a
tool can change.

## blazer-server.toml (server; cascade: CWD → ancestors → ~/.blazer/config.toml)

Structs: `Config` in `crates/blazer-server/src/config.rs`. The FIRST file of
the cascade is loaded whole; farther files only merge
`providers.<id>.provider_options` / `request_options` key-by-key (nearer file
wins; providers are never created from farther files).

Top-level tables: `[server]`, `[llm]`, `[backend]`, `[providers.<id>]`,
`[storage]`, `[agent]`, `[tools]`, `[agents.<name>]`.

```toml
[server]
host = "0.0.0.0"        # default
port = 8080             # default
web_dir = "web/build"   # optional; omit/empty disables static serving

[storage]
sessions_dir = "./data/sessions"
shadow_git_dir = "./data/shadow-git"
worktrees_dir = "./data/worktrees"
session_retention_days = 0   # 0 = keep forever
session_max_count = 0        # 0 = no limit
session_max_total_mb = 0     # 0 = no limit

[tools]
exa_api_key_env = "EXA_API_KEY"   # or exa_api_key = "..." (prefer the env var)
```

### `[llm]` and `[providers.<id>]` (same struct: `LlmConfig`)

`[llm]` is the default template; every `[providers.<id>]` overrides it.

```toml
[providers.local]
label = "My local GPU"          # optional UI label
provider = "llamacpp"           # see dialect table below — REQUIRED to be valid
source = "local"                # local | lan | cloud
base_url = "http://localhost:8081"
model_name = "qwen3-coder"
models = ["qwen3-coder", "glm-4.6v"]   # advertised models (UI pickers)
api_key_env = "OPENAI_API_KEY"  # or api_key = "sk-..." (env preferred)
context_size = 32768            # REQUIRED (u32)
temperature = 0.2               # REQUIRED (f32)
max_tokens = 8192               # optional; omit = no cap sent
top_p = 0.95                    # REQUIRED (f32)
stop_sequences = ["<|im_end|>"] # REQUIRED (array, may be empty)
vision_supported = false
tool_mode = "native"            # text (default) | native | auto

# Per-model maps (keyed by model id; win over the flat provider values):
model_context_sizes = { "qwen3-coder" = 131072 }
model_output_tokens = { "qwen3-coder" = 16384 }
model_reasoning_efforts = { "qwen3-coder" = "high" }   # none|low|medium|high|max|xhigh
model_tool_modes = { "glm-4.6v" = "text" }

# Raw passthrough options, lowered per provider dialect
# (blazer_common::provider_options::ConfigProviderOptionsV1):
[providers.local.provider_options]   # connection channel
apiKey = "sk-..."       # → Authorization: Bearer (openai) / x-api-key (anthropic) / api-key (azure) / x-goog-api-key (google)
baseURL = "https://..." # overrides base_url when the dialect supports it
organization = "org-..." # openai/azure only → OpenAI-Organization header
[providers.local.request_options]    # per-request channel, base layer under TUI/request params
reasoningEffort = "high"  # openai dialect → reasoning: {effort: ...}
maxTokens = 4096          # snake_cased per dialect, merged guarded into the
                          # request body: keys blazer manages (reasoning,
                          # thinking, cache_control, chat_template_kwargs,
                          # output_config, generationConfig, reasoning_effort)
                          # are ALWAYS dropped; keys the body already carries
                          # lose to the explicit value; the rest go verbatim
```

Valid `provider` values and their dialect: `"openai"`/`"openai_compat"` →
openai; `"anthropic"`/`"anthropic_compat"` → anthropic; `"azure"`, `"google"`/
`"gemini"`/`"google_vertex"`, `"bedrock"`/`"amazon_bedrock"`;
`"openrouter"`, `"groq"`, `"deepseek"`, `"xai"`, `"mistral"`, `"togetherai"`,
`"cerebras"`, `"deepinfra"`, `"opencode-go"`, `"ollama"`, `"lmstudio"`,
`"llamacpp"`, `"vllm"`, `"sglang"` → openai_compatible. Anything else passes
options through raw. `ProviderKind::from_str` only special-cases
anthropic_compat → Anthropic wire client; everything else uses the
OpenAI-compatible client.

### `[backend]` — routing

```toml
[backend]
active_provider = "local"      # key of a [providers.<id>] block
fim_provider = "local"         # optional dedicated routes:
vision_provider = "local"      #   fim / vision / oracle / ocr / title
oracle_provider = "openrouter" # oracle enables the oracle_call tool (costs money)
fim_model = "qwen3-coder"      # optional per-route model overrides
auth_namespace = "server"      # ~/.blazer/auth.json namespace
allow_outbound_api = false     # gates web_search / oracle escalation
```

### `[agent]`

```toml
[agent]
max_iterations = 1000          # REQUIRED
tool_timeout_seconds = 30      # REQUIRED
auto_approve_read_only = true  # REQUIRED
assistant_name = "Blazer"
system_prompt = "..."          # optional, appended after the prompt profile
oracle_escalation_threshold = 3
skills_enabled = true              # default true; the DEFAULT only — Ajustes > Skills
                                   # writes skills-settings.json, which wins (see below).
                                   # false = el agente no ve el índice de skills, así que
                                   # no sabe que existen
claude_code_skills_enabled = true  # default true; false isolates blazer from
                                   # ~/.claude (skills + CLAUDE.md memory, read-only)
```

`skills-settings.json` (runtime store, path from
`blazer_common::llm::writable_skills_settings_path()`, beside providers.json)
holds `{"skillsEnabled": bool}` and overrides the TOML default. Written by
`POST /api/skills/settings`; absent means "no override".

Common mistakes this skill exists to prevent:
- Forgetting a REQUIRED LlmConfig field (`context_size`, `temperature`,
  `top_p`, `stop_sequences`, `base_url`) — one missing field fails the WHOLE
  TOML and the server falls back to built-in defaults with a loud log.
- Inventing fields (`log_level`, `timeout_ms`, `retry`, `streaming`) — they
  do not exist.
- Writing `provider = "claude"` — invalid; use `"anthropic_compat"`.

## providers.json (runtime store; written by the web/TUI, wins over TOML)

Path from `blazer_common::llm::writable_providers_path()`. Shape
(`blazer-common/src/providers_store.rs`):

```json
{
  "providers": [ { "id": "openrouter", "label": "OpenRouter", "baseUrl": "https://openrouter.ai/api/v1",
                   "defaultModel": "anthropic/claude-sonnet-4", "models": [], "apiKeyEnv": "OPENROUTER_API_KEY",
                   "provider": null, "source": "cloud", "contextSize": null, "temperature": null,
                   "maxTokens": null, "topP": null, "modelReasoningEfforts": {} } ],
  "disconnected": ["provider-id-tombstone"]
}
```

Entries are `DirectProviderCatalogEntry` (camelCase JSON). `disconnected`
hides a provider declared elsewhere without editing the TOML.

## blazer-client.toml (TUI; `[connection]`, `[workspace]`, `[ui]`)

Struct: `BlazerClientToml` in `crates/blazer-client/src/tui/models.rs`.

```toml
[connection]
mode = "server"                  # direct (default) | server | offline
provider = "openrouter"          # direct mode: direct-provider catalog id
server_url = "http://localhost:8080"   # server mode
server_provider = "local"        # server mode: provider id on the server
server_model = "qwen3-coder"     # optional
base_url = "http://localhost:8081"     # direct mode endpoint
model = "qwen3-coder"            # direct mode model
api_key_env = "OPENROUTER_API_KEY"
api_format = "openai"            # openai (default) | anthropic
reasoning_effort = "high"        # flat override, direct mode
model_context_sizes = { "qwen3-coder" = 131072 }
model_output_tokens = { "qwen3-coder" = 16384 }

[ui]
lang = "es"
theme = "nord"
skills_enabled = true               # default true; false = el agente NO ve el índice de
                                    # skills (ni sabe que existen). Se cambia con /skills on|off
claude_code_skills_enabled = true   # default true; same ~/.claude isolation as the server flag

[ui.bar]
spend = true      # false takes the money out of the top bar
branch = false    # true paints the branch and its distance on the status bar

[notify]
desktop = true    # false silences the desktop notices; BLAZER_NOTIFY=off for one run

[recap]
enabled = false   # true = a card when a session closed in another run is opened
provider = "..."  # optional; absent = the session's own
model = "..."     # optional; absent = the session's own

[person]
instructions = "Always answer in Spanish. Use metric units."
nickname = "Javi"
occupation = "..."
about = "..."

[person.tone]
warmth = "default"      # less | default | more
enthusiasm = "default"
emoji = "default"
structure = "default"

# One task's model. mode = direct | server; task = title, web_filter, vision,
# recap, review, compaction, decision, default, voice.
[workloads.server.title]
provider = "local"
model = "qwen3-4b"
```

The keys of the tables from `[ui]` down are rows of `read_config`
(`recap.model`, `person.tone.warmth`, `workloads.server.title.provider`), so
`set_config` is the way to change one: it asks, and it keeps the comments this
block has. `[recap]` is felt the next time a session is opened; `[person]` and
`[workloads]` from the next turn. Editing the file still works, and it is what
to do when the key is a table rather than a value.
