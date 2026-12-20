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

## How the agent changes a setting

The agent has two tools for Blazer's own settings, and a closed list behind
them. `read_config` prints that list for the files it can read — each key with
its value now (nothing, when the file does not mention it), the file it lives
in, and when a change is felt — and `set_config` writes one key of it. The list
is `KEYS` in
`crates/blazer-common/src/config_keys.rs`; a key that is not a row is refused,
and the answer names the file to edit by hand. Two tools and not one is the
permission model in one line: a call is reading or it is a change, and a change
always asks.

`set_config` asks whenever it is allowed to run, `yolo` included, and no `allow`
rule skips it; `plan` and `swarm` refuse it instead of asking (see
[`permissions.md`](permissions.md#modes)). Before the card appears, the change is
computed as a diff of the lines that would move, so the question shows the file
and the edit, not a description of it. A value of `null` removes the key and
gives the built-in default back. A value the file cannot hold is refused before
anything is opened. The terminal's two TOML files are changed one key at a time
with `toml_edit`: your comments, the order of the tables and every key it does
not know survive. The server's files are JSON and each has its own writer. A
save from the interface is not that writer — it re-serialises the whole
`client.toml`, as the paragraph above says.

The file column is the file the key lives in *today*: the nearest
`blazer-client.toml` for the terminal's own settings, and the server's own files
for the rest. The terminal answers for `client.toml` and `[agents.*]`; the web
chat answers for `providers.json`, the stores beside it and `mcp.json`. A row
with a hole in it (`<model>`, `<name>`) is one line per instance the file holds:
a model nobody configured has no window to report. When a surface cannot read a
file it says so under `not_read_here`: a key that is missing for that reason is
not «unset».

Four words for when a change is felt:

- `now` — the next redraw or the next use. The terminal watches `client.toml`,
  and the rest is read every time it is used.
- `next turn` — the agent is built again at the start of the next turn.
- `next session` — the next time a session that was closed is opened (the recap).
- `restart` — the process read it once, at start-up: the server its TOML and its
  agents, the terminal `[peers]` and its credentials. A file edit cannot reach it.

### Written by the terminal

`client.toml` is the nearest `blazer-client.toml`; `blazer-server.toml` is the
server's TOML, and its `[agents.*]` is written from the terminal's `/agents`
modal even though the server is what reads it.

| Key | Value | File | Applies | What it does |
|---|---|---|---|---|
| `ui.theme` | a theme name | `client.toml` | `now` | The colours of the interface: any name `/theme` lists. |
| `ui.lang` | `es` or `en` | `client.toml` | `now` | The language of the interface. Absent, the system's language decides. |
| `ui.skills_enabled` | bool | `client.toml` | `next turn` | The switch for skills, not a filter: with it off the skills index is not in the prompt and the tool that loads one stays in the list, answering that the person has them off. Switching it on works in the turn that follows, without rewriting the prompt — the index itself arrives with the next conversation (11-12, 13-12). |
| `ui.claude_code_skills_enabled` | bool | `client.toml` | `next turn` | Whether the skills under `~/.claude` are imported, read-only. |
| `ui.bar.spend` | bool | `client.toml` | `now` | Whether the top bar paints what this conversation has spent. |
| `ui.bar.branch` | bool | `client.toml` | `now` | Whether the status bar paints the git branch and its distance to the upstream. |
| `sandbox.pass_env` | list of variable names | `client.toml` | `next turn` | Variables the agent's jail copies from your environment into the agent's before anybody asks. Written by the «Siempre» answer on an `env_request` card; a hand-edited list works the same. The names the jail itself sets, and the display/session ones, are never passed however they are listed. |
| `sandbox.writable_paths` | list of absolute paths | `client.toml` (and `blazer-server.toml` for a job) | `next turn` | The places the `auto` jail mounts read-write besides the project and the toolchain caches. A build wrapper that takes a shared lock outside the repository is the case this exists for: `../cargo-safe.sh` opens `worktrees/.cargo.lock`, and inside the cage that folder is read-only, so `flock` failed and nothing compiled. List the lock itself (`/srv/blazer/worktrees/.cargo.lock`) or the folder that holds it. The rule is one and it is not negotiable: an absolute path, never `~` or `/`, and never a key store or a key — `.ssh`, `.gnupg`, `.password-store`, an `auth.json`, a private key or a certificate. Anything else is dropped when the list is read, and the jail adds nothing it hides. |
| `notify.desktop` | bool | `client.toml` | `now` | Whether a notice may go to the desktop when a turn ends or a question waits. |
| `person.instructions` | text | `client.toml` | `next turn` | Free text that reaches the prompt verbatim, in its own block. |
| `person.nickname` | text | `client.toml` | `next turn` | How the agent addresses you. Not a login. |
| `person.occupation` | text | `client.toml` | `next turn` | What you do, so an explanation starts from what you already know. |
| `person.about` | text | `client.toml` | `next turn` | Anything else the agent should know about you. |
| `person.tone.warmth` | `less` \| `default` \| `more` | `client.toml` | `next turn` | One sentence about warmth. `default` writes none. |
| `person.tone.enthusiasm` | `less` \| `default` \| `more` | `client.toml` | `next turn` | One sentence about enthusiasm. |
| `person.tone.emoji` | `less` \| `default` \| `more` | `client.toml` | `next turn` | One sentence about emoji: `less` is none, `more` is now and then. |
| `person.tone.structure` | `less` \| `default` \| `more` | `client.toml` | `next turn` | One sentence about headings and lists; `default` leaves the workload's guidance alone. |
| `recap.enabled` | bool | `client.toml` | `next session` | Whether coming back to a session that was closed writes a «where you left off» card. It spends a model call. |
| `recap.provider` | a provider id | `client.toml` | `next session` | Who writes the recap card. Absent, the session's own provider. |
| `recap.model` | a model name | `client.toml` | `next session` | Which model writes it. Absent, the session's own. |
| `connection.model_context_sizes.<model>` | tokens | `client.toml` | `next turn` | The context window of one model, when the catalogue is wrong about it. |
| `connection.model_output_tokens.<model>` | tokens | `client.toml` | `next turn` | The most tokens one answer may have, per model. |
| `connection.model_input_modalities.<model>` | a list: `text`, `image`, `audio`, `video` | `client.toml` | `next turn` | What the provider's own `/models` declared the model takes, written by the direct refresh. A per-model entry in `providers.json` still wins. See [`providers.md`](providers.md#what-the-endpoint-says-its-models-take). |
| `connection.model_tool_call.<model>` | bool | `client.toml` | `next turn` | Whether the model declared native tool calling (`supported_parameters`), from the same refresh. Painted in the model picker. |
| `connection.model_reasoning_support.<model>` | bool | `client.toml` | `next turn` | Whether the model declared reasoning, from the same refresh. Painted in the model picker. |
| `workloads.<mode>.<task>.provider` | a provider id | `client.toml` | `next turn` | The provider for one task: `mode` is `direct` or `server`, and `task` is `title`, `web_filter`, `vision`, `recap`, `review`, `compaction`, `decision`, `default` or `voice`. The terminal is what reads these slots, in both modes: a conversation in the web chat compacts with its own model, so `compaction` is the terminal's, not the server's. |
| `workloads.<mode>.<task>.model` | a model name | `client.toml` | `next turn` | The model for that task. |
| `agents.<name>.provider` | a provider id | `blazer-server.toml`, `[agents.*]` | `restart` | The provider one profile runs on. The server builds its agents at start-up. |
| `agents.<name>.model` | a model name | `blazer-server.toml`, `[agents.*]` | `restart` | The model of that profile. |

### Written by the server

These are the web chat's: its desk owns the server's files. The terminal cannot
write them and says which file to edit instead. The three stores live beside
`providers.json` in the server's Blazer directory.

| Key | Value | File | Applies | What it does |
|---|---|---|---|---|
| `providers.<id>.enabled` | bool | `providers.json` | `now` | Whether that provider may be used at all. `false` keeps its key and every setting and takes it out of the pickers, the routes, the retries and the sub-agents' catalogue; absent means on, so a file that never mentions it is a file of active providers. See [`providers.md`](providers.md#switching-a-provider-off). |
| `providers.<id>.model_context_sizes.<model>` | tokens | `providers.json` | `now` | The context window of one model of one provider. |
| `providers.<id>.model_output_tokens.<model>` | tokens | `providers.json` | `now` | The most tokens one answer may have, per model and provider. |
| `providers.<id>.model_sampling.<model>` | an object | `providers.json` | `now` | Temperature, `top_p`, `top_k`, `min_p`, the two penalties and `repeat_penalty`, together. `thinking` and `plain` override them per mode; absent, the endpoint's defaults hold. |
| `providers.<id>.model_variants.<variant>` | an object | `providers.json` | `now` | A name of its own that points at a real model of the same provider, with an optional `label`, a `body` merged into its requests and an optional `prompt` (system text appended to every request of the variant). A body key Blazer manages is refused. |
| `agent.skills_enabled` | bool | `skills-settings.json` | `now` | The server's skills switch, the one the web chat and the coder see. A conversation already under way keeps the prompt it was built with, as in the terminal. |
| `git.coauthor` | bool | `coauthor-settings.json` | `now` | Whether the commits Blazer makes carry its co-author line. |
| `research.searcher_model` | a model name | `research-settings.json` | `now` | The model that runs the searches of a Deep Research run. |
| `research.curator_model` | a model name | `research-settings.json` | `now` | The model that curates what a Deep Research run found. |
| `research.reviewer_model` | a model name | `research-settings.json` | `now` | The model that reviews a run before it is written down. |
| `research.reviewer_enabled` | bool | `research-settings.json` | `now` | Whether a run is reviewed at all. |
| `mcp.servers.<name>` | an object | `mcp.json` | `now` | One MCP server, as `{"type": "stdio", "command": "…"}` or `{"type": "http", "url": "https://…"}`. The other servers are kept and the manager reloads, so the tools are there on the next call. |

### In the registry, with no writer

One row is `Asks` — the list says a person could be asked — but no surface's
desk writes its file yet, so `set_config` refuses it with the file to edit by
hand. It is not in `read_config` either; its file is one of the ones named under
`not_read_here`.

| Key | Value | File | Applies | Where it is changed |
|---|---|---|---|---|
| `connectors.<id>.enabled` | bool | `connectors.json` | `now` | Settings → Connectors, which is the switch for whether a connector's tools are offered at all. |

### The keys it never changes

A `Never` row is refused **without a question** — there is nothing to approve
because there is nothing to do — and it never appears in `read_config`. The
refusal says which of these it is and where the value is typed.

| Key | File | Applies | Why the agent cannot write it |
|---|---|---|---|
| `connection.api_key` | `client.toml` | `restart` | A credential's value: a value a model writes has already travelled. |
| `connection.access_client_id` | `client.toml` | `restart` | The server account's client id — a credential, not a setting. |
| `providers.<id>.api_key` | `providers.json` | `now` | A provider's key on the server: the provider panel is where it is typed. |
| `auth.<provider>` | `auth.json` | `restart` | The stored credential of one provider. Never read, never written here. |
| `permissions.allow` | `permissions.json` | `now` | Rules that let a call pass with no question. Loosening security is your decision, and `deny` beats `ask` beats `allow`. |
| `permissions.deny` | `permissions.json` | `now` | Rules that forbid a call. The first version has the agent ask you for the permission rules instead of writing them, so this one is edited by hand, with `/permisos` or in Settings → Permissions. |
| `permissions.ask` | `permissions.json` | `now` | Rules that make a call ask in every mode. By hand as well, for the same reason: `deny` beats `ask` beats `allow`. |
| `agent.auto_approve_read_only` | `blazer-server.toml` | `restart` | A security switch of the server: it decides who is asked. |
| `backend.allow_outbound_api` | `blazer-server.toml` | `restart` | Whether the server may reach the network. A chat does not widen its own reach. |
| `agent.system_prompt` | `blazer-server.toml` | `restart` | The server's own system prompt: changed from a chat it is a surprise, not a setting. |
| `server.host` | `blazer-server.toml` | `restart` | The address the server listens on. |
| `server.port` | `blazer-server.toml` | `restart` | The port the server listens on. |
| `peers.local` | `client.toml` | `restart` | Whether this client and the other Blazer windows of this computer see each other and leave messages: `allow` (the factory answer) or `off`. It decides who may talk to you, and it is read once on purpose. |
| `peers.remote` | `client.toml` | `restart` | What this client does with a message from another machine: `allow` (the factory answer, they enter like a subagent's), `ask` (held for you) or `off`. It decides who may talk to you, and it is read once on purpose. |
| `remote.all` | `client.toml` | `now` | Whether every session of this client may be driven from elsewhere. Remote control is your decision. |
| `deck.enabled` | `client.toml` | `restart` | Whether the sessions of this client are announced to the Deck: it says where you are. |

### The model of the conversation

No key names the provider or the model this conversation is running on:
`[connection] model`, `provider`, `server_model` and `server_provider` are not
rows, and no `set_config` call can reach them. They move with `/model`,
`/provider` and `/server on|direct`, which are yours. What the agent may change,
with a yes, are the numbers of a model (`model_context_sizes`,
`model_output_tokens`), the models of tasks (`workloads.*`, `recap.*`) and the
profiles of the subagents (`agents.*`) — a configurator of agents and models,
never of the conversation it is in.

## `[ui.bar]`: what the bars show

The bar at the top says what this conversation has spent; the line under the
composer, beside the permission mode, says the git branch of the folder it is
working on, with how far it is from the branch it tracks. Both are on as they
come — this is what they look like when you want one of them out:

```toml
[ui.bar]
spend = false
branch = false
```

- `spend = false` takes the money out of the top bar (the subscription windows
  are their own thing and stay). The columns it was holding go back to the title
  and the folder, so a narrow terminal gains the room.
- `branch = false` takes `⎇ <branch>` off the line under the composer:
  `✍ edit  (Shift+Tab para cambiar)  ⎇ main ↑2 ↓1`. The figures are the commits
  to send and the commits to bring against the upstream, as
  `git rev-list --left-right --count HEAD...@{upstream}` reports them — no
  `fetch`, so nothing goes to the network and nothing moves. Without an upstream,
  or level with it, the name is painted alone; a zero is never painted.
- When the line runs out of room the branch is the one that gives way, never the
  mode: the figures go first, then the whole branch, and the mode keeps every
  column it needs. A branch name is never painted in part: half a name reads as
  another branch.
- It is read in a background task every two seconds — the frame never runs
  `git` — so a `git checkout` shows up within a couple of seconds and an idle bar
  costs nothing. A folder that is not a repository, a detached `HEAD`, or a
  machine without git paints nothing.
- Absent leaves both on: the money on the top bar, the branch under the
  composer. Neither switch needs a restart; both apply on the first redraw after
  the two seconds.

## `[ui] compaction_expanded`: the compaction marker, folded or open

When a compaction runs, the chat gains a marker: one folded line naming the
rung and the before/after tokens, with the summary and the before/after report
behind a click. That folded birth is the default; this key is for the person
who would rather read the summary without clicking:

```toml
[ui]
compaction_expanded = true
```

- Absent (or `false`) is the factory behavior: every marker is born folded, live
  and on reload alike, and expands on demand.
- `true` starts every marker unfolded — the summary and the report are visible
  as soon as they land. The click toggle still works either way; the key only
  decides the state a marker is born in.
- It is read when a marker is created, so an edit lands on the next compaction
  with no restart. It paints nothing by itself: with no compaction there is no
  marker to unfold.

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

## Theme files: the keys a `themes/*.toml` understands

A theme is a TOML file whose sections mirror `themes/default.toml`: `[base]`,
`[accents]`, `[semantic]`, `[messages]`, `[diff]` and `[ui]`. Every key is
optional and unknown keys are ignored, so a file may declare only what it wants
to change; a key that is absent falls back to the built-in default, and an
invalid color fails the whole file (the TUI keeps the theme it had and the log
says why). Colors are `#rrggbb`.

The `[ui]` section paints the chrome around the lists and the input:

| Key | What it paints | When absent |
|---|---|---|
| `selection` | Text selection (mouse drag, input selection) | built-in default |
| `cursor` | The block cursor in the input | built-in default |
| `list_selected_bg` | Background of the selected row in every picker and list | the theme's own `primary` |
| `list_selected_fg` | Foreground of the selected row's text — titles, dimmed spans and badges included | the theme's own `bg` |
| `list_title` | Foreground of a list row's title (bold) | the theme's own `primary` |
| `input_bottom_gradient` | `true` paints the input box's bottom-border row (the `└───┘` line, corners included) with a `secondary`→`primary` gradient, so the box can cross the header's `primary`→`secondary` rule; the top edge keeps `primary`→`secondary` | `false` |

`list_selected_bg` and `list_title` fall back to the theme's **own** `primary`,
not to the built-in one: a file that repaints `primary` and never mentions the
two list keys keeps its highlight and its row titles in step with it, so the
shipped themes other than `fenix` look exactly as they always did. `fenix` sets
them by hand — `list_selected_bg = "#1e40af"` (a solid dark navy, neither the
harsh full blue nor a washed-out tint), `list_selected_fg = "#e4e4ed"`
and `list_title = "#e4e4ed"` (the normal text color) — to keep red for borders and
for what is active, and it sets `input_bottom_gradient = true` so the input box's
bottom border runs blue→red against the header's red→blue, while its top edge
keeps the usual red→blue. On the selected row all
text takes `list_selected_fg`, which reads on `list_selected_bg`; the dimmed
and colored pieces of a row (an id, a status badge) keep their own colors only
on unselected rows.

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

El lado del servidor de ese camino es su propio entorno (`BLAZER_AUDIO_EAR`,
`BLAZER_AUDIO_SPEECH`, `BLAZER_AUDIO_MODEL`, `BLAZER_AUDIO_DEVICE`,
`BLAZER_AUDIO_API_MODEL`, `BLAZER_AUDIO_API_BASE`, `BLAZER_AUDIO_API_KEY` y
`MISTRAL_API_KEY`). Con ninguna clave ahí, el oído usa la del primer proveedor
Mistral configurado, con su `base_url`, y la vuelve a leer en cada frase; ver
[`web.md`](web.md#dictation-by-the-server).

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
model = "model-name"
provider = "provider"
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
"model-name" = "/models/model-name/tokenizer.json"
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
`api.openai.com` — the one OpenAI's guide allows for open-source projects, and
the default a fresh installation starts on. `codex` is the flow Blazer has used
until now, selected by hand for the machines that already hold a Codex
credential.

Absent is not a third value. The resolution is: this table, then the credential
already stored, then the built-in default
(`chatgpt_oauth::DEFAULT_SIGN_IN`, today `official`). That order is what lets the
default change without asking anybody to sign in again: a stored Codex
credential keeps resolving to the Codex path even though the default is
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
nickname = "Alex"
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
  "nickname": "Alex",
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
