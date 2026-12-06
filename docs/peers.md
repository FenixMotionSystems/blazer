# Peers: sessions that leave each other messages

A session is a conversation with an agent. Two sessions that are alive in the
same Blazer can see each other and leave a message, the way two people in the
same room can. They are **peers**: nobody is above anybody, and that is the
difference from a swarm, which has a coordinator and members that answer to it.

A peer message is **information, not the user**. It cannot approve a permission,
change a setting or change a mode. The session that receives it decides with
your rules, exactly as it does with anything else the model reads.

## The two tools

Both are the agent's, and both live beside the swarm tools in
`crates/blazer-common/src/tools.rs` (`ToolType::ListSessions`,
`ToolType::SendMessage`).

| Tool | What it does |
|---|---|
| `list_sessions` | The other live sessions: their name, the project they work in, and whether each is working, stopped or disconnected. It is read-only: the registry holds names, projects and states, never another session's history |
| `send_message` | `to`, `text`, and optionally `wake` and `reply_to`. `to` takes a name from `list_sessions` |

`send_message` is not a read-only tool, so your permission rules and the
session's mode decide whether it asks first, like any other tool.

## How a message travels

- **To a session that is working:** it goes down the turn's own channel and the
  agent reads it **between two tools**, never mid-command.
- **To a session that is stopped:** it waits in that session's queue. A stopped
  session stays stopped unless the sender sets `wake`, and then a turn starts to
  read it.
- **A queue holds up to 50 messages** (`MAX_QUEUED` in `peer_sessions.rs`). A
  peer that keeps writing past that is flooding, and its next message is
  refused.
- **The same text from the same sender twice within 10 seconds is one message**
  (`DUPLICATE_WINDOW`). That is what stops two agents answering each other
  forever: the second identical turn is dropped and the sender is told so.

Every outcome is reported back to the sender, because a delivery that failed in
silence is worse than a refusal:

| What the sender reads | What happened |
|---|---|
| Delivered | The receiver is working and will read it between two tools |
| Queued | It is in the receiver's queue; it will read it at its next turn |
| Woken | Queued, and a new turn was started for it |
| Held | It is from another machine, and this instance wants your yes first (`ask`) |
| Refused | Nothing was delivered, and why |
| Suppressed | Dropped on purpose: a repeat, or a queue already full |

## Messages from another machine: `[peers] remote`

A message from a session on another computer comes in through the server's
relay, and the receiving client is what decides. The server only carries it.

```toml
[peers]
remote = "ask"    # ask | allow | off
```

| Value | What the client does |
|---|---|
| `ask` | **The default.** The message is held, and nothing enters until you say yes, on the `/peers` screen |
| `allow` | It is delivered like a local one |
| `off` | It is refused before it is even held |

An absent value, a misspelling or a value this build does not know all mean
`ask`: a typo never opens the door. `yes`, `on` and `si` are read as `allow`;
`no` and `none` as `off`.

The setting lives in the client's config — the nearest `blazer-client.toml`
walking up from the working directory, or `~/.blazer/client.toml` — and it is
read when the TUI starts.

## The held screen: `/peers`

While a message waits, a notice says so — *"A message from another machine"*,
with the sender and the session it is for, or how many are waiting behind the
first. `/peers` opens the oldest one.

The screen shows who wrote it (`machine/session`), which session here it is for,
and the text. The body scrolls: PgUp and PgDn read it. Two answers are under it:

| Answer | What happens |
|---|---|
| **Accept and hand it over** | It enters the conversation as that peer's message, marked as its own. The agent reads it between two tools, or a turn starts if the session was stopped and the sender asked for one |
| **Reject and tell the sender** | It is dropped, and the sender gets a peer message that answers the held one: nothing enters here without the person saying yes |

↑↓ choose and Enter answers. The cursor opens on the answer that lets nothing
in. Esc closes the screen and the message keeps waiting.

The same answers can be typed:

```text
/peers                    # the oldest waiting one
/peers accept [id]        # hand it over (si, sí, yes also work)
/peers reject [id]        # drop it and tell the sender (no also works)
```

Without an id, both answer the oldest, exactly as the screen opens it. A word
that is neither answer is answered with how the order is used — a typo is not a
"no".

## What works today, and what does not

- `list_sessions` names the sessions open **in the same Blazer**. A bare name
  only ever means one of those: the lookup refuses to guess at another
  process's session.
- A message **from another machine** can arrive, be held and be accepted, and
  the answer to a rejection travels back the way the message came.
- A TUI cannot yet **list or address** the sessions of another machine or of
  another window, although `send_message` accepts `machine/name` and the server
  already relays peer messages (`POST /api/peers/send`). So a message can arrive
  here from another machine, but one cannot be started here for another machine
  yet.

## See also

- [`remote-control.md`](remote-control.md) — the other direction: following a
  session from the web, and taking one over with `/take`
- [`guides/local-swarm.md`](guides/local-swarm.md) — the swarm, where a
  coordinator does command its members
