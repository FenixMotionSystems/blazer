# LLM wire formats in Blazer

**Status:** implemented 2026-08-01

Blazer speaks **three wire formats**. They are not variants of one: the name
picks the client, in `ProviderKind::from_str`, and each has one.

| Format | `provider` in the config | Client | Endpoint |
|---|---|---|---|
| OpenAI Chat Completions | (the default) | `OpenAiCompatClient` | `{base}/chat/completions` |
| Anthropic Messages | `anthropic`, `anthropic_compat` | `AnthropicCompatClient` | `{base}/v1/messages` |
| OpenAI Responses | `responses`, `openai_responses`, `codex` | `OpenAiResponsesClient` | `{base}/responses` |

## Why three, and not one

Chat Completions **is not deprecated**. OpenAI recommends Responses for new
projects, but what is actually dying is the Assistants API (2026-08-26). And
Chat Completions is the only format every local runtime speaks: llama.cpp, vLLM,
SGLang and any OpenAI-compatible relay.

Anthropic Messages goes against what is usually assumed: **llama.cpp implemented
it in January 2026** (PR #17570) precisely so that Claude Code and compatible
clients work against local models. SGLang has it too, with known bugs (it
swallows the reasoning blocks; it emits `text_delta` over an open `tool_use` and
breaks the SDK).

Responses is required for GPT-5 and for reaching models through a ChatGPT
subscription. vLLM supports it; **llama.cpp does not** (issue #19138 is open).

The conclusion: none of the three covers the other two.

## What actually differs

### Turns and the system prompt

- **Chat Completions**: everything in `messages`, the system prompt as one more
  message.
- **Anthropic**: `messages` plus `system` as a field of its own.
- **Responses**: `input` for the turns, `instructions` for the system prompt.
  Assistant turns use `output_text` and the rest `input_text`; sending the wrong
  type for the role is an error.

### The end of a turn

- **Chat Completions**: inferred from `[DONE]` plus a `finish_reason`.
- **Responses**: an explicit terminal event. `response.completed` carries the
  `usage`, and `response.incomplete` **says why** in `incomplete_details.reason`.
  It is the only one of the three that tells "it finished" from "it was cut, and
  here is the reason".

### Reasoning

This is the most important pattern, and it is the same in all three providers:

> **If you do not ask for the summary explicitly, reasoning is billed and not
> returned.**

- **Anthropic**: `thinking: {type: "adaptive", display: "summarized"}`. The
  `display` is opt-in and omitted by default in the 5 family, so without it the
  blocks arrive empty. The raw chain of thought is never returned.
- **OpenAI Responses**: `reasoning: {effort, summary: "auto"}`. Without
  `summary`, the same.
- **Google Gemini**: `thinkingConfig: {includeThoughts: true, ...}`. Without
  `includeThoughts`, the same.

Three independent providers, the same hostile default. Blazer asks for it always
(`crates/blazer-common/src/reasoning.rs`).

### Effort levels

An abstract level (`none|minimal|low|medium|high|xhigh|max`) is translated per
provider. The details that bite:

- **Anthropic**: `budget_tokens` is deprecated since 4.6 and **returns 400 from
  4.7 on**. Adaptive models carry the level in `output_config.effort`, which is
  a field *separate* from `thinking` — `adaptive` decides **whether** to think,
  the effort says **how much**. Turning it off has to be explicit
  (`{type: "disabled"}`), because omitting `thinking` runs adaptive; and
  `disabled` is only accepted with effort `high` or lower. Fable 5 always thinks
  and refuses the explicit form.
- **OpenAI**: `xhigh` exists since GPT-5.2; 5.1 replaced `minimal` with `none`.
  DeepSeek-v4 returns **400** for a literal `"none"`, so "turn it off" is
  implemented by **omitting** the field.
- **Gemini**: Gemini 3 uses `thinkingLevel` (names), earlier ones
  `thinkingBudget` (tokens). The levels vary per variant: flash reaches
  `minimal`, pro starts at `low`, pro-image only takes `high`.
- **Local llama.cpp**: on/off through `chat_template_kwargs.enable_thinking` and,
  when the template supports it, a ladder of its own in
  `chat_template_kwargs.reasoning_effort` — the one `/props` announces, or the
  one on the model's card when Blazer knows it (Qwen4: `off`, `low`, `high`,
  `xhigh`, no `medium`). See `docs/local-model-reasoning.md`.
- **MiniMax m2.x**: it is *thinking-only*. It exposes no control at all.

The levels offered in the interface come from `valid_efforts_with_caps`, which
**asks the endpoint before the hand-written table**: a llama.cpp server answers
on `/props` whether its template has the toggle.

### Prompt cache

- **Anthropic**: explicit. `cache_control: {type: "ephemeral"}` on blocks, at
  most 4 points, and it caches by exact prefix in render order (tools → system →
  messages). Blazer sets 2 points (end of tools, end of system) and leaves 2
  free. Reading from the cache costs ~1/10; **writing costs more than reading
  fresh**, so a cache nobody reads is a net loss. That is why
  `cache_read_input_tokens` and `cache_creation_input_tokens` are reported, and
  they come apart from `input_tokens`.
- **OpenAI**: automatic, by prefix. **It is independent of `store`** — it keeps
  encrypted KV tensors on the GPU for 24 h, with no raw text, which is why it is
  compatible with zero retention.

### Conversation state

Responses keeps the conversation on the server by default (`store: true`, 30
days of retention) so that turns can be chained with `previous_response_id`.
**Blazer sends `store: false`**: the transcript is already ours, and turning both
on would split the source of truth. It does not affect the cache.

## Authentication

- **API key** in all three, in a header.
- **ChatGPT (subscription)**, **experimental and pending OpenAI's permission**:
  the code stays, but it is neither announced as available nor presented as a
  supported path until OpenAI gives permission. It is OAuth 2.0 + PKCE, adapted
  from `codex-rs/login` (Apache-2.0). The callback is
  `http://localhost:1455/auth/callback` — the port is fixed because the issuer's
  allow-list only accepts that one. For hosts with no browser there is
  device-code, which **is not RFC 8628**: it uses its own endpoints
  (`/deviceauth/usercode`, `/deviceauth/token`) and says "not approved yet" with
  **403/404** instead of an `authorization_pending` body. An implementation of
  the standard would abort the login on the first poll.
- **Anthropic**: API key only. Subscription login is not implemented; its
  policies do not allow it.
- **Google**: AI Studio uses an API key (`AIza…`); Vertex **does not accept API
  keys** — it needs a service account, ADC or Google Cloud OAuth. Blazer
  implements AI Studio.

## Where each piece lives

- Reasoning and cache translation: `crates/blazer-common/src/reasoning.rs`
- Chat Completions and Anthropic clients: `crates/blazer-common/src/llm.rs`
- Responses client: `crates/blazer-common/src/responses.rs`
- ChatGPT login: `crates/blazer-common/src/chatgpt_oauth.rs`
- Valid levels per model: `valid_efforts_with_caps` in `llm.rs`
