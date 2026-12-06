# A local model's reasoning: the card Blazer reads

**Status:** implemented 2026-12-04

A local model is not "a base URL and a name". Some of them bring a whole way of
working: an effort ladder with rungs of their own, a request that asks the
template to keep the reasoning of earlier turns, two token budgets instead of
one, and a sampling recommendation that changes with the mode. Blazer keeps
those facts about a model — its **card** — and applies them by model id, never
by hand in a request.

This page is for someone running Blazer against a local model of their own
(llama.cpp, LM Studio, vLLM, SGLang). It says what a card carries, which
question wins when two answers disagree, and why a card is declared whole or
not at all.

## The four things a card decides

| Fact | Request field | What it prevents |
|---|---|---|
| `tiers` + `off_tier` | `chat_template_kwargs.reasoning_effort` | a level the template raises on (a rejected request, not a setting it ignores) |
| `preserve_thinking` | `reasoning_content` on prior assistant messages, plus `chat_template_kwargs.preserve_thinking` / `preserve_reasoning` | re-reading the same reasoning from scratch every turn, or paying for a replay the template drops |
| `reasoning_tokens` + `answer_tokens` | `reasoning_budget_tokens` and `max_tokens` | one cap for both, which truncates a long thought or the answer after it |
| `thinking` / `plain` | `temperature`, `top_p`, `top_k`, `min_p`, `presence_penalty` | one sampling set for two modes, and a provider-wide temperature written for a different model |

The card lives in `crates/blazer-common/src/reasoning.rs`
(`ReasoningCard`, `reasoning_card_for`). It is a table of families, matched on
the model id the way the GPT-5/GPT-6 generation already is — `qwen4-35b-a3b`,
`Qwen/Qwen4-27B` and `qwen4` are the same family, `qwen40` and `qwen3.8` are
not.

## Which answer wins

Blazer asks four sources, in this order, and stops at the first one that has an
answer:

1. **What the person wrote by hand**, in `providers.json`:
   `modelOverrides.<model>.effortValues`. A hand-written ladder needs no probe
   and beats everything below, because it is a statement about a model an
   endpoint may describe wrong.
2. **The model's card** (this page). It is the model's own statement, and it
   answers even when the endpoint says nothing — a `/props` that timed out, an
   image serving only the compatibility template, or a family published before
   any catalogue knew it.
3. **What the endpoint announces** in `/props`
   (`chat_template_caps.reasoning_effort_levels`, and the template's own
   `reasoning_effort not in (...)` guard, and
   `supports_preserve_reasoning`). This is the live truth for a model nobody
   wrote a card for, which is most of them.
4. **The catalogue** (`models.dev`'s per-model effort list, baked into the
   binary), and finally the built-in table per provider name.

Sampling follows a different order, because a request can name its own value —
and because the person can now write it down per model:
`providers.json`'s `modelSampling` for this model and this mode, which beats the
card. The whole order is `sampling::resolve_turn_sampling`'s: the request, then
`modelSampling`, then the card for this mode, then the provider-wide value, then
the family table. [`providers.md`](providers.md#per-model-sampling-modelsampling)
has the shape and what each endpoint accepts.

## All or nothing

Declare a card whole or do not declare it. Half a declaration is worse than
none, and this is the rule the four facts exist for:

- A ladder without the off word sends `enable_thinking=false` to a template that
  may not have a toggle, so «Desactivado» becomes a setting the model never
  sees.
- An off word without the ladder leaves every level above it collapsed into the
  model's default — choosing anything at all reaches the most expensive rung.
- Sampling without the ladder is fine only until someone picks a level, and a
  ladder without sampling is what makes a model that thinks for 160k tokens run
  at the temperature of the one it replaced.
- `preserve_thinking` without the token budgets is a history that grows with
  every turn; the budgets without `preserve_thinking` are numbers nothing reads.

That is also true in the other direction: a family whose card says nothing
keeps exactly the behaviour it had. Inkling is the reference — one toggle, its
own catalogue rungs, no replay, the provider's temperature — and nothing in
this machinery touches it.

## The worked example: Qwen4

Qwen4's card is the shape to copy:

```rust
const QWEN4_CARD: ReasoningCard = ReasoningCard {
    // `off` is a rung of the ladder, not the absence of one.
    tiers: &["low", "high", "xhigh"],
    off_tier: Some("off"),
    preserve_thinking: true,
    reasoning_tokens: Some(262_144),
    answer_tokens: Some(131_072),
    thinking: ModeSampling {
        temperature: Some(1.0),
        top_p: Some(0.95),
        top_k: Some(20),
        min_p: Some(0.0),
        presence_penalty: Some(0.0),
    },
    plain: ModeSampling {
        temperature: Some(0.7),
        top_p: Some(0.8),
        top_k: Some(20),
        min_p: Some(0.0),
        presence_penalty: Some(1.5),
    },
};
```

What that produces on the wire, for a turn at `high`:

```json
{
  "model": "qwen4-35b-a3b",
  "reasoning_budget_tokens": 262144,
  "max_tokens": 131072,
  "temperature": 1.0,
  "top_p": 0.95,
  "top_k": 20,
  "chat_template_kwargs": {
    "preserve_thinking": true,
    "preserve_reasoning": true,
    "reasoning_effort": "high"
  }
}
```

and at «Desactivado», the same request with `"reasoning_effort": "off"`, no
`reasoning_budget_tokens` (there is no thinking to cap) and the `plain` sampling
set — `temperature 0.7`, `top_p 0.8`, `presence_penalty 1.5`.

## Reasoning and compaction

`preserve_thinking` means every surviving assistant turn carries its reasoning
back into the prompt, and that costs what it sounds like: the model re-reads it
on every turn, and no cache makes it free. Two things keep it bounded, and
neither needs a knob:

- **The thinking budget** (`reasoning_tokens`) is what one turn may spend
  thinking. It is a separate counter from the answer's, so a long thought never
  eats the answer.
- **A compaction** replaces every summarised turn with one prose message
  (`blazer_core::agent::compacted_history`). The traces of the turns that went
  into the summary stop travelling, and only the handful of recent turns that
  survive keep theirs. The summary itself carries no trace — it is not a turn.

So the history that replays reasoning is exactly the history a person can still
read in the session, which is the property worth keeping.

## Declaring a model of your own, today

- **The ladder** can be written by hand, no code:
  `modelOverrides.<model>.effortValues` in `providers.json` (or the same field
  in the web's model editor). Use the rungs in the model's own words, cheapest
  first; a tier the template does not know is a failed request.
- **The other three** live in the family card, because they are statements about
  a model's template and its card, not guesses a probe can verify. To use a
  family Blazer does not know: open an issue with the model id, its `/props`,
  and the four facts — a card is a table row, and the tests that pin one are
  value tests, so nothing else has to change.

Nothing about this is exposed as a per-model switch in the TUI or the web on
purpose: four fields that only make sense together are not four questions to
ask. `/effort` shows the ladder, `/status` shows the pair, and the rest is
applied.
