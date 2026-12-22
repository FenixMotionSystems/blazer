# Peers: sessions that leave each other messages

A session is a conversation with an agent. Two sessions that are alive in the
same Blazer can see each other and leave a message, the way two people in the
same room can. They are **peers**: nobody is above anybody, and that is the
difference from a swarm, which has a coordinator and members that answer to it.

A peer message is **information, not the user**. It cannot approve a permission,
change a setting or change a mode. The session that receives it decides with
your rules, exactly as it does with anything else the model reads.

The other Blazer **windows of this computer**, and the headless agents working
on it, are peers with no server at all: see *Other windows of this computer*.

Sessions on **other computers** you own are peers too. They meet at the server,
which carries the message and decides nothing; where the wire is written is
`crates/blazer-common/src/peer_relay.rs` on the client's side and
`crates/blazer-server/src/remote.rs` on the server's.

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
- **To a session of another window of this computer:** it is handed to that
  process directly and follows the same rules there. The sender reads what
  really happened on the other side.
- **To a session on another machine:** it leaves by the server and arrives on
  that machine's owner link, where its own rules decide. Nothing waits in a
  queue here: see *Sessions on other machines* below.

Every outcome is reported back to the sender, because a delivery that failed in
silence is worse than a refusal:

| What the sender reads | What happened |
|---|---|
| Delivered | The receiver is working and will read it between two tools |
| Queued | It is in the receiver's queue; it will read it at its next turn |
| Woken | Queued, and a new turn was started for it |
| Handed to the server | It is for a session on another machine: the server carries it, and that machine's own `peers.remote` decides |
| Held | It is from another machine, and this instance wants your yes first (`ask`) |
| Refused | Nothing was delivered, and why |
| Suppressed | Dropped on purpose: a repeat, or a queue already full |

A session woken this way does not take the screen: when another one is open, it
answers in the background and a card says so.

## Other windows of this computer

Two Blazers open at once see each other without a server, without an account and
without `/remote`. So do the headless agents (`blazer run`, `blazer mcp`) while
they are working. `list_sessions` names them with the computer in front, and
`send_message` takes that name:

```text
Other live sessions (2):
- fix-build — blazer — idle — this instance
- laptop/landing — landing — working — another window of this machine
```

Two windows can give a session the same name; then each line carries its id, and
`send_message` takes the id.

How it works (`crates/blazer-client/src/neighbours.rs`): each process listens on
a local socket — a named pipe on Windows — and leaves a small file in
`~/.blazer/peers/live/` that says where it is. Nobody is in the middle and
nothing runs on a timer: the others are asked when an agent lists the sessions or
writes to one. The file carries a credential and the folder is only readable by
you, so another account of the same computer cannot write to your sessions. A
window that was killed leaves its file behind, and the next one to look removes
it.

What the others see is the name, the project and whether the session is working,
never its history. A window's sub-agents are not shown, and neither is a headless
agent that has finished.

```toml
[peers]
local = "off"    # allow (the default) | off
```

With `off`, this Blazer neither shows its sessions to the others nor looks for
theirs. A value nobody knows is `off`: a typo never opens the door. Windows that
use a different `BLAZER_HOME` do not see each other.

## Sessions that share a git worktree

Two live sessions working in the same git worktree step on each other: edits,
uncommitted changes and commits interleave, and neither session knows the other
is there. Blazer warns, without blocking anybody or asking anything.

When a session or a headless agent **starts a turn** in a git repository and
another session of this machine is **working** in the same git worktree:

- the person sees one short card naming the other session — once per distinct
  session, and again only when a different one appears;
- the model receives one short note on the runtime channel: who else is there,
  that some changes may not be theirs, that they must not undo them or include
  them in their commits, and that for long work they should ask for a git
  worktree of their own.

The details that matter:

- **«Live» is real live.** The check asks the other processes now, through the
  same doors `list_sessions` uses. A window that closed or was killed does not
  answer and does not count. Neither does a session that is open but at rest,
  or an agent that has finished: only one with a turn in flight does.
- **The comparison is the git worktree root, not the folder.** Two subfolders
  of one worktree share its root and do warn each other; two worktrees of one
  repository have two roots and never do.
- **Outside git there is nothing to warn about.**
- **A session's own sub-agents neither trigger the notice nor are named in
  it** — they answer to their parent session.
- **The note never touches the system prompt.** That prompt is frozen per
  session so the provider's prompt cache survives; the note rides the tail of
  the turn like the other internal notes, marked as the runtime's words and
  never painted as a message of the person.
- Sessions on **other machines** cannot share a folder and never take part.

For a headless agent the person reads the notice in the start answer (`blazer
run` prints it on stderr; `agent_start` carries it as `notice`), and the model
gets the note at the start of every turn, once per distinct session.

## A worktree of one's own, on request

A headless agent can be started with a git worktree of its own, so parallel
agents on one repository never step on each other. It is **off by default**:
nobody is put in a worktree without asking.

- `blazer run "…" --worktree <nombre>`
- `agent_start` with `worktree: "<nombre>"`

The worktree is created **outside the repository**, at
`~/.blazer/worktrees/<repo>/<nombre>` (the base folder follows `BLAZER_HOME`),
on branch `blazer/<nombre>` **from the current HEAD** — no fetch, no push. The
answer says the path and the branch, and the final report says them too.

- A folder that is not a git repository, or a name that already exists, is a
  **clear error**: an existing worktree is never reused and never overwritten.
- If the origin has **unsaved changes**, the answer says so: they stay in the
  origin and do not travel to the worktree.
- **Nothing is deleted when the agent finishes.** The listing
  (`blazer agents list`, `agent_list`) shows the worktree path so it is not
  forgotten; cleaning it up is the person's call.

## Messages from another machine: `[peers] remote`

A message from a session on another computer comes in through the server's
relay, and the receiving client is what decides. The server only carries it.

```toml
[peers]
remote = "ask"    # ask | allow | off
```

| Value | What the client does |
|---|---|
| `allow` | **The default.** It is delivered like a local one |
| `ask` | The message is held, and nothing enters until you say yes, on the `/peers` screen |
| `off` | It is refused before it is even held |

A misspelling or a value this build does not know means `ask`: a typo never opens
the door. `yes`, `on` and `si` are read as `allow`;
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

## Sessions on other machines

Blazer is for one person, so the other machines in this list are **yours**: the
desktop, the laptop, the one in the office. The server is only the place they
meet.

A session is reachable from another computer when its own TUI is **offering**
it, which is the announcement remote control already makes:

```text
/remote live      # this session, so the web can follow it, and another machine can write to it
/remote all       # every session of this window
```

While that link is up, the server lists the session with the name of the
computer it runs on, and every other TUI that is connected sees it. Close the
TUI, or `/remote off`, and the session stops being a destination — there is no
link left to hand a message to.

`list_sessions` shows them with the computer first:

```text
Other live sessions (2):
- fix-build — blazer — idle — this instance
- oficina/landing — landing — working — another machine
```

Address one as `machine/name`, and `send_message` takes it to the server:

```text
to: "oficina/landing"
```

The headless host (`blazer mcp`) offers nothing to the server, so its agents are
not peers of another computer yet.

### What the sender reads

The server carries the message; it does not decide. Whether it enters is the
receiving machine's own `[peers] remote` — configured there, by you, on that
machine:

| `peers.remote` there | What happens | What the sender reads |
|---|---|---|
| `allow` (the default) | It enters like a local message — the same as a subagent's (11-12) | *Handed to the server* |
| `ask` | Held on the `/peers` screen until you say yes | *Handed to the server* |
| `off` | Refused before it is even held | *Handed to the server*, then a peer message that says it was refused and why |

A message from another machine is not a stranger by default: another machine of
yours is another way into the same work, so it enters directly unless you say
otherwise. `ask` gives you the `/peers` screen, and `off` closes the door
before anything is held. A value nobody knows still asks.

So the tool's answer is about the relay, never a delivery: the sender is told
what the server did, and the receiving side decides with its own rules. With
`off`, the refusal comes back as an ordinary peer message answering the one it
refused, and the sender reads it marked as written by another session — the
same way it reads any peer message.

### The answer finds the sender

Writing to another machine never required being on offer, so the answer cannot
require it either. A reply — a refusal with `off`, or the person's own answer
on the `/peers` screen — is addressed to the session that wrote, and the server
keeps it for that session when it is not announcing anything (`ask` or `allow`
are irrelevant here: the mailbox is the relay's, not the policy's). The session
takes it on the link it already keeps, the same one the listing and the offers
use, and it enters by the door any peer message uses, with its own
`[peers] remote` applied.

What reaches the sender that way is a message like any other: it is marked as
written by another session, it names the message it answers, and a reply to it
goes back down the same road. The one thing that is still refused is a *first*
message to a session id this machine does not know: the mailbox is for answers,
not a hole where anything can be posted.

## What works today, and what does not

- `list_sessions` names the sessions open **in this Blazer**, the ones of its
  other windows on this computer, and the sessions other machines are offering — under `machine/name`, with the project and whether each is
  working. A bare name only ever means a session of the instance that answers:
  the lookup refuses to guess at another process's session.
- `send_message` to `machine/name` leaves by the server, reaches the
  destination's owner link, and the destination applies its own
  `[peers] remote`: held for the person (`ask`), delivered (`allow`) or refused
  with an answer that says why (`off`). A rejection on the `/peers` screen
  travels back the way the message came.
- A message that answers a held one and one that refuses it (`off`) reach the
  sender whether or not it is offering a session (11-12). The first message to
  an id this machine does not know is still refused as unknown.
- Held messages are kept in `~/.blazer/peers/held-peers.json`, written whole
  and read back at startup: a TUI that exits and starts again still has the
  ones waiting for it. Answering one is saved too, so a restart does not ask
  the same question twice.

## See also

- [`remote-control.md`](remote-control.md) — the other direction: following a
  session from the web, and taking one over with `/take`
- [`guides/local-swarm.md`](guides/local-swarm.md) — the swarm, where a
  coordinator does command its members
