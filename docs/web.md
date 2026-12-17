# The web app

`blazer-server` serves a browser interface at `/`: the same agent, the same
memory and the same projects as the terminal, with a chat, a canvas, a code
runner, the coder jobs and the settings that used to live only in config files.
It is a SvelteKit app built as one page (`web/`, served from `web/build`, or
whatever `[server] web_dir` names), and every screen has an address of its own:
`/chat/<id>`, `/coder/<job>`, `/coder/remote/<id>` and `/ajustes/<section>`
(`web/src/lib/routes.ts`), so a reload comes back where you were and a screen
can be linked to. The root, `/`, is the way in: it opens the conversation you
had open and never stays in the address bar.

This page is the map: how to get in, what is on the screen, what each Settings
section does, and what the web chat can and cannot do.

## Getting in

`GET /api/auth/status` decides the first screen:

| Screen | When |
|---|---|
| **Create admin account** | The server has no account yet. Username, password, confirm — eight characters at least |
| **Sign in** | There is an account. Username and password |
| The app | A token that `/api/auth/me` accepts |

The token is a JWT, stored in the browser's `localStorage` and sent as
`Authorization: Bearer`, and as `?token=` on the two WebSockets. It lasts seven
days (`JWT_TTL_SECONDS`), and it is renewed while you work: the boot check calls
`POST /api/auth/refresh` and so does a tab that is being used, every half hour
while there are clicks or keys. A tab in the background, or one nobody has
touched for an hour, renews nothing — a forgotten tab is not somebody working.
Any `401` sends you back to the sign-in screen.

Logging out is **Settings → Account → Log out**, and it reaches the server:
`POST /api/auth/logout` puts that token on the store's list of revoked sessions,
in `accounts.json`, and every request is checked against it. The list prunes
itself as those tokens would have expired anyway. A copy of the token, taken
from a phone that was left behind, stops working too — which is the point.
Five wrong passwords from one address lock that address out for five minutes.

Accounts and API keys live in `~/.blazer/accounts.json`
(`BLAZER_ACCOUNTS_FILE`). Long-lived API keys — **Settings → Account → API
keys** — are for scripts and other clients, not for the browser.

**Settings → Account → Password** changes the account's password: the current
one, the new one twice, eight characters at least — the same rule the setup
screen asks. There is no recovery by mail, so a forgotten password leaves only
the file: stop the server, delete the accounts file it reads
(`~/.blazer/accounts.json`, or whatever `BLAZER_ACCOUNTS_FILE` names), and start
it again. With no store the server comes up in setup mode, as on the first day,
and the account is created again; the API keys that lived in that file go with
it. Nothing else is touched — conversations, projects and memory live in their
own folders.

## The screen

A sidebar and one pane.

- **The rail**, when the sidebar is collapsed, gives you a toggle, **New chat**,
  **Search sessions…**, **Projects** and **Coder**.
- **The sidebar** has two tabs, **Chat** and **Coder**, then the chat list:
  **New chat**, **New project** and **New agent** when you are on a server, the
  **Projects** and **Recent** lists, and a search box that takes plain text or a
  regular expression. A row offers *move to project*, *rename* and *delete* on
  hover. At the bottom: your account, the theme, the language (`ES`/`EN`) and
  the gear that opens Settings.
- **The chat** is the conversation plus the composer (*"Ask anything…"*),
  **Research** for a deep-research run, **More tools**, the canvas, attachments,
  the session's spending chip, **Margen** (*aside*, `/btw`) for a question asked
  off to the side, and **Incognito** for a conversation that is not saved. **Escape** stops a running turn; it also walks out of a full-screen
  canvas or closes a modal, first thing first.
- **The coder** tab is the autonomous lane: [`coder.md`](coder.md).
- **The canvas** is the panel beside the conversation, for HTML, Markdown, code
  and slides the agent writes. A deep-research document opens with four views —
  **Plan · Reasoning · Sources · Report** — instead of one markdown stream: the
  plan with its sub-question progress, the run's timeline (each phase with what
  the model said before the call, what it searched and the citations it
  produced), the source list, and the report. The section index and the exports
  (PDF, Word, Markdown) keep working on the report. After a reload the finished
  run's card is read back from `GET /api/research/{session_id}/cards` — the
  `card.json` each run keeps beside its `report.md`, which survives the
  retention sweep — and the report a chat message holds is matched to its card
  to reopen the four views; with no card, the report opens alone, as before.
- **Code blocks** of Python and JavaScript get a run button: JavaScript runs in a
  sandboxed iframe with no origin, Python in a Web Worker driving Pyodide, which
  ships with the app. **Escape** closes the panel and leaves the interpreter
  alive.

**`/btw`** — the margin — opens a small panel beside the conversation: it asks
the server to answer from a copy of this chat's transcript, and the panel holds
the answers. Nothing is stored: the margin is not a session, it never appears in
the list, and **Volver** (`Esc`, or a click outside) throws it away. It answers
with this chat's own provider and model, so a local model reads the slot whose
cache is already warm.

Keyboard, in full: **Enter** sends and **Shift+Enter** breaks the line (on a
touch keyboard the button sends); the slash menu takes ↑↓, Enter and Escape;
Escape closes a modal anywhere; and while nothing has focus, any printable key
focuses the composer and keeps the character — typing anywhere is the normal way
to answer. Two things it does not do: with a modal open the key belongs to the
modal, and while the agent is working the keyboard is how the turn is stopped,
so a letter does not pull focus into the box.

A browser notification opens `/?session=<id>&origin=<chat|remote|coder>`, and
the app strips the query from the address bar once it has read it.

## Settings

One modal, nineteen sections in four groups. Most of them write to the
**server**, so what you change here is what the other clients see; the few that
are this browser's own say so below.

| Group | Section | What it controls |
|---|---|---|
| Personal | **General** | Theme and language of this browser |
| Personal | **Commit signature** | Whether commits Blazer makes carry Blazer as author with you as co-author, or only your name |
| Personal | **Notifications** | Browser notifications when a session needs you or finishes a turn |
| Personal | **Personalización** | Who you are and how you want to be answered — nickname, occupation, instructions, about you, and four tone axes (warmth, enthusiasm, emoji, structure). It goes into the prompt of every conversation, from its next turn |
| Personal | **Diseño** | Accent colour, where the model is chosen, the shape of the answers, text size |
| Personal | **Memoria** | The server's memory files by scope: read, create, edit, move between scopes, delete |
| Personal | **Skills** | Whether the agent may use its skills at all, and the list it has |
| Personal | **Archivos** | Everything stored on the server: uploads and what the agent published, by project and by conversation |
| Integraciones | **Connectors** | Blazer's own connectors and the MCP servers, one switch each ([`built-in-connectors.md`](built-in-connectors.md)) |
| Integraciones | **Permissions** | The permission mode of this chat, and your `deny` / `ask` / `allow` rules ([`permissions.md`](permissions.md)) |
| Integraciones | **MCP** | The MCP servers: connect, disconnect, restart, sign in, remove, add, and the catalogue |
| Modelos | **Providers** | The providers, their endpoints, their keys and their models, with a catalogue and **Añadir con ayuda**. **Fichas de modelo** offers one model under several names, each with its own text or LoRAs ([`providers.md`](providers.md#model-variants-modelvariants)) |
| Modelos | **Routing** | The active provider and core model, the oracle, the `auto` mode's reviewer and its threshold, and the vision, OCR and title routes |
| Modelos | **Deep Research** | The helper roles, the budgets, and how web results are filtered and read |
| Modelos | **Capabilities** | What the server can do, the models each route resolved to, the web-search keys and the diagnostic |
| Modelos | **Generation** | The paid image and video models, added by their fal id |
| Cuenta | **Connection** | The server URL and the API token this browser uses |
| Cuenta | **Costs** | The spending ledger: conversations, calls, tokens and cost, with a CSV download |
| Cuenta | **Account** | The password, signing out, the API keys, and their revocation |

The section names in *Diseño*, *Memoria*, *Skills*, *Archivos* and **MCP**, the
four group headings, and several labels and hints inside **Routing** are still
only in Spanish; the rest of Settings is translated.

What the settings write, and where:

| Setting | File on the server |
|---|---|
| Providers and the active route | `providers.json`, `routes.json` |
| Permission rules | `permissions.json` (plus each project's `.blazer/permissions.json`) |
| Connector switches | `connectors.json` |
| MCP servers | `mcp.json` |
| Skills switch, commit signature, research, generation models | `skills-settings.json`, `coauthor-settings.json`, `research-settings.json`, `generation-models.json` |
| The starred models of the chip | `model-favorites.json` |
| Accounts and API keys | `accounts.json` |
| Memory | the server's memory directories, by scope |

All of them live in `~/.blazer` on the server, or wherever `BLAZER_HOME` points;
most have a `BLAZER_*_FILE` variable of their own. What the browser keeps for itself is
the connection (server URL and token), the language, the design preferences, the
draft and list of chats, the notifications switch, and the theme. The theme is
saved like the rest of them: a reload brings back the one you chose.

The chat's permission mode and its model-provider pair are not the browser's.
Since lote 192 the server stores them with the conversation
(`GET`/`POST /api/sessions/<id>/prefs`), so the same chat opens in the same mode
on the phone; the tab only keeps a cache of the last answer it saw, to paint
something before the server replies.

The **starred models** of the chip are the person's, not a browser's either:
`GET`/`PUT /api/model-favorites` keeps them in `model-favorites.json`, so the
same favourites come up on the phone and on a second computer. The browser's
`localStorage` holds the last list it saw, to paint the menu before the server
answers, and the first browser that finds the server with no list uploads the
one it remembers — the list nobody had to star again.

A conversation starts in **`auto`**, the mode the terminal calls by that name
([`permissions.md`](permissions.md)), and it starts there every time: a new chat
takes nothing from the one that was open before (11-12). The chat's tools run
inside the runner's jail, so a write there does not ask — the sandbox is the
containment — and since 13-12-2026 a small write that leaves the session's
workspace does not ask either, because the grade is about what the call does and
not about the folder (`Medium`). What still does: a delete, a move that takes a
file away from outside, and anything else `High`, which goes to the reviewer —
or to you when the server has none.
The chip in the composer shows the mode and changes it; `/mode` does the same from
the keyboard, and Settings → Permissions repeats it. What you pick is saved with
that conversation, so reopening it brings its own mode back. A mode saved in a
project's agent file is only the default for a turn that names none: what you
choose here wins.

## What the web chat can do

The web chat is a **chatbot with a sandbox**, not a coding agent. It runs in
`blazer-server`, and its tool list is an allowlist picked for `surface = web` and
`workload = chat` (`available_host_tools_json` in `host_capabilities.rs`):

- **Files** only inside its own session workspace: `repo/`, `artifacts/`,
  `scratch/` and `logs/`, enforced by `HostPathPolicy`. A Jupyter notebook
  (`.ipynb`) is read cell by cell and changed only with `notebook_edit`; its
  card shows the cell and its code as a diff.
- **Commands** only through `workspace_exec`, which runs in `blazer-runner`'s
  bubblewrap jail. There is no `Bash` and no `Git` in the list.
- **The server's integrations**: web search and fetch, YouTube, storage,
  contacts, GitHub, Figma and mail; memory, skills, knowledge, the canvas, the
  artifacts and the plan tools.
- **Money-spending models** — image and video generation — with a card that
  asks first.

For real files, a real shell and git on your own machine there is the terminal,
and for autonomous coding there is a coder job. Both are described in
[`connection-modes.md`](connection-modes.md).

### Questions with a drawing

When the agent needs a decision it asks with `ask_user`: one to four questions in
one call, each with a short header, two to four options and a line saying what
each one means. The card says where the question sits in the call («2 de 3»),
and the answers reach the model together once you have answered them all. A
question that takes several answers draws checkboxes and a **Send** button; any
other is answered with one click, and what you type in the composer is an answer
too.

An option may carry a **preview** of what it means — a layout, a piece of code, a
diagram, real colours and type — and the drawing of the option under the pointer
is the one on the right of the list (below it on a phone). A text drawing is
shown as it was written, in a fixed-width column. An HTML drawing is a **page of
its own**, in a frame with `sandbox=""`: no scripts, no forms, no access to this
page or its storage, and a document that carries its own CSP (`default-src
'none'`), so it can reach neither the network nor an image on a server. It is
capped at 32 000 characters and at 24 lines of height. The web tab is what
tells the model it can paint HTML; the terminal tells it text only, so nothing
is spent on a drawing that nobody would see.

## Dictation by the server

A TUI in server mode can dictate **through the server**, with the server's own
Parakeet or its own Mistral key (design of 07-12, row 137 and decision b). The
same endpoint is what the web's dictation and voice-to-voice will use, so it
speaks a protocol and not Rust:

| Route | What it is |
|---|---|
| `POST /api/audio/transcribe` | one phrase: `{"audio": "<base64>", "format": "pcm16"\|"wav", "session": "…"}` → `{"text", "ear", "ms"}` |
| `GET /api/audio/transcribe/stream` | the same, as a WebSocket: `{"type":"open","language":"es","session":"…","partials":true}`, then `{"type":"chunk","pcm":"<base64>"}` while the person speaks, then `{"type":"end"}` |

The socket answers `{"type":"partial","text":"…"}` **while the phrase is still
being said** when the engine can stream (Voxtral realtime), and always
`{"type":"done","text":"…","ear":"parakeet"\|"api","ms":N}` or
`{"type":"error","message":"…"}` at the end. A batch ear (Parakeet) answers the
phrase whole: the protocol carries partials, the engine decides whether it has
them.

One `speech worker` serves every client and every phrase — it is serialised
because speech.cpp answers one at a time — so the second phrase of the second
client does not pay a model load. With no Parakeet on the server and no key, the
answer is a **503 that names what is missing**, never a silent CPU decode.

**The key does not have to be typed again.** With no key in the environment, the
ear hears with the key of the first **Mistral provider** the server already has
configured — the ones it uses for chat and for `/v1/audio/speech` — and dials
that provider's `base_url`. A configured provider counts as Mistral's when it
says so: its id, the dialect it declares, the variable its key is read from, or
an address of `api.mistral.ai`. With more than one, the first in the server's
own order wins, and the startup log names it (`Server ear: api, with the key of
provider \`cloud-1\``) and never prints the key. The provider is read again for
every phrase, so a key edited on the web is the ear's on the next phrase, with no
restart. `BLAZER_AUDIO_API_KEY` or `MISTRAL_API_KEY`, when they are there, still
decide, and `BLAZER_AUDIO_API_BASE` travels with them.

Configuration is the environment: `BLAZER_AUDIO_EAR` (`auto` by default,
`parakeet` or `api`), `BLAZER_AUDIO_SPEECH`, `BLAZER_AUDIO_MODEL` (default
`$BLAZER_HOME/dictation/parakeet.gguf`), `BLAZER_AUDIO_DEVICE`,
`BLAZER_AUDIO_API_MODEL` (`voxtral-mini-transcribe-realtime-3` by default),
`BLAZER_AUDIO_API_BASE`, `BLAZER_AUDIO_API_KEY` and `MISTRAL_API_KEY`,
`BLAZER_AUDIO_LANGUAGE` (`es` by default). `auto` is Parakeet when the files are
here and the provider when they are not. What the server pays for lands in its
own ledger in minutes, with surface `server`.

### In the web's composer

There is **one microphone**, and what the recording becomes is chosen when you
finish speaking: **To text** writes the words in the box, where the cursor was;
the other two exits are a [voice note](#voice-notes) and only show up when the
chat's model hears. The button is there when either thing is possible —
`/api/capabilities` says which ear the server has in `dictationEar`
(`parakeet`, `api` or null) — so any model can be dictated to.

- **Dictation never sends.** The words are yours to read and correct first.
- **A failure keeps the recording.** The box says it could not be done and
  offers **Try again**, which asks only for the part that is missing; nothing has
  to be said twice.
- **It belongs to the chat it was said in.** Switching chat while it is being
  heard leaves the words in that chat's draft.
- **Long takes go in pieces** of 30 seconds at most, cut at the pauses
  (`$lib/dictation`), up to the ten minutes of a recording.
- **With `api`, the voice leaves the house**: the button's tooltip says so, and a
  notice does the first time.

## Voice notes

When the model chosen for the chat admits audio, the same microphone (in the
toolbar, and in the mobile *More tools* menu on a phone) can send a voice note:
an **audio attachment**. It is not dictation: nothing is transcribed, and the
model receives the sound as `input_audio`, like any uploaded recording.

- **Stop keeps it, the arrow sends it.** While it records, the sound wave takes
  the place of the text box and the tools step aside. There are three exits:
  the square stops and leaves the note in the box as an attachment, so one can
  go on writing; the arrow uploads it and sends the message at once, with
  whatever was written; the cross leaves nothing (**Escape** too). Changing chat
  mid-recording cancels and releases the microphone. A failed upload sends
  nothing, says so, and keeps what was written.
- **The wave is drawn against the loudest sound of the take**, so a quiet
  microphone still shows that it hears. It is only a picture: if the browser
  cannot measure, the line stays flat and the note is recorded all the same.
- **The note is prepared in the browser** (`$lib/voiceNote`): mono WAV at
  16 kHz and 16 bits — the same shape the server's `audio_convert` produces —
  with the leading/trailing silence trimmed leaving ~0.2 s, and the level raised
  when it comes in quiet (the 99.9th percentile of the absolute value to 50 %;
  never lowered, never clipped, silence never amplified). No voice, or under
  ~0.3 s, is refused with a sentence instead of an empty file. The cap is
  10 minutes, the server's own: reaching it stops and leaves the
  note attached.
- **One audio per message.** With an audio already in the box only **To text** is
  offered; without an ear on the server the button is disabled and its tooltip
  says why.
- **Secure pages only.** Browsers give the microphone on `https` or
  `localhost`; without `navigator.mediaDevices` the button is disabled and says
  so, and a denied permission or a missing device each get their own sentence.
  The microphone is released (`track.stop()`) on every exit: finish, cancel,
  failure and leaving the screen.

## What it does not do yet

- **A provider's key or endpoint cannot be changed after it is created.** The
  key field exists only in the form that adds a provider; the AI config designer
  is the other way in.
- **The memory editor cannot create a file**, and **a skill cannot be opened** —
  the list is read-only on purpose.
- **No user management**: one admin account, and API keys.
- **The Costs section needs the server's ledger**; with the ledger off it says
  so. The account balances it shows are the server's, read from
  `GET /api/accounts` when the section is opened: the keys never leave the
  server, and a provider that publishes no balance says «no lo dice».

## See also

- [`install.md`](install.md) — how the server and its web app are installed
- [`connection-modes.md`](connection-modes.md) — what runs where
- [`permissions.md`](permissions.md) — the rules this page writes
- [`remote-control.md`](remote-control.md) — the sessions of a terminal, followed
  from this browser
- [`built-in-connectors.md`](built-in-connectors.md) — the Connectors section
- [`coder.md`](coder.md) — the Coder tab
