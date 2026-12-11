# Remote control: following a TUI session from the web

`/remote` puts a session that runs in your terminal on the web. The work never
moves: the agent, its tools and your files stay on your computer, and what
travels is the conversation as it happens. The server relays it and nothing
else — it calls no model and executes nothing for that session.

From the browser you can read the session, type in it, answer the permissions
and questions it is waiting on, change its permission mode and stop its turn.
Every order is applied on your computer as if you had typed it there.

## What it needs

Two things, and `/remote live` says so when one is missing:

- a server address in `[connection] server_url` of `blazer-client.toml`;
- an API token for that server, which `/login` stores in the credential store.

The connection mode may be `direct`; the relay still goes through the server, so
both have to be configured. Without them nothing is offered and the TUI answers
*"No server configured with a URL and a credential («/login»): nothing is
offered."*

## The orders

| Order | What it does |
|---|---|
| `/remote` | Says what is on: this session, the global setting, and whether the link to the server is up |
| `/remote live` | Offers **this session** while the TUI is open. Kept in memory: closing the TUI forgets it |
| `/remote keep` | The same, and a copy of the session is uploaded to the server at the end of every turn |
| `/remote off` | Stops offering this session |
| `/remote all` | A setting (`[remote] all = true` in `client.toml`): every session open now and every one you open later is offered |
| `/remote all off` | Clears that setting |
| `/remote folder [path]` | Where to continue a copy whose own folder is not on this computer |
| `/remote archive` / `/remote archive off` | Takes the server copy out of the list, or puts it back. Nothing is deleted |
| `/remote delete` / `/remote delete yes` | Deletes the server copy for good. The confirmation is the `yes` |

`/rem` is the same order. A session that is offered shows it in the status bar:
`remote: live` while the link is up, `remote: offline` while it is not.

Offering is also what makes a session a **peer** for your other computers: the
same announcement is the list another machine reads to say `oficina/fix-build`.
A session nobody is offering has no link for a message to cross, so it is not a
destination — see [`peers.md`](peers.md).

Only the owner of a session can offer it. A session you are reading because
another window has it is read-only here, and `/remote live` answers *"Another
window owns this session: here you can only watch it."*

## What the browser shows

A remote session appears in the web app's sidebar — the **Coder** tab, under
**On your computer** — with the computer's name and one of four states: *Idle*,
*Working*, *Waiting for permission*, *Waiting for an answer* — or
*Disconnected* when the TUI closed but a copy stayed behind.

The browser sends the ordinary orders of a chat, and the TUI applies these ones
(`App::remote_apply_order` in `crates/blazer-client/src/tui/app_remote.rs`):

| From the browser | On your computer |
|---|---|
| A message | A turn starts here, as if you had typed it. The TUI switches to that session, because a turn belongs to the session in front |
| Allow / Deny on a tool | The pending permission is answered |
| An answer to a question | The question is answered, if it is the one the session waits on |
| A permission mode: Ask, Edit, Auto, YOLO, Plan, Chat | The session's mode changes |
| Stop generating | The turn is stopped |

Anything else a browser sends for a remote session is ignored. When two
browsers answer the same permission or question, the first answer wins and the
second one is told *"already answered by another watcher"*.

A file attached from the browser rides inside the message, and only a message
that starts a turn carries one. With the session mid-turn, sending a file does
nothing and says why: the file stays in the box, and it leaves with the next
turn. The words typed with it stay too, so nothing of the message is lost.

## Live and with a copy

`/remote live` is a window onto a running process: the server keeps nothing, and
closing the TUI takes the session out of the list.

`/remote keep` adds a copy. The session folder is packed and uploaded right
away, and again at the end of every turn — `<id>/conversation.jsonl` and its
`assets/` — together with the conversation from the last compaction on. The copy
is an ordinary session on the server: it stays in the list when the TUI closes,
marked *Disconnected*, and it can be read. While its owner is away it cannot be
written: to keep working on it you take it, with `/take`, on the computer that
holds it.

Every upload carries the owner number the server gave this client. An upload
carrying an older number is refused — two computers never write the same
session — and the TUI stops uploading it: *"Copy not uploaded: … This session
stops being uploaded."*

## Taking a session over: `/take`

A session has one owner at a time. `/take` is the hand-over, and it has two
shapes.

**Another window of this computer.** The second window opened the session
read-only; `/take` there leaves a request in the session folder
(`blazer_core::session_take`), the owner stops its turn the way Esc stops it and
lets go of the lock, and the window that asked picks the lock up and re-reads
the transcript from disk. If the owner never answers, the TUI says so: *"The
other window is not answering. Close it to continue here."*

**Another computer.** The server asks the owner to let go. The owner stops its
turn, uploads the copy as it stands and answers, and the owner number moves;
from then on this computer writes the session. When the owner is not connected
there is nobody to ask: the first `/take` says which computer holds it and when
it last uploaded, and nothing moves until `/take yes`. With that yes, the
session continues here from the last thing that was uploaded — work the other
computer never uploaded stays there, apart, and `/fork` is how you keep it as a
session of its own.

`/take` takes one argument, `yes` (`si`, `sí` also work). The question it opens
(↑↓ to choose, Enter, Esc) is the same answer without typing it.

## Copies from other computers

`/sessions` lists the copies the server holds, under the sessions of this
computer. Opening one is read-only and says which machine wrote it and when it
was last uploaded; `/take` continues it here.

A copy names the folder it worked in. If that folder does not exist on this
computer, the TUI asks which one to continue in and never creates one:
`/remote folder <path>` with a folder that exists, or `/remote folder` to take
the project with the same name when there is one.

`/remote archive`, `/remote archive off` and `/remote delete` act on the server
copy, and only the installation that wrote it may run them. The web offers the
same two on a copy whose computer is not connected — *Archive copy* and *Delete
copy*, the second one asking first — and not on a live session, which is being
worked on.

## Where the pieces are

| Piece | Where |
|---|---|
| The owner's link, one connection for every offered session | `/ws/remote/owner` |
| One browser following one session | `/ws/remote/watch/{session_id}` |
| Taking a session from another computer | `POST /api/remote/take/{session_id}` |
| What an owner sends and receives | `remote_session.rs` |
| The orders, the copies and the hand-over | `crates/blazer-client/src/tui/app_remote.rs`, `crates/blazer-client/src/tui/app_local_take.rs` |

## See also

- [`peers.md`](peers.md) — sessions leaving messages for each other, and the
  `[peers] remote` policy that a message from another machine passes through
- [`connection-modes.md`](connection-modes.md) — what runs where
- [`web.md`](web.md) — the web app
