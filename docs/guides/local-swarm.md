# Local swarm runtime

Blazer swarms are owned by the local host. The TUI supervises their sessions;
`blazer-server` may relay each LLM request, but it does not own a swarm or keep
its lifecycle state. Keep the TUI running while workers are expected to make
progress. Mailboxes, catalog records and launch metadata are durable, so a
later TUI process can attach or resume them.

Before a coordinator uses a swarm tool it must read the built-in,
versioned `swarm-coordinator` skill. That skill is the operational contract;
the notes below are the user-facing counterpart.

## Delivery and lifecycle

- A normal message is queued for the addressed session. It never cancels a
  busy turn and wakes an idle member.
- A reminder is queued at the same safe boundary but does not wake an idle
  member. A steer deliberately interrupts the current model call and restarts
  the turn with the new direction.
- A member's final response creates exactly one typed completion or failure for
  the coordinator. Members must not send an extra “finished” message.
- Finished members become `Idle`; they keep their identity, history and
  mailbox until `swarm_close`.
- `swarm_pause` interrupts current work but preserves the member for a later
  re-task. `swarm_close` interrupts current work, resolves pending questions,
  returns success, and records a graceful `Closed` state. It does not erase the
  historical record.
- Quitting the application stops local execution. Active work is persisted as
  recoverable `Paused`; existing `Idle`, `WaitingCoordinator` and `Paused`
  meanings are preserved.

A user message addressed directly to a child keeps that session a child. The
child receives the exact typed message and its coordinator receives an exact
audit event naming the child and the user content. Focus does not determine
delivery.

A child that needs a decision uses `swarm_ask_coordinator`. The durable request
wakes the coordinator and the child waits without spending tokens. The
coordinator may answer from its own context, ask the user, or run another tool,
then replies to the exact `request_id` with `swarm_reply`.

## Finding and reusing teams

`swarm_list` supports three useful scopes:

- `this_session`: teams coordinated by or containing the current session.
- `attached`: teams the session can currently address.
- `all`: the durable local catalog, including teams created by other sessions.

Use `status`, `swarm_id`, provider/model/profile/workspace filters and
`include_closed` to narrow a large catalog. Closed records are hidden by
default. A stored member can be resumed as `standalone`, attached to the
current swarm, attached to an explicit existing `swarm_id`, or placed in a new
swarm. A live ownership lease blocks duplicate execution. Taking over a stale
owner is always explicit; never infer ownership from a quiet or expired
heartbeat.

Legacy records may show `legacy_unknown` for provider, model, prompt or effort.
Those values are intentionally not guessed. Supply an explicit profile/runtime
when resuming such a record.

## Model and provider profiles

Every member stores its own secret-free launch specification. Coordinator and
children may use different providers, models and reasoning settings in both
TUI-direct and TUI-to-server relay modes. For example:

```toml
[agents.luna-low]
base = "execute"
provider = "openai"
model = "gpt-5.6-luna"
reasoning_effort = "low"

[agents.luna-max]
base = "execute"
provider = "openai"
model = "gpt-5.6-luna"
reasoning_effort = "max"

[agents.deepseek-review]
base = "review"
provider = "openrouter"
model = "deepseek/deepseek-r1"
reasoning_effort = "high"
```

Provider credentials remain host-local and are never persisted in the swarm
catalog, session JSONL, tool output or logs.

## Putting a member on a named model

A coordinator does not need a profile to put one worker on another model. Every
spawn accepts the pair directly:

```json
{"members": [{"objective": "…", "provider": "opencode-go",
              "model": "deepseek-v4.1-flash", "effort": "high",
              "description": "on the flash model"}]}
```

- With no `provider`/`model` the member runs on the coordinator's model, as
  before.
- With `profile` it runs on that profile's provider and model, as before.
- `effort` (or `reasoning_effort`) must be one the model takes; a ladder it does
  not take is refused with the levels it does.
- A pair the host cannot serve is refused with the list of what it can, and,
  when another provider serves that model, the refusal names it. Nothing falls
  back to the active model: the model a coordinator named is the model, or the
  call is an error — the same rule the server's relay follows.

To find the pair in the first place the coordinator has `list_models`. It takes
what the person said — `query: "deepseek v4.1 flash opencode go"` — and answers
the few best matches, one line each, with the `provider` and `model` to name,
the context window, whether a subscription plan covers it, and where it lives:

| origin | what it means |
|---|---|
| `server` | a provider of the Blazer server this TUI is connected to; its keys and its relay. |
| `tui` | a provider configured on this machine only — a Mistral the server has never heard of. A member on one runs **here**, with these keys, not through the relay. |
| `local` | direct mode: no server involved, everything is this machine's. |

When both sides carry the same provider id, this machine's one is named with a
prefix (`tui:mistral`) and the server's keeps the bare id (`mistral`), so the
two are never confused. A member on a `tui:` provider is built by the TUI like
any other member: same parent, same session, same mailbox — only the model call
goes straight to the provider instead of through the server.
