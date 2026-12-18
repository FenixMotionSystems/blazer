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
[agents.worker-low]
base = "execute"
provider = "provider"
model = "provider/model-name"
reasoning_effort = "low"

[agents.worker-max]
base = "execute"
provider = "provider"
model = "provider/model-name"
reasoning_effort = "max"

[agents.reviewer]
base = "review"
provider = "provider"
model = "provider/model-name"
reasoning_effort = "high"
```

Provider credentials remain host-local and are never persisted in the swarm
catalog, session JSONL, tool output or logs.

## What a child may do without asking anyone

A sub-agent never asks the person. Nobody is there to answer it, so every call
it makes is decided up front, in one place
(`crates/blazer-core/src/agent/subagent_policy.rs`). There are three answers:

- **On the list below: it runs.** No question, no reviewer.
- **Off the list: the reviewer the coordinator inherited decides.** A child's
  work is a bounded brief, so the review is that one question and only that
  one: *is this action necessary and coherent with this brief, without going
  outside it?* The reviewer is shown the brief and the call — never a tool
  result — and approves when it is sure enough (probability at or above the
  same threshold the `auto`-mode reviewer already uses). What it approves runs;
  what it refuses comes back to the child with the reason, so it can find a way
  that stays inside the brief. In every mode: `default`, `ask`, `acceptedits`,
  `auto`, `yolo` and `swarm`. The exception is a `plan` turn, whose children
  are how it looks around: they stay read-only and that mode's own rules answer.
- **The fixed refusals below: refused before the list is consulted.**

The reviewer is the one the coordinator already has — the *Revisor del modo
auto* row of `/models`, or the server's decision route. Its absence, a failed
call or a timeout is a refusal on the child (`ReviewerUnavailable`): a child
never turns into a question for the person. An `ask` rule of the person's, and
a connector whose card always asks, are refused the same way — the person said
they want to be asked, so the child cannot act instead.

The list is `ALLOWANCES` in that file, and this section mirrors it row for row
(a test fails if the two drift apart):

- **read** — read files and folders, look at a PDF's pages or an image, and read the memory, skills, plans and artefacts this project already has
- **search** — grep and glob the project, search and fetch the web, search the project's knowledge, and look up generation models in the fal and OpenRouter catalogs (read-only: it spends nothing)
- **write inside your work folder** — write, edit, move and copy files — inside the folder you were given, never outside it
- **non-destructive commands** — run shell commands that do not destroy anything: builds, tests, git status and diff, listings, and the sandboxed workspace_exec
- **keep your own notes** — create and tick your todo list, and write a plan in the session's plans folder
- **talk to your coordinator and your team** — send a message, ask the coordinator a question, answer one, and list who is in the team

Connectors are their own case. A connector call can send mail or change
something outside, so it is **not** on the list: a child may call one only when
the person's own permission rules already allow that call
(`permissions.json`, the same `allow` their turn runs under). The rule is where
they said yes in advance, so nothing is being skipped. With no such rule the
call is off the list like any other, and a connector whose card says
`always_ask` is refused outright: a person says yes to those every time, and a
child cannot ask.

What is not on the list and no reviewer vouches for is refused with a reason
that names the way out: tell the coordinator, which is the one that can ask the
person. The refusals that are never negotiable (administrator rights, one-line
installers, deleting folders outside the work folder, forcing a push, keys and
scheduled tasks, spending money, writing mail/GitHub/storage, asking the person,
launching more children) reach no reviewer at all: a critical command is
refused the moment it is tried.

## Putting a member on a named model

A coordinator does not need a profile to put one worker on another model. Every
spawn accepts the pair directly:

```json
{"members": [{"objective": "…", "provider": "provider",
              "model": "provider/model-name", "effort": "high",
              "description": "on the second model"}]}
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
what the person said — `query: "model-name provider"` — and answers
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
