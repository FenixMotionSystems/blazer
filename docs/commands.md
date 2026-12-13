# Slash orders

Every order the TUI knows starts with `/`. There are 57 of them, in one table
(`COMMANDS`, in `crates/blazer-client/src/tui/utils.rs`), and each row has the
handler it runs: an order that is listed works, and there is no second list to
drift from it.

## How a line becomes an order

- **The first word decides.** `/model provider/model-name` is the `model` order
  with `provider/model-name` as its argument; the rest of the line is passed
  through as typed.
- **Typing `/` opens the autocomplete.** One row per order: its name, its short
  spelling and what it does, filtered on what follows the slash (the short
  spellings and the aliases count too). `↑` `↓` walk it, `Tab` completes the
  highlighted name into the input with the arguments still editable, and `Esc`
  closes it without touching what you wrote.
- **A near miss is answered first, and sent when you insist.** `/mdoe auto` gets
  "did you mean `/mode`?" instead of a turn, and the line stays in the composer:
  pressing `Enter` again with that same line sends it to the model as typed, and
  any other line in between starts the suggestion over. Both the TUI and the web
  composer work this way. A line that resembles no order at all — including
  a path such as `/etc/hosts` — goes to the model as ordinary text.
- **Every order also has its short spelling** (`/st` for `/status`), and a few
  have aliases (`/resume` for `/sessions`, `/revert` for `/rewind`).
- **`/help` is the same table on screen**: type to filter, `Enter` reads an
  entry, `Ctrl+E` runs the order it describes.

## What happens while the agent is working

| Class | Behaviour | Orders |
|---|---|---|
| Immediate | Runs at once; it only touches the screen, a picker or local settings | most of them |
| Waits for the turn | Goes into the queue and runs when the turn ends | `/compact`, `/mcp`, `/rewind`, `/fork`, `/link`, `/sync`, `/workspace` |
| Waits, but drains early | Queued, and taken out of the queue while the turn still runs | `/login`, `/context`, `/maxoutput`, `/toolmode` |

The status bar shows `N queued` with the queue's own keys while anything waits.
`/compact` goes in at high priority so it runs first when the turn ends.

A handful of orders only change what the **next** turn is built with, because the
agent is rebuilt per turn: `/model`, `/effort`, `/provider`, `/server` and
`/toolmode`. They say so when they answer.

## The orders

`⟨…⟩` is an argument. "Needs a server" means the order talks to `blazer-server`
and reports what it could not reach when there is none.

| Order | What it does | Notes |
|---|---|---|
| `/clear` `/c` | Clears the transcript on screen; the agent keeps its context | |
| `/new` `/n` | Starts an empty conversation, in its own panel | |
| `/sessions` `/ls` `/resume` | Opens the picker of saved sessions | see [`sessions.md`](sessions.md) |
| `/compact` `/cmp` | Folds the old part of this conversation into a summary | `/compact undo` |
| `/rewind` `/rv` `/revert` | Goes back to a message, and to the files if you want | |
| `/fork` | Copies this conversation into a new session | `/fork ⟨title⟩` |
| `/btw` | Asks a question off to the side, in a copy that is thrown away on the way back | `/btw ⟨question⟩`, `Esc` |
| `/take` | Takes over a session this window only reads | `/take yes` |
| `/mode` `/m` | Change the session's permission mode, or open the picker. `Shift+Tab` turns the same wheel without opening anything | `ask`, `edit`, `auto`, `yolo`, `plan`, `chat`; the wheel is `ask → edit → auto → yolo → plan` |
| `/permisos` `/perm` `/permissions` | Your deny / ask / allow rules | below |
| `/dictation` `/dic` `/dictado` | Dictation: speak and the text lands in the box, unsent | `on`, `off`, `local`, `api`, `server`, `retry`, `key`, `doctor`; see [`tui.md`](tui.md#dictation) |
| `/model` `/lm` | Change this session's model | `⟨model⟩`, next turn |
| `/models` `/mods` | Pick a model per workload: main agent, subagents, titles, review… | |
| `/effort` `/e` | The model's thinking effort | `⟨level⟩`, next turn |
| `/generation` `/gen` | Image and video generation tiers: Ember, Bolt, Blaze | `/gen key [service]` |
| `/context` `/ctx` | Show or declare the model's context window | `⟨tokens⟩` |
| `/maxoutput` `/mo` | Show or declare the model's max output | `⟨tokens⟩` |
| `/toolmode` `/tm` | Native or text tool calling, why, and force it | `native`, `text`, `auto`; next turn |
| `/provider` `/p` | Opens the providers picker | `⟨id⟩`, next turn |
| `/apiformat` `/af` | `openai` or `anthropic` | |
| `/key` `/k` | Stores an API key privately, shown as dots. A built-in connector's id files it where that connector reads it (`/key github`, `/key figma`) | `/key fal` |
| `/exa` | The Exa API key: set, clear, status | |
| `/search` `/s` | Web-search provider and tier | needs a server |
| `/probe` `/pb` | Asks the provider its prices and measures a call | |
| `/server` `/srv` | Server or direct mode, and where it points | `on`, `direct`, `⟨url⟩`, `access ⟨id⟩`; next turn |
| `/login` | Logs into `blazer-server` and stores the token | needs a server |
| `/link` | Links this folder to a server project | needs a server |
| `/sync` | Sessions with the linked project: `list`, `pull`, `push` | needs a server |
| `/workspace` `/ws` | Lists the runner's workspaces, or `attach ⟨id⟩` | needs a server |
| `/remote` `/rem` | Follow this session from the web without moving the work | `live`, `keep`, `off`, `all`, `folder`, `archive`, `delete` |
| `/peers` | Messages other machines left here, waiting for your yes | `accept [id]`, `reject [id]` |
| `/deck` `/dk` | Publishes this TUI's sessions for the Deck | `on`, `off` |
| `/tools` | The switches, in one panel | `computer-use`, `browser`, `script`, `extras`, `thinking`, `coauthor` |
| `/computer-use` `/cu` | Computer-use tools: screenshot, mouse, keyboard | this session; `blazer --computer-use` opens it for the sessions a start begins |
| `/browser` `/br` | Browser tools: the agent's browser, Chromium over CDP or Firefox, Edge and Safari over WebDriver BiDi | this session; `choose [id]` picks the installed browser and remembers it; `blazer --browser` opens the door for the sessions a start begins |
| `/script` `/scr` | Code mode: the model writes a script that calls the tools (`run_script`) | this session; off by default; headless: `blazer run "…" --tools script` |
| `/thinking` `/t` | Shows or hides the thinking block | |
| `/coauthor` | Signs commits as Blazer | `on`, `off`; on by default |
| `/extras` `/ext` `/conectores` `/connectors` | Blazer's own connectors, each on or off | `/extras ⟨id⟩ on`, or `off` |
| `/mcp` | The MCP hub: picker, registry, one server at a time | `add`, `remove`, `reload`, `connect`, `disconnect`, `restart`, `login`, `resources`, `prompts`, `file` |
| `/agents` `/ag` | Agent profiles: list, create, delete | `/agents new`, `/agents delete ⟨name⟩` |
| `/skill` | The skills Blazer proposed in this session | `yes`, `no`, `yes ⟨id⟩` |
| `/skills` | The family: `pending`, `on`, `off` | |
| `/sk` | The master switch for skills | `on`, `off` |
| `/goal` `/g` | An objective the agent works toward until it is met | below |
| `/ask` `/a` | Asks an agent profile a question through a sub-agent | below |
| `/review` | Has a model read the repository's current diff | below |
| `/todo` `/todos` | The project's todo lists | below |
| `/matrix` `/mx` | Replays the startup Matrix rain for two seconds | |
| `/attach` `/att` | Attaches an image from the clipboard or a path | below |
| `/status` `/st` | The session's portrait: context, windows, cache | [`status.md`](status.md) |
| `/cost` `/spend` | The spending screen | `/cost csv [all] [path]` |
| `/usage` `/uso` | This sitting's spend and the subscription windows | |
| `/recap` `/rc` | Where you left off, written by this session's model | |
| `/theme` `/th` | Colour theme; with no argument, a picker with live preview | `/theme ⟨name⟩` |
| `/lang` `/language` | The interface language | `en`, `es` |
| `/help` `/h` `/?` | This reference, on screen | |

## The families

An order typed every day keeps its own name. The rarer spellings group under it,
and inside a family a subcommand reaches exactly the same handler as the order's
own name: `/model effort high` **is** `/effort high`.

| Family | Subcommands |
|---|---|
| `/compact` | `undo` |
| `/model` | `models`, `effort`, `context`, `maxoutput`, `toolmode`, `generation` |
| `/provider` | `provider`, `apiformat`, `key`, `search`, `exa`, `probe` |
| `/server` | `server`, `login`, `link`, `sync`, `workspace` |
| `/status` | `status`, `usage`, `cost`, `recap` |
| `/skills` | `pending` (the proposals), `on`, `off` (the switch, `/sk`) |
| `/tools` | `computer-use`, `browser`, `script`, `extras`, `thinking`, `coauthor` |

A family typed on its own never becomes a message for the model: it lists what
it holds, or opens its panel. A word that is not one of its subcommands gets
that list back instead of being sent — except in `/compact`, `/model`,
`/provider`, `/server` and `/status`, whose orders take a free-form argument, so
a second word is passed through to them (`/model provider/model-name`).

There is no `/session` family: `/ses…` completes to `/sessions`, the picker.

## The work orders

### `/goal ⟨objective⟩`

The objective becomes the thing the turn works toward, and the agent is told to
keep going until it is verifiably met. It also takes hard conditions — commands
that have to pass — and checks; that is the agent's job, not something you type.
`/goal` alone reports the active goal, how long it has been running, its checks
and its last reason; `/goal clear` (also `stop`, `off`, `cancel`) removes it.

**Activating one asks you, in every mode.** The card is the moment you agree to
a work order that will not stop until its contract is met, so `auto` and `yolo`
show it too (decided 11-12). A sub-agent cannot activate one: it has nobody to
ask, and the loop is yours to agree to.

### `/ask ⟨profile⟩ ⟨question⟩`

Asks a saved agent profile a question without writing the tool call yourself:
the order sends a message telling the agent to hand the question to that profile
through `sub_agent` and to summarize the answer. The profile is one from
`/agents`; the [sub-agents guide](guides/subagents.md) explains what a child may
and may not do.

### `/review`

Reads the repository's current diff and has a model write about it, in the chat,
as an ordinary answer of the conversation — so the next turn can say "fix the
second finding" and know which one. The diff is the working tree's: unstaged,
staged and the names of untracked files; with a clean tree it reviews the last
commit. Nothing runs the agent loop, and the model is the one pinned for review
in `/models`, or this session's.

### `/todo`

The project's todo lists, each with an id (`L1`, `L2`…), either free or held by
a session. `/todo` (or `/todo list`) shows them and who holds each;
`/todo release` lets go of this session's, `/todo release L3` of any list — for
instance one a session that died still holds; `/todo delete L3` removes it for
good.

### `/permisos`

With no argument, the rules in place, in a picker: choosing one changes which
list it is in. With arguments, the same thing from the keyboard:

```
/permisos deny|ask|allow ⟨rule⟩
/permisos project deny|ask|allow ⟨rule⟩
/permisos remove ⟨rule⟩
```

A rule is a tool name (`web_fetch`) or a name with a pattern
(`bash(git push*)`, `write_file(secrets/**)`). Without `project` the rule goes to
your own file and applies everywhere; with it, to the repository and only there.
The rules sit above the session mode — see [`permissions.md`](permissions.md).

### `/attach ⟨path⟩`

Attaches an image, audio or video file to the next message: up to 36 MB, since
the file travels whole inside the request. With no argument it takes the
clipboard. It refuses anything else on purpose: another kind of file is cited
with `@`, which carries its text, or opened by the agent with its own tools.

Those keys, and what a paste or a citation does, are in [`tui.md`](tui.md).

### `/btw ⟨question⟩`

The margin: Codex's side conversation, in this window. `/btw` copies this
conversation — its transcript, as it stands — into a folder of its own under the
system's temp directory and puts the copy in front of you. The copy answers with
the conversation in hand because it *is* the conversation, up to that point; and
what came along is reference material, not a task. That is said in the copy's own
system prompt, in the language of the conversation, never as a message you can
scroll past or delete with `/clear`: read files and search, yes; change anything
only if you ask for it inside the margin, with this session's permission mode.

Ask as many questions as you like: `/btw ⟨question⟩` asks one right away, and a
plain message goes to the margin while it is on screen. `Esc` — or `Ctrl+C` —
goes back and throws the copy away. Nothing of the margin reaches the main
conversation: not its transcript, not its context, not the session list. One
margin at a time, because two copies of one conversation answer from two states
of it.

With a local model the margin rides in the main conversation's llama-server slot
— its request names the session it came from, so the prefix that is already in
the KV cache is the prefix it reads, and the main conversation rereads nothing
when you come back. One slot is one generation at a time: whoever is answering
finishes first, and the line under the composer says the main is waiting. On a
provider over the API they run in parallel. `/fork` is the other thing: that copy
is a session of its own and stays — and typed *inside* the margin it is how you
keep one: the copy becomes a session of the folder the conversation came from,
with everything said in the margin.
