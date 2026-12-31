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
model_name = "model-name"
models = ["model-name", "model-name-small"]
context_size = 32768
```

The same list can be edited from the web (Settings → Providers). Those edits go
to a writable `providers.json` — `$BLAZER_PROVIDERS_FILE` if it is set, otherwise
`~/.blazer/providers.json` — because the TOML is meant to be mounted read-only.
The server re-reads that file when it changes, so a provider added or edited from
the web applies without a restart, and it is still there after one. What the
provider last said about its own models (its `/v1/models`: audio, vision,
windows) is kept across that re-read while its address stays the same.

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

For an endpoint of your own (`local` or `lan`) the window is what the server says
it runs with (llama.cpp's `n_ctx`), or your `context_size` when it does not say.
What the model could hold on other hardware is never used there.

**What a model server serves is not what this file lists.** `models` survives the
server it describes: restart `llama-server` with another `-m` and the old name
stays in `providers.json` until somebody removes it. So for a `llamacpp`
endpoint the server asks its `/v1/models` (once a minute) and the answer travels
as `servedModels` in the backend state. The web's model picker leaves a model
that answer does not name out of the list — it is still there under *show all*,
badged — and warns when the saved active model is one of them, on the chip and in
the picker. Nothing answered means nothing is claimed: absent is not an empty
list, and a server that has not started yet keeps its catalogue on screen.

**A cloud provider's refresh replaces the list, but what you wrote by hand
stays.** «Refrescar» asks the provider's own `/models` and that answer is the
list: what the provider stopped publishing goes. An id you typed in the
custom-model field is remembered (`manualModels` in `providers.json`) and
survives the refresh even the day the provider stops publishing it — you said
the id was yours. Deleting the model forgets it with the id, so a deleted model
never comes back.

## Switching a provider off

A provider can be **switched off without being deleted**: the key, the models and
every per-model setting stay exactly where they are, and nothing uses it. The
case it exists for is a subscription that lapsed — a conversation that went on
choosing the provider failed with the service's own 403, which says nothing
about what to do next.

```toml
[providers.cloud]
provider = "openai_compat"
source = "cloud"
base_url = "https://api.example.com/v1"
model_name = "model-name"
models = ["model-name"]
enabled = false          # off; the key and the models stay
```

The same field in `providers.json` is `"enabled": false`. **Absent means on**, so
a file written before this existed is a file of active providers, and switching a
provider back on removes the field instead of writing `true`.

While it is off:

- it is not offered anywhere it could be chosen: no provider picker or model
  picker, in the web or in the terminal, and not in the catalogue a child agent
  reads;
- it cannot be the active provider and no route may name it. A route that named
  it — `vision_provider`, `title_provider`, `ocr_provider`, `fim_provider`,
  `designer_provider`, the web filter — falls back to the next valid one exactly
  as it does for a provider that no longer exists, says so in the log, and the
  backend state carries the pair in `disabledRoutes` so a surface can say it too;
- it is not retried: nothing resolves to it, so nothing backs off against it;
- its models are in no model list the server answers with.

What it does **not** do is silently move a conversation that had it chosen. A
session that kept it fails on its next send with the sentence that names the way
back — «Proveedor desactivado: actívalo en Ajustes → Proveedores o elige otro» /
*Provider disabled: turn it on in Settings → Providers or choose another* —
rather than with the endpoint's error.

Where it is flipped: **Ajustes → Proveedores** in the web (one switch per row),
the provider management screen of the terminal, or `set_config` on
`providers.<id>.enabled` if you let the agent do it. Deleting a provider is a
different operation: it removes the entry and its tombstone (`disconnected`) and
the key goes with it.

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
`model_stop_sequences`). They win over the provider-wide value. Sampling has a
block of its own — [`modelSampling`](#per-model-sampling-modelsampling) — because
one model can want different numbers while thinking and while answering.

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
| A swarm sub-agent's turn | one of `agentSlots`, like a conversation: it has a history of its own and is resumed | yes |
| A compaction of a conversation | the slot that conversation holds | as long as the conversation |
| A third conversation, every main slot working | the main slot idle longest — the conversation leaving it is saved to disk first when `slotCacheToDisk` is on — or none, and it waits | the one that leaves keeps that slot as its anchor, and comes back to it |
| A title, a recap, the web filter, an image analysis, a goal check, a skill reflection, an oracle call | `auxSlot` | no |

**The main slots are Blazer's; the aux one is for loose work.** A conversation
never runs in `auxSlot`, and neither does a sub-agent's turn: that slot is the
small one (100k beside 450k in the box this was written for) and a conversation
does not fit in it, so sending one there threw its cache away on the way in and
again on the way out. Everything else follows from that: when every main slot is
working the conversation waits — in server mode the TUI's composer footer says
that turn is *queued for the local model*, and the web's Settings → *llama-server
slots* shows which sessions are waiting — and when one is held but idle, the
conversation that has been idle longest gives it up. Its KV cache is saved to
disk first only when `slotCacheToDisk` is on (the ceiling is `slotCacheMaxGb`,
10 GB by default, and the save costs ~3.5 s against ~61 s of re-reading);
without it that conversation simply re-reads on return. The ceiling is counted by
bytes from the size llama-server reports when it saves, and by caches kept —
three per main slot — for a save that reports none. llama-server cannot delete a
file, so a cache dropped to meet the ceiling is written over by a later save: the
files are numbered (`blazer-…-memory-0.bin`, `-1.bin`…), the same names are used
again after a restart, and the folder can hold a little more than the ceiling.
Versions before 24-12-2026 named each file after its session and never reused
one; those can be deleted by hand, and the conversations are not in them: one
whose file is missing is simply read again. A provider that declares
no main slots keeps the behaviour it had: `auxSlot` is all there is.

With `slotCacheToDisk` on, Blazer also keeps **the instructions new chats start
with, already read**. When a second chat begins with the same system prompt and
tools, its slot is saved after the first answer, and the next new chat loads that
file instead of reading them again (18,000 tokens: 2.8 s to load against 41 s to
read). Only prompts over about 4,000 tokens count, a chat that starts with a long
document or an attachment never writes the file, and Blazer never keeps more than
four files per provider (`blazer-…-opening-0.bin` to `-3.bin`, about 0.5 GB each,
on top of `slotCacheMaxGb`). After Blazer restarts it starts over, writing the
same four names.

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

## What the endpoint says its models take

A gateway's `/models` answer says more than the ids: the window, what each model
accepts (`architecture.input_modalities` — `text`, `image`, `audio`, `video`) and
what it can do (`supported_parameters` — `tools`, `reasoning`). OpenRouter is the
one that says all of it; the rest say the ids and little else.

Mistral's own `/v1/models` speaks a different vocabulary, and it is read too:
`capabilities.function_calling` marks a model as tool-calling, `capabilities.vision`
as taking `text` and `image`, `capabilities.reasoning` as reasoning, and
`max_context_length` as its window. OpenRouter's words win when both are present,
and a `capabilities` that is not an object of booleans (llama.cpp sends a list of
words) declares nothing and never breaks the list.

Both surfaces read that answer and keep it:

- the **server** writes it into the provider's live configuration when it
  refreshes the list — at start-up and from Settings → Providers;
- the **TUI**, in **direct mode**, writes it into `client.toml` under
  `[connection]`, beside the context windows it already kept:
  `model_input_modalities`, `model_tool_call` and `model_reasoning_support`, per
  model id. It lands the first time the TUI arrives at the provider
  (`/provider <id>`), when `/model` opens its list, and when `/provider models`
  runs. From then on a start does not have to ask again, and it is a file a
  person can read and edit.

Why it matters: a model released after the baked catalogue was built is described
by nobody, so `read_file` on a `.mp4` used to reach it as «the current model does
not accept video, file ignored» — a note, and the file dropped. With the
endpoint's own word the video travels as a `video_url` part, and the picker paints
`Visión · Audio · Vídeo · Herramientas · Razonamiento` on its row.

**What wins**, first that answers — the same order in both surfaces
(`blazer_common::llm::declared_input_modalities`):

1. the catalogue's per-model entry, which is where your own `providers.json`
   lands: a value you wrote by hand is a decision, and it wins;
2. what the endpoint declared on its last `/models`;
3. the provider-wide `input_modalities` of the entry.

A model nobody describes shows no capability words at all rather than claiming
«no». A very long row is clipped by the width of the terminal, as every row here
is; the words come last.

## Per-model sampling (`modelSampling`)

Every sampling knob can be set for one model, in the provider entry that serves
it. This is the layer for a local model whose own numbers differ from the ones
Blazer was built with: llama.cpp, vLLM, LM Studio and Ollama take all of them, so
a local endpoint is fully configurable without touching the code.

```jsonc
// providers.json — the TUI's and the server's alike
{
  "id": "local",
  "baseUrl": "http://model-box:8081",
  "provider": "llamacpp",
  "defaultModel": "model-name",
  "contextSize": 262144,
  "modelSampling": {
    "model-name": {
      // While the model thinks.
      "thinking": { "temperature": 1.0, "top_p": 0.95, "top_k": 20, "min_p": 0.05 },
      // When it answers without thinking.
      "plain":    { "temperature": 0.7, "top_p": 0.8, "top_k": 20, "min_p": 0.05, "presence_penalty": 1.5 }
    }
  }
}
```

```toml
# the same block in blazer-server.toml, where keys are snake_case
[providers.local.model_sampling."model-name"]
temperature = 0.9
top_p = 0.95
top_k = 20
min_p = 0.05
frequency_penalty = 0.3
```

The seven knobs are `temperature`, `top_p`, `top_k`, `min_p`,
`presence_penalty`, `frequency_penalty` and `repeat_penalty`. All of them are
optional and all of them accept the camelCase spelling too (`topP`, `minP`, …).

- **A block that does not split by mode applies to both.** The knobs written at
  the top of a model's block are the value both modes start from; `thinking` and
  `plain` override them one by one. A model that samples the same way whether or
  not it thinks needs no `thinking`/`plain` at all.
- **A layer that says nothing does not vote.** Each of the seven is resolved on
  its own, so a block that sets only `temperature` leaves `top_p` and the rest to
  the layers below.
- `modelTemperatures` and `modelTopP` are read as the same layer, so a file
  written before this block existed keeps its values. An explicit `modelSampling`
  value wins over them.
- An unknown key inside a block is ignored with a line in the log; it never costs
  the rest of the block, and it never costs the file.

### The order that decides, field by field

First that answers:

1. **the request** — `/model`, the TUI's generation settings and an agent
   profile's `[generation]`, which the loop folds into the request before the
   call;
2. **`modelSampling`** for this model and this mode, with
   `modelTemperatures`/`modelTopP` included;
3. **the family card** — the built-in recommendation for a family whose numbers
   Blazer knows (`reasoning.rs`; a few families ship today);
4. **the provider-wide value** — `temperature`, `top_p` on the entry;
5. **the family table** — `family_sampling_defaults`, the OpenAI-compatible
   defaults per family;
6. **nothing** — the key is left out of the request and the endpoint applies its
   own default.

### What each endpoint takes

A value an endpoint would refuse is not sent, and the log says so once per
endpoint and field. Nothing is guessed from the model's name except where a
model's own API documents the split:

| Endpoint | Sent | Left out |
|---|---|---|
| a local or LAN address (llama.cpp, vLLM, SGLang, LM Studio, Ollama) | all seven | — |
| Anthropic's Messages API | `temperature`, `top_p`, `top_k` | `min_p`, both penalties, `repeat_penalty`; and nothing at all while the turn thinks (extended thinking pins temperature to 1) |
| OpenAI Chat Completions (`api.openai.com`, Azure) | `temperature`, `top_p`, `presence_penalty`, `frequency_penalty` | `top_k`, `min_p`, `repeat_penalty`; and nothing at all for a reasoning model |
| OpenAI Responses (`/v1/responses`) | `temperature`, `top_p`, for a model that does not reason | everything else, and nothing at all on the ChatGPT plan |
| DeepSeek, Mistral | `temperature`, `top_p`, both penalties | `top_k`, `min_p`, `repeat_penalty` |
| OpenRouter | `top_k`, `min_p` and the rest, forwarded upstream | `repeat_penalty` (their name for it is `repetition_penalty`) |
| any other host | the six Blazer has always sent it | `repeat_penalty` |

`frequency_penalty` and `repeat_penalty` are not the same knob: the first is
OpenAI's and every compatible host reads it, the second is llama.cpp's own and
only a local runtime does.

### Editing it without compiling

Both surfaces re-read `providers.json` on their own: the server stats the file
before resolving a provider, and the TUI rebuilds its provider catalogue when one
of its files changes. An edit to `modelSampling` applies to the next turn, with
no restart and no rebuild. `blazer-server.toml` is read at startup, so a change
there needs a restart.

## Model variants (`modelVariants`)

A **variant** is a model with a name of its own that points at a real one and
adds fields to that model's requests. It exists for the case a llama.cpp makes
easy and Blazer could not say: one endpoint, one weight, one LoRA loaded beside
it and switched **off** until a request asks for it. Two provider entries would
have meant two endpoints; a variant is one entry with two models in it.

```jsonc
// providers.json — the TUI's and the server's alike
{
  "id": "local",
  "baseUrl": "http://model-box:8081",
  "provider": "llamacpp",
  "defaultModel": "model-name",
  "models": ["model-name"],
  "agentSlots": [0, 1],
  "auxSlot": 2,
  "modelVariants": {
    "model-name+lora": {
      "model": "model-name",             // the id that reaches the endpoint
      "label": "Model + LoRA",           // what the selectors show
      "body": { "lora": [{ "id": 0, "scale": 1.0 }] },
      // Optional: only the knobs this weight answers differently.
      "modelSampling": { "plain": { "temperature": 0.6 } }
    },
    "model-name+ear": {
      "model": "model-name",
      "label": "Model + ear",
      // Optional: system text appended to every request of this variant.
      "prompt": "You receive audio attachments. Transcribe what you hear and answer."
    }
  }
}
```

```toml
# the same block in blazer-server.toml, where keys are snake_case — and the
# variant's own name has to be quoted, because `+` is not a bare-key character
[providers.local.model_variants."model-name+lora"]
model = "model-name"
label = "Model + LoRA"

[providers.local.model_variants."model-name+lora".body]
lora = [{ id = 0, scale = 1.0 }]

[providers.local.model_variants."model-name+ear"]
model = "model-name"
label = "Model + ear"
prompt = "You receive audio attachments. Transcribe what you hear and answer."
```

What a variant is and is not:

- **It is a model of the provider.** It appears in `/model`, in the web's model
  picker, in `/models` and in `list_models` beside the model it points at, and
  `blazer run --model model-name+lora` runs it. A llama-server serves one id,
  so in direct mode the picker adds what the endpoint's entry declares to the
  live list.
- **It inherits everything else** from the model it names: the context window,
  the output cap, the reasoning ladder, the price, tool calling, vision and the
  declared input modalities — audio included. Only what the block itself says
  wins — the `label`, the `modelSampling` knobs it names (the ones it leaves out
  keep coming from the model), and the `prompt` below.
- **`prompt` is system text only this variant adds.** When the variant carries
  one, it is appended to the end of the request's system prompt, behind a blank
  line, in every wire format (Chat Completions, Anthropic and Responses). It is
  added while the request is built — never stored in the session history — so it
  appears once per request, including tool rounds and relayed calls, and
  switching to the plain model removes it from the next request. That is the
  case of a model that already hears picked under another name: nothing about
  the weights changes, only the sentence that tells it it hears. A variant
  without `prompt`, or with only whitespace, sends the identical request.
- **The request carries the real id.** `model` in the body is
  `model-name`; what the selector offered never reaches the endpoint. The
  `body` is merged into the request, and it loses to anything Blazer writes
  itself.
- **`body` may not name a key Blazer manages** — `reasoning`,
  `reasoning_effort`, `thinking`, `output_config`, `generationConfig`,
  `cache_control`, `chat_template_kwargs`, `temperature`, `stream_options`, and
  `model` (that is what the block's own `model` is for). A file that tries is an
  error **at load**, naming the provider, the variant and the key: a block
  nobody will honour is a typo, not an instruction. Anything else in a `body` is
  sent as written, whether or not the endpoint understands it — that is the
  author's business, not something to guess at.
- **One variant points at a model, never at another variant**, and the model has
  to be one the provider lists. Both are load errors too.
- **The web edits them** in **Settings → Providers → Model presets**: the name,
  the text, and the LoRAs, picked from the ones the llama-server says it has
  loaded (`GET /lora-adapters`). What the form does not show — `modelSampling`,
  any other field of `body` — is kept as written. A preset keeps its id and its
  model for life, because conversations name it. A model that has presets cannot
  be removed until they are, and the provider's active model cannot be one that
  is being removed. Elsewhere the block is written by hand or by the
  configurator agent.
- **What a preset can do may differ from its model.** Its own entry in
  `modelOverrides` (**Settings → Routing → Model data**) is a change over the
  model's: with `audio` off on the model and on in the preset, only the preset
  offers the microphone.

### Slots, and what switching models costs

A llama-server keeps one KV cache per slot, and serving a request with a
different adapter than the slot's last one throws that cache away. So a variant
asks for a slot of its own, in this order:

1. the slot it already has, if it came back;
2. a main slot (`agentSlots`) that nobody holds and nobody is using — nobody is
   displaced for it;
3. the slot the conversation itself holds, **sharing** it: nobody is displaced,
   and the switch costs that slot its cache, which is re-read on the next turn;
4. what a conversation does anyway: the least recently used main slot, or the
   queue.

With two main slots and one conversation, `model-name` and
`model-name+lora` therefore keep two caches: comparing the two weights back
and forth costs nothing. With one main slot the variant shares the
conversation's and each switch re-reads the context — declaring `agentSlots =
[0, 1]` is what buys the comparison. The saved cache on disk
(`slotCacheToDisk`) is per conversation **and** per model, so the two never
overwrite each other.

### Editing it without compiling

Both surfaces re-read `providers.json` on their own: the server stats the file
before resolving a provider, and the TUI rebuilds its provider catalogue when one
of its files changes. An edit to `modelSampling` or `modelVariants` applies to
the next turn, with no restart and no rebuild. `blazer-server.toml` is read at
startup, so a change there needs a restart — and a variant block that breaks a
rule fails that startup with the key in the message.

## Checking what the server resolved

`GET /api/capabilities` answers with the model chosen per workload
(`agentModel`, `fimModel`, `visionModel`, `ocrModel`, `titleModel`) and the
candidate models with their metadata. In the TUI, `/models` shows the same pairs
and `/status` the active one. If the answer names a model you did not write,
read the log for `CONFIG PARSE FAILED` first.
