# What `/status` measures

`/status` (`/st`) opens the session's portrait: who answers, what the agent may
do, how full the window is, how far the next compaction is, what the sitting has
spent in cache, and the last calls behind those numbers.

One rule runs through the whole screen: **a figure says where it came from.** A
count and a guess never look the same, and they are never averaged into one
number.

## The rows

| Row | What it is | Where it comes from |
|---|---|---|
| `Model`, `Provider` | the pair the next turn will be sent with | the same pair the header and the request use, in direct and in server mode |
| a line under `Provider` | the provider the session names is switched off, and this is how to bring it back | `providers.<id>.enabled`; see [`providers.md`](providers.md#switching-a-provider-off) |
| `Route disabled` | one line per route the server fell back from: which provider is off and who answers instead | `disabledRoutes` in `/api/backend`, which the server fills when a route's provider is switched off |
| `Mode` | the session's permission mode | the session (`chat`, `ask`, `edit`, `auto`, `yolo`, `plan`) |
| a line under `Mode` about the jail | whether commands are contained, and the reason this machine has | the `bwrap` probe; `auto` always carries it, and a platform with no jail carries it in `yolo` too, because there neither mode contains anything; see [`permissions.md`](permissions.md) |
| `Auto-mode reviewer` | whether a decision model judges `High` actions, which one, and how many blocks this session has | the Decision slot of `/models`, and the session's reviewer state |
| `WS chat` | the server connection, with any token in the URL redacted | the connection settings |
| `Config` | the `client.toml` in force | the config walk (project, then `~/.blazer`) |
| `Notices` | whether notices are on, with the three boxes and the long-task threshold under it | `[notify]` in `client.toml`, `BLAZER_NOTIFY`, the server's `/api/settings/notify` in server mode; `/status notify` changes it |
| `Folder`, `Session` | where the turn runs, and the first eight characters of the session id | the session on disk |
| `Context` | `used / max (pct) · source` | the provider's `usage`, or the estimate (below) |
| the bar and `system`, `tools`, `conversation`, `free` | the window split into its parts | measured for the system prompt, estimated for the tool schemas, the rest by subtraction |
| `until compaction` | how many tokens are left before the automatic compaction | the core's own trigger, never recomputed here |
| subscription windows | what is left in each window of a plan | the same formatter `/usage` prints, so the two screens cannot disagree |
| `Cache` read / write | what this sitting spent on cache, and whether a figure is missing | the spending ledger of the session |
| the call list | the last six calls, oldest first | the ledger, with the reason a call lost its cache |

The cache row is deliberately honest: `unknown — nobody has reported it yet`
means the provider never sent the split, and `unknown — some turn did not report
it` means a partial total was dropped instead of being billed as exact. A number
that looked exact and was not would be worse than no number.

## The five sources of a token count, most trusted first

1. **The provider's `usage`.** What was really spent. When a reply has arrived,
   the `Context` row is this figure, and it says `from the provider`.
2. **llama.cpp's `/tokenize`.** The model itself answering how many tokens a
   string is. It is the second rung for the system prompt.
3. **The model's own `tokenizer.json`**, the file you point Blazer at (next
   section). Says `the model's tokenizer`.
4. **A correction learned from this model.** Providers report `usage` only
   sometimes; every time they do, two numbers exist for one request — what the
   estimator promised and what the provider counted. Their ratio, summed over the
   turns of that model, is kept in `~/.blazer/token_factors.json` and applied to
   the next turn that reports nothing. It says `corrected`. Nothing leaves the
   machine: it is arithmetic over two numbers Blazer already had. A prompt under
   500 tokens teaches nothing — the fixed overhead of one message dominates the
   ratio — a ratio outside 0.5–3 is treated as a measurement error, and after
   twenty samples the old evidence is halved so a model that changed its
   vocabulary does not carry yesterday's bias.
5. **The estimator.** A hybrid of characters and words, which no arithmetic can
   make right for a particular vocabulary. It is what every install did before
   any of this, it says `estimated`, and on a live prompt it read 1.7× low: that
   is why the rungs above exist.

The system prompt's own label follows the ladder: `system (provider)`,
`system (tokenizer)`, `system (corrected)` or `system (est.)`. `tools` is always
an estimate — the tool schemas are not sent through a tokenizer — and
`conversation` is what is left after subtracting both, never a negative number.

The system figure is not a reconstruction: it is taken from the prompt the
agent actually built (`Agent::combined_system_prompt()`), with the language, the
mode, the connection and the two session doors that change it. When any of those
change, the figure goes back to being an estimate rather than describing a
prompt nobody is sending.

Before the first reply of a session there is no `usage` yet, so `Context` is an
estimate — and it is never smaller than the parts already counted: with the
system prompt measured at 29.4k, a 17.2k total would be the same lie in reverse.

## Giving a model its tokenizer

Put the file where Blazer can read it and name it once, per model id:

```toml
[connection.model_tokenizers]
"model-name" = "/models/model-name/tokenizer.json"
"another-model" = "/models/another-model/tokenizer.json"
```

- The key is **the model id**, exactly as the model is named in the provider or
  the catalogue — not the provider's name.
- The value is a local path, written absolute: neither `~` nor `$HOME` is
  expanded here. It is read in this process, once, the first time it is needed,
  and cached with its error: a typo is not re-read on every `/status`.
- `tokenizer.json` is the file Hugging Face publishes beside a model's weights
  (Files → `tokenizer.json`). A 100k-token vocabulary is about 7 MB and takes
  roughly a second to parse; a 150k-token one is nearer 20 MB.
- **A GGUF is not read on purpose.** Its vocabulary is a binary blob whose
  splitting rules are named, not described, and counting with it means
  re-implementing llama.cpp's table and being quietly wrong when it drifts. A
  GGUF is served by llama.cpp, which answers `/tokenize` — the rung above.
- Absent means estimate, exactly as before this key existed. A blank path is
  the same as absent.

The other per-model numbers — window, output tokens, vision, reasoning support
and sampling — live in the same place and are listed in
[`providers.md`](providers.md). The full commented example is
`examples/client.example.toml`.

## What `/status` is not

It is not the money screen: `/cost` has the prices, the ledger and the export,
and `/usage` has the plan windows. `/status` counts tokens, says what contains
the agent right now, and names the authority behind every figure.
