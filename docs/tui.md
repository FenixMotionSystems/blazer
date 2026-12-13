# The TUI: keys, mouse, paste

Blazer's terminal UI is one screen with four parts and a stack of modals on top:

- **The top bar** — the session's title, its permission mode, the tail of the
  folder it runs in, and on the right what this conversation has spent, the
  plan windows, and the context meter with its figures.
- **The transcript** — the messages, the tool calls with their results, the
  thinking blocks and the compaction markers.
- **The composer** — where you type, with a count of attached files above it
  and, just below it, one short line with the session's mode and the key that
  turns it.
- **The status bar** — what is happening, and the keys that matter in that
  state, most useful first.

The same table of keys is inside the app: `/help` (`/h`, `/?`) opens it, and it
filters as you type, so `/help paste` answers "which key pastes an image here".

## Typing and sending

| Key | What it does |
|---|---|
| `Enter` | Sends the message; with a picker or a menu open, chooses the highlighted row |
| `Shift+Enter`, `Ctrl+J` | A line break inside the message |
| `\` then `Enter` | The same line break, for terminals that send a plain Enter for Shift+Enter |
| `Ctrl+Enter` | Sends "now": the message waits in the queue and the agent reads it at the next safe step, without cutting the turn |
| `Ctrl+Shift+Enter` | Steers: cancels the current turn and sends the text as a direction change |
| `!steer ⟨text⟩`, `!reminder ⟨text⟩` | The same two things typed as a prefix, which always works |
| `↑` `↓` | Move inside what you are writing; past the top and the bottom, the message history |
| `Ctrl+R` | Reverse search of that history: type, `Ctrl+R` or `↑` older, `Enter` accept, `Esc` give the draft back |
| `Ctrl+S` | Parks the message and empties the box; with the box empty, brings back what was parked |
| `Ctrl+↑`, `Ctrl+↓` | Scroll the transcript one line |
| `PageUp`, `PageDown` | Scroll the transcript a page |
| `Tab` | Completes the highlighted `/` order or accepts the highlighted `@` file |
| `@` | Lists the project's files: an image is attached, another file is cited, and what you pick has its marker written into the message |
| `Ctrl+V` | Paste: text wins, and an empty text falls through to the clipboard image |
| `Alt+V` | Attach the clipboard image, whatever else the clipboard carries |
| `Ctrl+A`, `Ctrl+X` | Select all, cut |
| `Ctrl+Z`, `Ctrl+Y` (or `Ctrl+Shift+Z`) | Undo, redo |
| `Ctrl+W`, `Ctrl+Backspace` | Delete the word before the cursor |
| `Ctrl+Delete` | Delete the word after the cursor |
| `Ctrl+←`, `Ctrl+→` | Move the cursor word by word |
| `Shift`+arrows, `Shift+Home`, `Shift+End` | Select text |
| `Home`, `End` | Start and end of the message |
| `F2` | A prompt that appeared while you were typing takes the keyboard now, instead of waiting for you to pause |

A prompt never steals a keystroke mid-sentence: one that appears while you are
typing waits about two seconds after your last key, and `F2` ends the wait. Enter
that arrives in that window is yours, not an approval.

**`Ctrl+S` parks the message**, Claude Code's `chat:stash`: what is in the box
goes aside whole — the cursor where it was, the images and the cited files —
and the box is empty for the next thought. The
message you send instead leaves, and the parked one comes back on its own, with
its cursor. One slot per session: `Ctrl+S` on an empty box brings it back early,
and parking a second message replaces the first and says so. The composer's
title carries a short `· parked` mark while something waits. The key arrives as
`0x13` in every terminal: raw mode turns off the flow control (`XON`/`XOFF`)
that would otherwise keep it for itself.

## Dictation

`Ctrl+Space` (or `Alt+M`, see below) turns dictation on: you speak and the text
lands **in the box, at the cursor, and stops there**. It never sends itself — you
edit it, mix it with what you were typing, and send it with `Enter`.

| Key or order | What it does |
|---|---|
| `Ctrl+Space` | Starts listening; pressed again, stops. `Alt+M` does the same when `[dictation] key = "alt+m"` is in `client.toml` — on Linux, IBus often keeps `Ctrl+Space` for changing input method |
| `/dictation` `/dic` `/dictado` | The same on and off; `on`, `off`, `local`, `api`, `server`, `retry`, `key ⟨ctrl+space\|alt+m⟩`, `doctor` |
| `Esc` while it listens | Cancels the dictation and gives the box back exactly as it was |
| `Esc` just after it ends | Takes out only what the dictation added, and leaves the rest of the draft. If the dictated text was edited by hand, nothing is deleted and the footer says so |
| `Ctrl+Z` | The same undo, because the dictation is one edit like any other |

What the footer says, and why it matters:

| State | The line |
|---|---|
| Opening the ear | `preparing the local ear…` |
| Listening | `● recording 0:03 ▁▂▅··· · Ctrl+Space to stop` — a level meter, the seconds and the key |
| Waiting for the text | `· transcribing…`, and the words heard so far painted in the box in grey when the ear streams |
| It ended | `dictated: 9 words · Esc to undo`, or the reason: `stopped: 60 s without hearing you`, `no microphone found`, `local dictation is not ready: the model is missing (⟨path⟩)` |

### Which ear hears you

Three, chosen with `/dictation` or `[dictation] ear` in `client.toml`, and
remembered: the choice survives the session.

| Ear | What hears you | What leaves the machine | What it costs |
|---|---|---|---|
| `local` (the default) | **Parakeet TDT 0.6B v3** through speech.cpp, one `speech worker` process kept alive for the session and closed after five idle minutes | nothing | 0 € |
| `api` | **Voxtral** with *your* key: realtime over a WebSocket (the phrase is sent when it closes, and its words show up in the box in grey while it is transcribed) or Mini Transcribe by file | the audio of each phrase, to Mistral | 0,008 $/min realtime, 0,0035 $/min by file |
| `server` | the `blazer-server` this TUI is connected to, which transcribes it with its own Parakeet or its own key (only in server mode) | the audio of each phrase, to your server | 0 €, or what the server pays |

The first time the voice leaves the machine — `api` or `server` — a notice says
who hears it, and it says it once, not on every phrase. The local ear says
nothing because nothing leaves.

A phrase that fails on the way is **not lost**: the last ten minutes of audio
are kept in `$BLAZER_HOME/dictation/last.wav`, the notice says so, and
`/dictation retry` sends that same audio again — through the file model when the
ear is the `api` one, because a socket is what usually died. Nothing is
re-recorded and nothing you typed is touched.

Where the binary, the model and the key are looked for is
[`configuration.md`](configuration.md#dictation); `/dictation doctor` answers for
the ear that is chosen and `blazer doctor` says what is missing, by name.

## Answering the agent

| Key | What it does |
|---|---|
| `1`, `2`, `3` | A tool approval: allow once, allow for this session, deny |
| `1` … `9` | A question with options: answer with that option's number |
| `↑` `↓` | Move the highlight of the question or of the approval |
| `Enter` | Answer with the highlighted option, or send the denial's reason |
| `Space` | A question that takes several answers: tick or untick the highlighted option |

### Questions with a drawing

`ask_user` asks one to four questions in a single call — each with a short
header, two to four options and its own sentence saying what each option means.
When the call asked several, the card says which one you are on («2 de 3») and
the answers travel to the model together, once you have answered them all.

An option may carry a **preview**: a character drawing that explains it (a
layout mockup, a piece of code, a diagram, a configuration). The drawing of the
option under the keyboard is painted to the right of the list when the terminal
is at least 90 columns wide, and below the options when it is narrower. The two
columns are measured in cells, not in characters, so a wide letter or an emoji
does not push the drawing out of line.

The terminal paints **text** previews only, and it says so to the model when the
agent starts, so no tokens are spent on a page this screen cannot show. If an
HTML preview arrives anyway, the card says in one line that the web shows it
instead of dumping markup. A question that takes several answers never carries
a preview, the same rule Claude Code uses.

## The turn, the queue and the panes

| Key | What it does |
|---|---|
| `Esc` | Stops the turn in progress: the agent is cancelled and what you had queued goes out now, in its order, as if the turn had ended by itself. The first message leaves at once and the rest keep their place in the queue; nothing comes back to the box — `Ctrl+T` and `Ctrl+Shift+T` are still there for the message you want to edit first |
| `Alt+↑` | Moves the topmost queued message between "at the end of the turn" and "now" |
| `Ctrl+T` | Brings the next queued message back into the box to edit it |
| `Ctrl+Shift+T` | Brings every queued message of yours back into the box, in the order they would have left |
| `Alt+W` | The sub-agent grid, and back to the coordinator |
| `Alt+0`, `Alt+1` … `Alt+9` | Jump to the coordinator, or to that sub-agent |
| `Tab`, `Ctrl+Tab` | Move focus between the sub-agent panes; `Ctrl+Tab` also walks them full screen. `Alt+→` and `Alt+←` do the same, for terminals that keep `Ctrl+Tab` for their own tabs |

The queue keys are the ones the status bar names while something waits: a
message or an order that arrived during a turn is not lost, it is shown as
`N queued` and can be edited or promoted before it leaves.

## The screen, when there is nothing to type

| Key | What it does |
|---|---|
| `Esc` | Dismisses the newest toast; then closes the open menu or popup; then removes the last attached file; with the box empty and a swarm on screen, pauses the swarm |
| `Esc` twice on a written message | Cleans the box, leaving an undo behind: one press only arms it |
| `Ctrl+C` | Copies the selection; with nothing selected, asks to leave — a second press within two seconds leaves |
| `Ctrl+L` | Repaints the screen, the way every terminal program does |
| `Shift+Tab` | Turns the wheel of the session's mode: `ask → edit → auto → yolo → plan → ask…`. In a modal, a list or a form it keeps its old job and goes back one row or one field |
| `Ctrl+M` | The permission-mode picker |
| `Ctrl+Shift+N` | A new session, next to the others |

Leaving prints the command that reopens the session: `blazer --resume <id>`.

## Pickers and modals

Every filterable list behaves the same way — the model picker, the effort
picker, the providers, the sessions, the MCP hub, the themes, the agent profiles
— and so does `/help`:

| Key | What it does |
|---|---|
| type | Filters the list; the box takes a regular expression |
| `↑` `↓`, `Tab`, `Shift+Tab` | Move the highlight |
| `PgUp`, `PgDn` | Move a page |
| `Enter` | Chooses, opens or runs the highlighted row |
| `Esc` | Closes; a click outside the modal does the same |
| `q` | Closes the screens that only read: a tool's result, `/status`, `/cost`, the image preview, the rewind list, the `/tools` panel and `/peers`. Where a letter is text — a filter box, a form, a secret — `q` is a `q` |

Some modals have keys of their own, and their footer says which: `Ctrl+R`
renames and `Ctrl+D` deletes in `/sessions`, `Ctrl+E` runs the highlighted
order in `/help`, `Ctrl+K` edits the provider's key in the provider picker.

The model picker asks two questions without closing. `Enter` on a model applies
it and the same box switches to its reasoning ladder: `↑↓` walk it, `Enter`
sets the level and closes, and `Esc` steps back to the models with the model
still applied. A model with a single rung — `Auto` and nothing else, which is
what a model nobody describes gets — skips the second question. A click marks a
row and leaves the picker open; a second click on the same row applies it, so a
model can be looked at before it is committed to.

## Mouse

| Action | What it does |
|---|---|
| Wheel | Scrolls whatever is under the pointer: the transcript, a picker's list, a sub-agent panel |
| Click | On a tool call, opens its result; on a thinking block, folds it; on a skill proposal, saves or drops it; on an attached file, previews it |
| Click on a model row | Marks it and leaves the picker open; a second click on the same row applies it, the same as `Enter` |
| Click outside a modal | The same as `Esc` |
| Click on a sub-agent header | Gives that pane the keyboard |
| Drag | Selects text in the transcript; releasing copies it |
| Drag on the scrollbar | Scrolls, keeping the grab point where you took it |
| Hover | A list takes its highlight from the pointer, once the pointer has moved; a resting pointer never drags it along |

## Paste and attach

Text wins over images, always: a paste that carries text is typed, and only an
empty paste looks at the clipboard for a picture.

| How | What arrives |
|---|---|
| `Ctrl+V` or the terminal's own paste | The text, or the image when there is no text |
| `Alt+V` | The clipboard image, even when the clipboard also carries text |
| Dragging a file into the window | The terminal pastes its path; a paste whose every token is an image, audio or video file that exists is attached whole |
| `/attach ⟨path⟩` | That file, from the keyboard |
| `/attach` with no argument | The clipboard |

- **Enter never sends with a paste pending.** Reading the clipboard can take a
  moment — a big screenshot, a slow compositor — so the read happens off the
  loop and the keyboard waits it out: a key pressed meanwhile is applied after
  the paste, never before it. Past 300 ms the composer says «Pasting…», and if
  the clipboard never answers it says so and stops waiting instead of
  swallowing the keyboard. A message therefore never leaves without the image
  the person had just pasted.
- **A long paste is text.** Whatever its size, a paste lands in the box whole —
  a page-long log included — and it is edited, selected and undone like a
  sentence typed by hand; the box scrolls it. What was pasted is what the model
  receives. Images are the exception: they become attachments.
- **Attachments are files, not text.** Images, audio and video, up to 36 MB,
  because the file travels whole inside the request. What is attached shows as
  a chip above the composer with its name; clicking it previews an image or
  says what the file is.
- **A paste that arrives as keystrokes is one paste.** A terminal that does not
  do bracketed paste — Windows Terminal's console API, a very old `conhost`, a
  multiplexer that drops it — sends what was pasted as a burst of very fast key
  presses, and so does a file dropped on the window. The burst is held back and
  released as a single paste, so it appears at once instead of letter by letter,
  a dropped video becomes `[Video 1]` like on Linux, a long one arrives whole,
  and Enter inside it is a line break. Typing is untouched: a hand does
  not type under 8 ms apart. A burst whose characters never reached the composer
  — a modal owns the keyboard, an approval is on screen — is typed out key by
  key as it always was.
- **Anything else is a citation.** A PDF or a zip is not an attachment: cite it
  with `@` and up to 12,000 characters of its text travel inside the message
  (ten cited files at most), with the whole file still on disk for the agent's
  own tools.

Which of these your terminal can actually deliver — and what to do when it
keeps `Ctrl+V` for itself, or cannot tell `Shift+Enter` from `Enter` — is in
[`terminal-keyboard-support.md`](terminal-keyboard-support.md).

## Where the rest is

The orders themselves are in [`commands.md`](commands.md), the ones that move
between conversations in [`sessions.md`](sessions.md), and what the numbers in
the top bar mean in [`status.md`](status.md).
