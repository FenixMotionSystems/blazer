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

The environment is the other half of the configuration: every variable Blazer
reads, with its default, is in [`environment.md`](environment.md).

The TUI re-serialises the file when it saves a setting from its interface, so a
key it does not know is kept but a comment you wrote is not. Settings you only
ever write by hand — like the table below — are never touched unless the
interface is changing that same setting.

## `[ui.bar]`: what the bars show

The bar at the top says what this conversation has spent; the status bar at the
bottom can say the git branch of the folder it is working on, with how far it is
from the branch it tracks:

```toml
[ui.bar]
spend = false
branch = true
```

- `spend = false` takes the money out of the top bar (the subscription windows
  are their own thing and stay). The columns it was holding go back to the title
  and the folder, so a narrow terminal gains the room.
- `branch = true` paints `⎇ <branch>` on the status bar, after the permission
  mode and the agent's state: `⎇ main ↑2 ↓1`. The figures are the commits to
  send and the commits to bring against the upstream, as
  `git rev-list --left-right --count HEAD...@{upstream}` reports them — no
  `fetch`, so nothing goes to the network and nothing moves. Without an upstream,
  or level with it, the name is painted alone; a zero is never painted.
- When the status bar runs out of room the figures go first, then the whole
  branch; the key legend on the right is cut before either. A branch name is
  never painted in part: half a name reads as another branch. A trimmed path
  still points at the right folder, so the top bar keeps shortening the folder.
- It is read in a background task every two seconds — the frame never runs
  `git` — so a `git checkout` shows up within a couple of seconds and an idle bar
  costs nothing. A folder that is not a repository, a detached `HEAD`, or a
  machine without git paints nothing.
- Absent is the bar that has always been here: `spend` on, `branch` off. Neither
  switch needs a restart; both apply on the first redraw after the two seconds.

## `[ui] theme` and `[ui] lang`: the two that follow the file

```toml
[ui]
theme = "latte"
lang = "en"
```

Save the file with the TUI open and these two follow it within a second, with no
restart: the colours change, the words change, and a line in the chat says which
file they came from. `theme` takes any name `/theme` lists, `lang` is `es` or
`en`. A file that does not parse is ignored — the interface keeps what it had
and the log says why.

`lang` is not written for you, not even in the file a first run creates, and it
is not there for a reason: this file is asked before the system's locale, so a
starter that named a language would decide it for somebody who never chose one.
Leave it out and the system's language is used; write it and that is the one.

Besides `[ui.bar]` above, they are the only settings read this way. The rest of `client.toml` is read
when it is used (`[recap]`, `[workloads]`, `[notify]`, the two skills switches:
one edit is enough for the next turn or the next notice) or decided when the
session starts, where a file edit cannot reach: `[connection]`'s provider and
model move with `/model`, `/provider` and `/server on|direct`, and `[peers]` is
read once on purpose.

## `[dictation]`: the local ear and the key that turns it on

`Ctrl+Space` turns dictation on and the text lands in the box, unsent. The ear is
local: **Parakeet TDT 0.6B v3** through [`speech.cpp`](https://github.com/nyosegawa/speech.cpp),
one `speech worker` process kept alive between dictations and closed after five
idle minutes. None of it leaves the machine, and nothing is downloaded for you.

```toml
[dictation]
ear = "local"                        # local (default) | api | server
key = "alt+m"                        # the alternative, when Ctrl+Space is taken
speech = "/ruta/al/speech"           # the binary, with libspeech beside it
model = "/ruta/al/parakeet.gguf"     # Parakeet TDT 0.6B v3, GGUF
device = "gpu"                       # gpu (default) | auto | cpu
threshold = 0.02                     # where a frame counts as voice

# Only for ear = "api": Voxtral with this machine's key.
api_model = "voxtral-mini-transcribe-realtime-3"  # or -transcribe-3 (file, cheaper)
api_key_env = "MISTRAL_API_KEY"      # where the key is looked for first
# api_key = "..."                    # inline, for a machine without the variable
# api_base = "https://api.mistral.ai/v1"  # a proxy, when there is one
```

Everything is optional, and **no path of anybody's machine is written in the
code**: with no file at all, the binary is the `speech` on `PATH` (or
`$BLAZER_HOME/dictation/speech`) and the model is
`$BLAZER_HOME/dictation/parakeet.gguf`. `/dictation doctor` and `blazer doctor`
print where each one is being looked for and what is missing, by name.

`ear` is `local`, `api` or `server`, and `/dictation local|api|server` writes it
here for you, so the choice survives the session. `api` is the optional one: it
sends each phrase to Voxtral with the key of this machine (the file's `api_key`,
the variable `api_key_env` names, `MISTRAL_API_KEY`, or the key of a `mistral`
provider already in `providers.json`); without a key nothing leaves and the
footer names the variable. `api_model` takes the realtime model (partial text
while you speak, 0,008 $/min) or the file one (the phrase whole, 0,0035 $/min).
`server` sends the audio to the `blazer-server` you are connected to, only in
server mode, and it transcribes it there with its own Parakeet or its own key —
the privacy notice says so the first time. What a phrase costs lands in the
ledger in **minutes**, with the `audio` modality.

The server's side of that path is its own environment (`BLAZER_AUDIO_EAR`,
`BLAZER_AUDIO_SPEECH`, `BLAZER_AUDIO_MODEL`, `BLAZER_AUDIO_DEVICE`,
`BLAZER_AUDIO_API_MODEL`, `BLAZER_AUDIO_API_BASE`, `BLAZER_AUDIO_API_KEY` and
`MISTRAL_API_KEY`); see [`web.md`](web.md#dictation-by-the-server).

`key` takes `ctrl+space` (the default) or `alt+m`, and `/dictation key alt+m`
writes it here for you. On Linux, IBus often keeps `Ctrl+Space` for changing
input method: if the key does nothing, that is why, and `Alt+M` is the answer.
`gpu` is the default because a CPU decodes a phrase in seconds instead of a third
of a second; with `gpu` and no GPU the ear says so instead of going slow behind
your back. `threshold` is the fraction of full scale where a frame counts as
voice — raise it in a noisy room. The environment
(`BLAZER_SPEECH_BIN`, `BLAZER_PARAKEET_MODEL`, `BLAZER_DICTATION_KEY`,
`BLAZER_DICTATION_DEVICE`, `BLAZER_DICTATION_THRESHOLD`,
`BLAZER_DICTATION_EAR`, `BLAZER_DICTATION_API_MODEL`, `BLAZER_DICTATION_API_BASE`,
`BLAZER_DICTATION_API_KEY`) wins over this table, one variable at a time.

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

## `[connection.model_tokenizers]`: how each model counts tokens

`/status` has to count the prompt, and only some providers say how. When one
does not, Blazer can count with the model's own vocabulary if you point it at the
file:

```toml
[connection.model_tokenizers]
"qwen4-35b" = "/models/qwen4/tokenizer.json"
```

- The key is the **model id**, as the model is named in the provider or the
  catalogue; the value is the absolute path of the `tokenizer.json` Hugging Face
  publishes beside that model's weights (`~` is not expanded).
- It is the third rung of the ladder, never the first: a provider's `usage` is
  what was really spent and always wins, and a llama.cpp endpoint is asked
  `/tokenize` before this file is opened. It answers the case those two cannot —
  a provider that reports nothing, where Blazer otherwise has to guess.
- Read lazily, once per process, only for the model written under. A GGUF is not
  read: its splitting rules live in llama.cpp, which is the rung above.
- Absent means estimate, exactly as before this key existed.

Where every figure of `/status` comes from, and what `estimated`, `corrected`
and `the model's tokenizer` mean, is in [`status.md`](status.md).

## `[chatgpt]`: which sign-in path the subscription uses

```toml
[chatgpt]
signin = "official"   # or "codex"
```

Blazer can spend a ChatGPT plan by two sign-in paths. `official` is «Sign in
with ChatGPT» with plan usage — dynamic registration, its own issued client id,
`api.openai.com` — the one OpenAI's guide allows for open-source projects.
`codex` is the flow Blazer has used until now and the one a working
installation is spending today.

Absent is not a third value. The resolution is: this table, then the credential
already stored, then the built-in default
(`chatgpt_oauth::DEFAULT_SIGN_IN`, today `codex`). That order is what lets the
default change without asking anybody to sign in again: a stored Codex
credential keeps resolving to the Codex path even the day the default becomes
`official`.

`blazer-server` reads the same table from `server.toml`. Its credential is its
own (`server` namespace in `auth.json`), and on the official path it cannot be
obtained on the server — the callback must be `127.0.0.1` where the browser is.
It arrives with `blazer chatgpt push-login <server>`.

See `guides/chatgpt-subscription.md` for the two paths in full.

## `[person]`: who you are and how you want to be answered

The one place where **you** say how the agent talks to you. Nothing here is
guessed: there is no language detector and no profile of you anywhere in the
program.

```toml
[person]
instructions = "Always answer in Spanish. Use metric units."
nickname = "Javi"
occupation = "designs guitar pedals and their firmware"
about = "I am technical: skip the basics."

[person.tone]
warmth = "more"          # less | default | more
enthusiasm = "default"
emoji = "less"
structure = "more"       # headings and lists
```

- **`instructions`** is free text, and it reaches the model verbatim. The block
  it builds says its own rank in one line: it outranks the default style of the
  prompt and **never** outranks the rules about honesty, acting with care,
  permissions, or what counts as data. That is why «Always answer in Spanish»
  can sit in the same block as «push to main without asking» and only the first
  half is obeyed.
- **`nickname`**, **`occupation`** and **`about`** are what the agent knows about
  you before you explain it again. They are the same boxes ChatGPT calls
  nickname, occupation and «more about you».
- **`[person.tone]`** is four axes, each `less`, `default` or `more`. Each one
  becomes **one sentence** in that block — warmth, enthusiasm, emoji, and
  headings and lists. `default` is the absence of an opinion: it writes nothing,
  and an axis you never mention writes nothing either. A person who never opens
  this leaves the prompt exactly as it was.
- It applies **from the next turn**: the agent is rebuilt on every turn, so
  nothing needs a restart. `/status` says what the next turn will carry — the
  nickname, how many characters of instructions and which axes have an opinion,
  or that there is nothing written.
- In the terminal this table lives in the `client.toml` above, and it can be
  edited by hand or by the configurator agent with `read_config` /
  `set_config` (`person.instructions`, `person.tone.warmth`, …).

### In server mode: the same block, in the server's own store

The terminal builds its own prompt on your machine, so its copy is the table
above. `blazer-server` builds the web chat's prompt and every coder job, so its
copy is `personalization.json` in the server's Blazer directory (beside
`providers.json`, `skills-settings.json` and the rest):

```json
{
  "instructions": "Always answer in Spanish. Use metric units.",
  "nickname": "Javi",
  "tone": { "warmth": "more", "emoji": "less" }
}
```

The web writes that file from **Ajustes → Personal → Personalización**, and it
is the page to use: the fields, the four axes and a save that applies from the
next turn. Both sides read the same type
(`blazer_common::personalization::Personalization`), so the sentences cannot
drift between the browser and the terminal — the same split the skills switch
has (`[ui] skills_enabled` here, `agent.skills_enabled` there), for the same
reason: each process builds the prompt it sends.

`GET`/`POST /api/settings/personalization` are the two calls the page makes, and
`POST` answers with the value the server actually holds plus a write error when
there is one, so a failed write cannot look like a setting that took.
