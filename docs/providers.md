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

**What a model server serves is not what this file lists.** `models` survives the
server it describes: restart `llama-server` with another `-m` and the old name
stays in `providers.json` until somebody removes it. So for a `llamacpp`
endpoint the server asks its `/v1/models` (once a minute) and the answer travels
as `servedModels` in the backend state. The web's model picker leaves a model
that answer does not name out of the list — it is still there under *show all*,
badged — and warns when the saved active model is one of them, on the chip and in
the picker. Nothing answered means nothing is claimed: absent is not an empty
list, and a server that has not started yet keeps its catalogue on screen.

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

## llama-server slots (`agentSlots`, `auxSlot`)

A `llama.cpp` endpoint can serve several requests at once — `-np N`, one *slot*
each — and it hands every request that does not name a slot to the one used
least recently. That is not the cheapest choice: a title or a second
conversation lands in the slot holding the first one's KV cache and throws it
away (a 100k re-read is minutes), and when the slots have different sizes,
`split_equal()` only batches two *contiguous* slots of the same size, so a
request in the wrong one also slows everybody down (measured 06-12: 78.2 → 46.9
tok/s of decode with two conversations open on a three-slot box).

Naming the slots fixes both. Declare them on the provider that serves the
endpoint:

```jsonc
// providers.json — the TUI's and the server's alike
{
  "id": "local",
  "baseUrl": "http://model-box:8081",
  "provider": "llamacpp",
  "agentSlots": [0, 1],        // the slots conversations keep
  "auxSlot": 2                 // everything that is not a conversation
}
```

```toml
# the same provider in blazer-server.toml, where keys are snake_case
[providers.local]
agent_slots = [0, 1]
aux_slot = 2
```

Without either key nothing is pinned and every request is what it was before:
no `id_slot` in the body, llama.cpp chooses.

With them, each request carries `id_slot` and what it carries depends on what
the request is for:

| Request | Slot | Keeps it? |
|---|---|---|
| A turn of a conversation you are in | one of `agentSlots`, the one idle longest | yes, while the conversation lives |
| A third conversation, both main slots working | `auxSlot` | no: it moves back to a main slot the moment one is free |
| A swarm sub-agent's turn | `auxSlot` | no |
| A title, a recap, a compaction, the web filter, an image analysis, a goal check, a skill reflection, an oracle call | `auxSlot` | no |

A request that takes a main slot saves the KV cache of the conversation it
displaces only when `slotCacheToDisk` is on (the ceiling is `slotCacheMaxGb`,
10 GB by default); otherwise that conversation re-reads on return. With no
`auxSlot` declared there is nowhere else to go, so a third conversation waits
for a main slot instead — in server mode the TUI's composer footer says that
turn is *queued for the local model*, and the web's Settings → *llama-server
slots* shows which sessions are waiting.

If the endpoint refuses the `id_slot` — a slot number the server does not have —
Blazer retries that one request without it, warns in the log, and stops pinning
slots for that provider until the process restarts: a wrong number costs a
request, never a turn. `Settings → Providers → llama-server slots` (web) writes
these fields, asks the endpoint how many slots it really has, and shows who holds
each one.

## Tool calling: native or text

Blazer can ask a model for a tool call in two ways, and the difference is not
cosmetic:

- **native** — the tools travel in the request's own field (`tools` in Chat
  Completions, `tool_use` in Anthropic's, the function block in Responses) and the
  model answers with a call of its own. This is what a model trained for tool
  calling expects.
- **text** — the tools are described in the prompt and the model is asked to
  write a `<tool_call>` block. It is the way to reach a model whose endpoint has
  no native channel, and it is a convention the model may simply ignore.

**The order that decides**, first that answers:

1. `[connection] tool_mode` in `client.toml`, when you forced it
   (`native`, `text`, or `auto` to hand the decision back);
2. the catalogue's word for the model — its per-model entry, then the `toolCall`
   flag models.dev publishes;
3. the API format, when the provider is not in the catalogue at all: Responses
   speaks native, the rest default to text.

`/toolmode` (`/tm`) prints the mode in force **and why** — a manual setting, the
catalogue, or the API format — and `/toolmode native|text|auto` changes it for
the session's model. In server mode the setting is stored per model on the
server and takes effect on the next turn.

**Forcing text on a model the catalogue says advertises native tool calling
prints a warning**, and it is not a nag: in text mode that model will not call a
tool. It answers in prose and the turn ends. Measured against two models with
native tool calling served by the same API: in text mode, no prompt — longer,
with examples, with the instruction repeated — produced a usable `<tool_call>`.
`/toolmode native` gives the model its tools back. If a tool is never used while
the prompt clearly asks for one, read `/toolmode` before rewriting the prompt.

## Checking what the server resolved

`GET /api/capabilities` answers with the model chosen per workload
(`agentModel`, `fimModel`, `visionModel`, `ocrModel`, `titleModel`) and the
candidate models with their metadata. In the TUI, `/models` shows the same pairs
and `/status` the active one. If the answer names a model you did not write,
read the log for `CONFIG PARSE FAILED` first.
