# Sessions

A session is one conversation and everything that belongs to it: the messages,
the model and provider it is on, its permission mode, its todo list, its memory
and the file snapshots taken while it worked. Six orders move a conversation
around — `/sessions`, `/new`, `/fork`, `/take`, `/rewind`, `/clear` — and a
seventh, `/compact`, folds one in place.

## Where a conversation lives

Blazer writes the conversation as it goes, one append-only file per session:

```
~/.blazer/workspaces/<project>/sessions/<session-id>/conversation.jsonl
```

Append-only is the point: nothing that was said is rewritten or dropped when the
window closes, which is why `/rewind` and `/compact undo` can undo a decision
without deleting a line. The folder also holds the session's `assets/` (images
you attached) and its `memory/`.

A session can be reopened from the TUI with `/sessions`, or from the shell with
`blazer --resume <id>`; the TUI prints that line when you leave it. `/status`
shows the first eight characters of the id.

## The orders

| Order | Also spelled | What it does |
|---|---|---|
| `/sessions` | `/ls`, `/resume` | Opens the picker of saved sessions |
| `/new` | `/n` | Starts an empty conversation, in a panel of its own |
| `/fork` | — | Copies this conversation into a new session |
| `/take` | — | Takes over a session this window is only reading |
| `/rewind` | `/revert`, `/rv` | Goes back to a message and cuts what came after it |
| `/clear` | `/c` | Clears the transcript on screen; the agent keeps its context |
| `/compact` | `/cmp` | Folds the old part of this conversation into a summary |

There is no `/rename` and no `/delete`: both are keys inside the `/sessions`
picker, where the row they act on is the one under the cursor.

## `/sessions` — the list

The picker lists this project's sessions, newest first, with the title, when it
was last saved and a preview. The session you are in is the highlighted row.

**The agents the MCP starts are not in this list.** `blazer mcp` runs them for
whoever called `agent_start`, and they are throwaway: local, never offered for
remote control, and read where they belong, with the MCP's own `agent_list` and
`agent_read`. The subtitle says how many were left apart — not lost, only out of
the way.

**Writing to one is a message, not a stop.** `agent_send` to an agent that is
working waits for the boundary between two tools, so a `cargo build` in flight
finishes and the model reads the words at its next step; `interrupt: true` (and
`blazer agents send --interrupt`) is the order that cuts the call or the command
running now, and the agent goes on with what you wrote. Nothing you send leaves
an agent in `error`: a change of direction is a change of direction. A message
that lands just as a turn closes is read by that turn or starts the next one.
The answer says which of the three happened — `between_tools`, `interrupted`,
`new_turn` — so nobody has to guess whether it arrived.

| Key | What it does |
|---|---|
| type | Filters the list; the box takes a regular expression |
| `↑` `↓` | Moves the highlight |
| `Enter` | Opens the highlighted session |
| `Ctrl+R` | Renames it — the session you are in included |
| `Ctrl+D` | Deletes it, on a second `Ctrl+D` on the same row |
| `Esc` (or a click outside) | Closes the picker. `q` does not: the box has the keyboard, so a `q` is a `q` |

**Renaming** is `Ctrl+R` on the row, then `Enter` to save or `Esc` to cancel.
The title is stored with the session and locked: the automatic namer never
overwrites it.

**Deleting** is two presses, and the row says so in between — the first arms it,
any other key cancels. Four cases are refused, each with its reason on screen:
the session you are in, one with a running agent, one open in another window,
and one that belongs to another computer (it is deleted where it lives).

A row can also carry a badge: `[cli]` or `[mcp]` when the session was not
started by the TUI, "in another window" when it is held by another Blazer, and
"offline" for a copy of another machine's session whose owner is not reachable.
Opening a session that another window holds gives you a read-only view: you can
read it, your text stays in the input, and `/take` is how you ask for it.

## `/new` — a fresh conversation

`/new` puts a new, empty conversation beside the one you are in. Nothing is
lost: the previous conversation stays saved and keeps its own panel, and the new
one inherits its mode and its model-provider pair. Switching back is
`/sessions`.

## `/fork [title]` — the same conversation, twice

`/fork` copies what has been said so far into a new session and leaves the
original untouched. The copy gets a new id, its own transcript, and the mode,
model, provider and thinking setting of the one it came from; `/fork my idea`
also sets and locks the title. Without a title the copy keeps the original's, or
is called "Copy of a session" if it had none.

The copy is a byte copy of the transcript with the starting entry's id replaced,
tool calls and wire turns included, so resuming the fork does not re-pay for a
cache the provider still has.

## `/rewind` — back to a message

`/rewind` opens the messages of this conversation, newest first, and asks what
goes back once you pick one:

| Choice | Effect |
|---|---|
| Only the conversation | That message and everything after it leave the conversation |
| The conversation and the files | Also restores the files to how they were at that message |
| Only the files | Restores the files and keeps the whole conversation |

The files come back to the newest snapshot taken at or before that message —
the agent saves one before every edit — so this is a real undo of the edits, not
of the conversation. With no file touched, or no snapshot that far back, the
conversation is cut anyway and the message says the files were left alone.
`↑` `↓` choose, `Enter` confirms, `Esc` steps back.

**The cut is written, not erased.** A rewind appends one line to the session's
transcript saying where the conversation ends; nothing is deleted, so a copy, a
sync and an export still hold every message. Every reader that rebuilds the
conversation — the screen, the next turn of the model, the web, the context
meter — applies that line, so what the model stops reading is exactly what left
the screen, in this window and in the session reopened tomorrow.

- The list is read back from the transcript when `/rewind` opens, and the cut is
  the line of the entry you picked: two messages that say the same words are
  still two different lines.
- Cutting before a compaction undoes it: the summary stops standing in for the
  turns it replaced, and they come back. Cutting after it keeps it.
- What you say after a cut is the conversation from there on, and a second rewind
  further back adds a span of its own.
- `/fork` after a rewind copies the transcript with its cut, so the copy shows
  and reads the same thing the original does.

## `/take` — the hand-over

A session belongs to one window at a time. If you open it in a second window it
is read-only there, and `/take` asks the owner to let go: the owner stops its
turn and drops the lock, and the window that asked re-reads the transcript from
disk and carries on.

- Between two windows of the same machine the answer takes a moment; the folder
  both windows share is the channel, with no socket and no daemon.
- For a copy of another computer's session, `/take` asks the server. With that
  owner away there is nobody to ask, so the first `/take` only reports who holds
  it and since when; `/take yes` goes ahead.

## `/clear` — the screen, not the context

`/clear` empties the transcript on screen and leaves the conversation, its
context and its file untouched: the next turn still carries everything said
before. It is for a screen that has become unreadable, not a way to start over —
that is `/new`.

## `/compact` — a smaller history, same session

`/compact` summarizes the older part of the conversation and leaves the summary
as a marker in this same session, which carries on from there. Automatic
compaction does the same when the window fills, so `/compact` is the same
operation on demand.

- The marker says what happened and the size before and after:
  `Session compacted · summary · 183k → 42k tokens`.
- `/compact undo` undoes the last **emergency** compaction (the automatic one,
  and the useless ones right before it). Nothing is deleted from the file: the
  session goes back to its full history the next time it is loaded.
- While a turn is running, `/compact` in the terminal waits in the queue for the
  turn to end. The web chat has no queue for it: the order is refused while the
  conversation is answering, with «compact once it has finished»
  (`crates/blazer-server/src/main.rs`, `chat_order`).
- A read-only session (one owned by another window) refuses it and says so.

## What this page is not

It is not the reference for the other orders: [`commands.md`](commands.md) lists
all of them, the spending screen included. The token figures and the session's
portrait are in [`status.md`](status.md), and the keys of the TUI are in
[`tui.md`](tui.md).
