# Providers

A provider is one endpoint Blazer can talk to: a local `llama.cpp`, an Ollama or
LM Studio server, or a cloud API. This page says where a provider is declared,
which fields are required, and where its key comes from. The wire formats an
endpoint can speak have a page of their own:
[`architecture/llm-wire-formats.md`](architecture/llm-wire-formats.md).

## Two places a provider can be declared

**On the server**, in `blazer-server.toml`:

```toml
[backend]
active_provider = "local"

[providers.local]
provider = "llamacpp"
source = "lan"
base_url = "http://model-box:8081"
model_name = "qwen-coder-32b"
models = ["qwen-coder-32b", "qwen-coder-14b"]
context_size = 32768
```

The same list can be edited from the web (Settings → Providers). Those edits go
to a writable `providers.json` — `$BLAZER_PROVIDERS_FILE` if it is set, otherwise
`~/.blazer/providers.json` — because the TOML is meant to be mounted read-only.
The server re-reads that file when it changes, so a provider added or edited from
the web applies without a restart, and it is still there after one.

**In the TUI's direct mode**, from a provider catalog, in this order: the file
`BLAZER_PROVIDERS_FILE` names, `~/.blazer/providers.json`, and — walking up from
the folder you start in — `.blazer/providers.json` and `blazer-providers.json`.
`[connection] provider` in `blazer-client.toml` picks the entry.
`examples/blazer-providers.example.json` is the shape to copy.

## The required fields, and the trap

A `[providers.<id>]` block **must** carry `base_url` and `context_size`. Every
other field has a default: `provider` falls back to `openai_compat`, `source` to
`local`, and `temperature`, `max_tokens`, `top_p` and `stop_sequences` are
optional on purpose — absent, the request omits them and the endpoint applies
its own value. `vision_supported = true` is what makes an image reach the model.

The trap is that parsing is **all or nothing**. `context_size` missing from one
block fails the whole TOML, not that one provider: the server logs
`CONFIG PARSE FAILED` with the reason and starts on its built-in defaults, so
every provider, model, route and OCR setting in that file is silently not in
effect. If a server answers with a model you did not configure, read the start of
its log before anything else.

Accepted `provider` values are `llamacpp`, `openai_compat`, `lmstudio`, `ollama`,
`vllm` and `sglang`; `source` is `local`, `lan` or `cloud`, and it sets how long
a stream waits for its first byte and between chunks. Left out, it is inferred
from the address.

## Where the key comes from

In this order, and the first one that answers wins:

1. `api_key`, written in the file — convenient and the one not to use;
2. `api_key_env`, the **name** of the environment variable that holds it;
3. the credential store, in the surface's namespace and then `shared`.

The store is `~/.blazer/auth.json` (`$BLAZER_AUTH_FILE` moves it), the TUI looks
in `tui` and the server in `server`, and a key under `shared` serves both. See
[`ops/AUTH.md`](ops/AUTH.md).

A key written in `providers.json` is not written back to the TOML, and a key the
store holds is never printed: what a screen shows is the name, not the value.

## One active provider, and the routes around it

`[backend] active_provider` is the one the agent uses. Workloads that deserve
their own endpoint name it, and fall back when they do not:

| Key | Workload | Falls back to |
|---|---|---|
| `fim_provider` | fill-in-the-middle | the active provider |
| `vision_provider` | images and PDF pages | the FIM provider, then the active one |
| `ocr_provider` | `POST /api/ocr` | the vision provider, then the active one |
| `title_provider` | session titles | the active provider |
| `web_filter_provider` | the web-search filter pass | the active provider |
| `decision_provider_id` | the `auto`-mode reviewer | nothing: unset means no reviewer |
| `designer_provider` | the web's agent builder | the local model behind the builder |

Per-model overrides exist for the cases a provider is not uniform: context
window, output tokens, vision, reasoning support and sampling, keyed by model id
(`model_context_sizes`, `model_output_tokens`, `model_vision_support`,
`model_reasoning_efforts`, `model_temperatures`, `model_top_p`,
`model_stop_sequences`). They win over the provider-wide value.

The web can also set a route per workload, with `POST /api/backend/routes`; that
is stored in `routes.json`, beside `providers.json`, and wins over the TOML
defaults on the next start.

## Checking what the server resolved

`GET /api/capabilities` answers with the model chosen per workload
(`agentModel`, `fimModel`, `visionModel`, `ocrModel`, `titleModel`) and the
candidate models with their metadata. In the TUI, `/models` shows the same pairs
and `/status` the active one. If the answer names a model you did not write,
read the log for `CONFIG PARSE FAILED` first.
