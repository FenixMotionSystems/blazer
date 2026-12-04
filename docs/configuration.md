# Configuration

The TUI reads `client.toml`. This page says where that file lives and documents
the settings here that are **not written for you** — the ones you have to add by
hand because turning them on is a decision, not a default.

## Where `client.toml` lives

Two places, and the nearest one wins:

- `blazer-client.toml` in the project, or in any folder above the one you start
  the TUI in. The search walks up from the working directory and stops at the
  first file it finds.
- `~/.blazer/client.toml` — the global one, used when the walk finds nothing.
  `$BLAZER_HOME` moves that whole directory (auth store, sessions, providers
  and this file) somewhere else.

The TUI re-serialises the file when it saves a setting from its interface, so a
key it does not know is kept but a comment you wrote is not. Settings you only
ever write by hand — like the table below — are never touched unless the
interface is changing that same setting.

## `[recap]`: the recap when you come back to a session

Opening a session that was closed in another run can bring a short "where you
left off" card: the goal, what moved, what is stuck, the next step. It is **off
by default**, and the file says nothing about it until you ask for it:

```toml
[recap]
enabled = true
model = "deepseek-v4-flash"
provider = "opencode-go"
```

Why it is off: a recap is a model call you did not ask for, and nothing on your
machine can know whether a provider is safe to hit or has quota left that day.
A card that appears by itself spends somebody's money or a subscription's quota
without a decision behind it, so the decision is yours.

- `enabled = true` turns it on.
- `model` and `provider` are optional. Leave them out and the session's own
  model writes the card — the same provider and model the bar shows — which is
  the cheapest choice to reason about and needs no configuration at all.
- Naming one of the two keeps the other from the session: a model alone asks for
  that model on the session's provider (server mode resolves a bare model name;
  direct mode needs the provider, because the endpoint is the provider).
- The card is a side call. It never enters the conversation, so it spends none
  of the agent's context and the model never reads it back.

The same switch is in the interface: `/models` → the **Recap** row. Choosing a
model there turns the recap on and saves this table for you; choosing
**Off** turns it off (and drops the model with it). The row and the file say the
same thing, and `/models` is the only part of the interface that writes this
table — everything else is yours by hand.

`/recap` typed by hand always works, whatever this table says: asking for one
right now is not the same thing as a card nobody asked for.

### Coming from `[workloads].recap`

Before this table existed, a recap model could be pinned per task in
`[workloads.<mode>.recap]`. A slot pinned there still turns the recap on — you
asked for recaps — and its pair is used until `[recap]` names one. The first
time `/models` is saved, that state moves into `[recap]` and the old slot goes,
so there is one home for one switch.
