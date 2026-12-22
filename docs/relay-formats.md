# Model relay formats (`/v1/messages`, `/v1/responses`)

Besides `POST /v1/chat/completions`, the server speaks the two other model
API formats tools like **Claude Code** (`/v1/messages`) and **Codex**
(`/v1/responses`) expect, so they can use the models configured on the
server (DeepSeek, a local Qwen, …) without the provider key ever leaving it.

All three formats are a translation **around one path**: same provider and
model resolution, same retries, same spending ledger, same cache notes, same
cancellation when the client disconnects, same 128 MB request body limit.
What changes is only the shape of the request and of the answer.

## Credential

The same account token as `/v1/chat/completions`:

- `Authorization: Bearer <token>` — on all three routes.
- `x-api-key: <token>` — **only** on `/v1/messages*` (Anthropic's clients
  send it there). Everywhere else the header is ignored, so it is not a
  second door into the server.

The token is checked against the same accounts store, with the same call, in
both header forms. Refusals speak each format's own error shape. Tokens are
never written to the logs.

## Model naming

`provider/model`, exactly as on `/v1/chat/completions` — for example
`"deepseek/deepseek-chat"` or `"local/qwen-chat"`. A pair that does not
resolve is an error (404) that names it; the relay **never** substitutes
another model.

## `POST /v1/messages` (Anthropic)

```bash
curl http://server:PORT/v1/messages \
  -H "x-api-key: $BLAZER_TOKEN" \
  -H "anthropic-version: 2023-06-01" \
  -H "content-type: application/json" \
  -d '{
    "model": "local/qwen-chat",
    "max_tokens": 1024,
    "system": "You are a concise assistant.",
    "messages": [{"role": "user", "content": "hello"}]
  }'
```

Add `"stream": true` for the SSE sequence `message_start`,
`content_block_start`, `content_block_delta` (`text_delta`,
`thinking_delta`, `input_json_delta`, `signature_delta`),
`content_block_stop`, `message_delta`, `message_stop`.

Supported: text, `system` as a string or a list of text blocks, base64
images, tool definitions (`type: "custom"` with `input_schema`),
`tool_choice` (`auto` / `any` / `tool`), parallel tool calls and their
`tool_result`s, thinking blocks (replayed verbatim when signed), stop
reasons, and usage with the cache split.

Usage accounting follows Anthropic's: `input_tokens` counts **fresh** tokens
only; the cache read travels in `cache_read_input_tokens` (and writes in
`cache_creation_input_tokens`). On streaming answers the real counts arrive
in `message_delta` — `message_start` carries zeros, because the relay learns
the counts only when the provider finishes.

Accepted and ignored (they do not break the request): `cache_control`,
`metadata`, `anthropic-version`, `anthropic-beta`, `stop_sequences`,
`is_error` on tool results, unknown top-level keys.

## `POST /v1/messages/count_tokens`

```bash
curl http://server:PORT/v1/messages/count_tokens \
  -H "x-api-key: $BLAZER_TOKEN" \
  -H "content-type: application/json" \
  -d '{"model": "local/qwen-chat", "messages": [{"role": "user", "content": "hello"}]}'
# → {"input_tokens": 42}
```

**The count is an estimate.** It is computed locally with the same
chars-and-words heuristic `/status` falls back to; no model is called and no
provider is contacted (the model pair is still validated). A client that
needs the provider's exact count must ask the provider.

## `POST /v1/responses` (OpenAI Responses)

```bash
curl http://server:PORT/v1/responses \
  -H "Authorization: Bearer $BLAZER_TOKEN" \
  -H "content-type: application/json" \
  -d '{
    "model": "local/qwen-chat",
    "instructions": "You are a concise assistant.",
    "input": "hello"
  }'
```

Add `"stream": true` for the SSE sequence `response.created`,
`response.output_item.added`, `response.output_text.delta`,
`response.function_call_arguments.delta`, their `done` events, and
`response.completed` / `response.incomplete` / `response.failed`.

Supported: `input` as a string or a list of items (`message` — including the
bare `{role, content}` form —, `function_call`, `function_call_output`,
`reasoning`), `instructions`, function tools, `tool_choice`, parallel calls,
images as `input_image` with a `data:` URL, `reasoning.effort`,
`max_output_tokens`, and usage with `input_tokens_details.cached_tokens`
(here `input_tokens` is the provider's **total**, cache included).

**This relay stores nothing.** `previous_response_id` and `store: true` are
refused with a sentence that says so; send the full `input` every time.

## What is not supported

Refused with an error that names the feature (never dropped silently):

- Provider-hosted tools and built-in items: Anthropic tool types other than
  `custom` (`web_search_20250305`, …), Responses item types other than
  `message` / `function_call` / `function_call_output` / `reasoning`
  (`web_search_call`, `mcp_call`, …) and tool types other than `function`.
- Non-inline images: Anthropic image sources of type `url`, Responses
  `input_image` without a `data:` URL (the relay does not fetch URLs; a
  Responses one degrades to a text note, an Anthropic one is a 400).
- `input_file` content parts.
- `stop_sequences` (Anthropic) and a `text.format` other than `text`
  (Responses).

Known limitations, accepted and logged rather than refused:

- **Images inside a tool result** go to the model in a user message right after
  the results. Any other non-text block there is replaced by a note the model
  can read.
- **Signatures on streaming Anthropic answers.** Thinking text streams as
  `thinking_delta`; a `signature_delta` is only sent while its thinking block
  is still open (typically thinking-only turns). On aggregated answers
  signatures attach when they line up one-to-one with the thinking blocks.
  A signature is never invented; thinking that arrives unsigned is replayed
  upstream as plain text.
- **Encrypted (Responses) reasoning items on the Anthropic wire** and
  **signed (Anthropic) thinking on the Responses wire** have no block to ride
  on the other format; they are logged and not sent. The visible thinking
  text still reaches the client either way.
- On the Responses wire, plain thinking is emitted as **one reasoning item
  when the answer closes**, not as summary deltas, so it is never shown
  twice when sealed items exist. That item can land after the message item;
  this relay's own intake re-attaches reasoning to the turn it belongs to
  before anything goes upstream.
- `metadata`, `parallel_tool_calls`, `is_error` and unknown keys are accepted
  and ignored; they are the format's own keys, not the provider's, so they
  never travel upstream.

## Ledger and sessions

Calls run through the same booking path as `/v1/chat/completions`, under the
account of the credential. These formats carry no conversation id of their own,
so a call is booked as `api:/v1/messages` or `api:/v1/responses`. Naming
Blazer's optional fields (`blazer_session_id`, `blazer_call_kind`,
`blazer_session_parent`, `blazer_turn_state`) books it under that conversation
and makes it take part in its turn-taking. Disconnect cancellation works for
every call regardless.
