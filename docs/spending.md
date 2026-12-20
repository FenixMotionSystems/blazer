# What it cost: the ledger, `/cost` and `/usage`

Blazer records what it spends. Every model reply, every image and every video
leaves one line in a book on disk, and `/cost`, `/usage`, `/status` and the
header all read that same book — so the four can never disagree.

A turn spends **one of two things, never both**: money on a metered API, or a
share of a subscription window. The ledger is the money side. The windows are
[`/usage`](#usage) and the status bar.

## The book

One line per call, appended when the call ends, in
`~/.blazer/ledger/<YYYY-MM>.jsonl` — one file per month, one JSON object per
line. A line carries:

| Field | What it is |
|---|---|
| `ts` | when the call finished, UTC, RFC 3339 |
| `surface` | which zone spent it: `tui`, `web`, `coder`, `mcp`, `cli`, `deck`… |
| `session_id`, `subagent`, `parent_session` | the conversation that paid, and for a sub-agent the one that launched it |
| `user` | the account that paid, on a server with accounts; empty means the administrator's |
| `provider`, `model`, `endpoint` | who answered, and (when the provider says) which upstream served it |
| `modality`, `units`, `unit` | `llm`, `image`, `video` or `audio`; for the last three, how many billing units — an image, a second, or a **minute** of audio |
| `input_tokens`, `cached_input_tokens`, `cache_write_tokens`, `output_tokens` | the token counts the provider sent |
| `latency_ms` | how long the call took |
| `cost_usd`, `cost_source` | the figure and where it came from ([below](#how-far-a-figure-can-be-trusted)) |
| `cache` | our side of the wire: whether the prefix was the same as the previous call, and if not, whose change it was |

There is **no prompt and no answer text** in the ledger. Ids, models, counts,
costs.

Voice is billed in **minutes**, not tokens: a dictation by the API leaves one
line with `modality: audio`, `units` in minutes and `unit: minute`, at the
model's per-minute rate (`voxtral-mini-transcribe-realtime-3` 0,008 $/min,
`voxtral-mini-transcribe-3` 0,0035 $/min). The server writes its own lines with
surface `server` when it is the one paying; a local Parakeet costs nothing and
writes nothing. `Row::minutes` keeps voice time apart from the token counts, so
a total never adds a minute to a token.

The book is written by the agent loop, so every surface is covered by one
implementation: the TUI, the web chat, a coder job, a sub-agent. A ledger that
cannot write (a full disk, a folder that is not there) logs a warning and the
conversation carries on — the book never stops a turn.

**One call, one line.** In server mode the call goes through the server's relay,
and the relay writes the line: the TUI deliberately books nothing for it, or
every call would count twice. The same holds for the web and for a coder job,
which run their own loop on the server.

### Turning it off, and moving it

| Variable | Default | What it does |
|---|---|---|
| `BLAZER_LEDGER_DIR` | `~/.blazer/ledger` | where the book lives, for the TUI and the server |
| `BLAZER_LEDGER` | on | `off`, `0`, `false` or `no` turns the ledger off, in the TUI and in `blazer run` as well as in `blazer-server` |

In every process that calls models the ledger is on by default: the server is
the one book every surface's spend ends up in, and a server that keeps none is
how a TUI's calls went unrecorded for months. `BLAZER_LEDGER=off` is the only
switch, and every surface obeys it. There is no switch per session. A headless run can
carry a ceiling of its own — `blazer run "…" --max-cost 0.50` stops the agent
when it reaches it, and `--max-steps` counts steps — but the TUI's screen does
not: it shows what was spent, it does not stop a turn.

The ledger is not the same thing as a bill. Read it as *what Blazer recorded*,
not as *what the provider will charge you* — see the last section.

### The server's copy

With a server configured, the TUI hands its own lines over:
`POST /api/ledger/entries`, in batches, unioned by id — a call the server already
holds is skipped and reported as a duplicate, so a retry can never double-count.
A cursor in `~/.blazer/ledger/.uploaded` remembers how far it got. The trip
starts on `/cost`, on `/status` and after each turn; nothing is uploaded when no
server is configured.

What the server answers to `GET /api/ledger?since=YYYY-MM-DD` is read per
account: an ordinary account sees the lines it paid for, an administrator sees
all of them. The response is capped (the oldest are left out, and the screen says
so) because a body that grows with the years is one that times out one day.

## `/cost`

```
/cost                 the screen
/cost month           the same (and /cost mes): it opens on the month
/cost session         the screen, on this conversation
/cost conversation    the same
/cost accounts        the screen, on the accounts
/cost csv [all] [path]  export without opening anything
```

A word the order does not take is answered with that word and the list above;
it never opens the screen on a guess.

### The screen

The period is across the top and the view under it. `/cost` opens on **month**
and **models**.

| Key | Does |
|---|---|
| `←` `→`, `h` `l` | previous / next period |
| `1` … `6` | today, week, month, quarter, year, all |
| `Tab`, `Shift+Tab` | next / previous view |
| `↑` `↓`, `k` `j` | scroll a line |
| `PgUp`, `PgDn`, `Home`, `End` | scroll a page, to the top, to the bottom |
| `r` | reload from disk (and ask the accounts again) |
| `e` | write the period to CSV, in the folder the TUI was started in |
| `Esc`, `q`, `Ctrl+C` | close |

The periods are calendar periods in the reader's own time zone, except the
week, which is the last seven days including today. `All` reads every month
file. TUI and web ask the ledger for one day of margin before applying the
local cutoff, so a server in another zone cannot drop a call near midnight.

| View | Groups by |
|---|---|
| Models | `provider/model` |
| Days | day, newest first |
| Kinds | `llm`, `image`, `video` |
| Providers | provider |
| Surfaces | which zone spent it: `tui`, `web`, `mcp`, `cli`… so the agents an MCP launched while you were away read apart from your own typing |
| Conversation | one line per call of this conversation, sub-agents included, with the reason a call lost its cache |
| Accounts | what is left in each account, and what this book recorded there ([below](#accounts)) |

Each row has calls, input tokens, cache hit rate, output tokens, cost and a bar
with its share of the period. Rows are ordered by cost, except days, which are
newest first. The totals line above repeats the same sum with the same honesty.

### The marks

| Mark | Means |
|---|---|
| `$0.0526` | a figure Blazer computed from real token counts and a known price, or one the provider reported |
| `$0.0042~` | an estimated figure: the cache split was not recorded and this model publishes cache rates, so it is a maximum — or close to one when writing the cache costs more than reading fresh input |
| `+?` | that row has calls with **no known price**. The figure is a floor, and the total says how many calls are missing |
| `nothing at all` | the ledger is not active in this run, and the screen says so instead of drawing zeros |

A zero is never a stand-in for "unknown": an unpriced model is counted apart,
and a genuinely free one has a known price of zero.

### The server's side

In server mode the screen merges the server's lines with the local ones by id,
and says which is which:

| Line in the screen | Means |
|---|---|
| `Server: 12 calls added.` | the server answered and that is what it added |
| `… (only the newest are shown)` | the answer was capped |
| `Not uploaded yet: 3 calls ($0.12), still only on this computer.` | the local book has lines the server does not; the trip is pending, not lost |
| `Server: its ledger is off, …` | the server keeps no book, so its calls are not counted anywhere |
| `Server: could not ask — …` | the address, the token or the network. The local book is still shown |

The footer says how many month files the local book holds and how many bytes
they take, which is what a "clear the old months" decision needs before anyone
confirms it.

### Exporting the period to CSV

`e` writes `blazer-cost-<period>-<YYYY-MM-DD>.csv` in the current folder — the
one the TUI was started in, not `~/.blazer`. `/cost csv` does the same without
opening the screen, and that path is yours to choose:

```bash
/cost csv                      # this month, blazer-cost-<YYYY-MM>.csv
/cost csv all                  # every month, blazer-cost-all.csv
/cost csv all /tmp/costs.csv   # wherever you say, absolute or relative
```

A path with a `~` in it is not expanded: it is a literal name, so write an
absolute path when you mean one.

One line per call. The header is fixed:

```
time,surface,session,subagent,provider,model,modality,units,unit,endpoint,input_tokens,cached_tokens,cache_write_tokens,output_tokens,latency_ms,cost_usd,cost_source,cache_note,id
```

`cost_usd` is empty — not `0` — when the call has no known price, and
`cost_source` says why. `cache_note` is the same sentence the screen shows for a
call whose prefix changed.

### Accounts

This view asks the providers what is left. It is asked **when you open it**, once
per opening, and never in the background: a balance is a request to somebody
else's service.

| Provider | Where the balance comes from |
|---|---|
| OpenRouter | `GET /api/v1/credits`: credits, minus usage. `GET /api/v1/key` adds the cap the key itself carries, when it has one |
| DeepSeek | `GET /user/balance` |
| a PrimaLabs-style LiteLLM proxy | `GET /user/info`: budget minus spend; the address is asked without the `/v1` |
| fal | `GET /v1/account/billing`, which needs an **admin** key: `FAL_ADMIN_KEY`, or one stored with `/gen key fal-admin`. The key that generates images cannot read it |

The provider is recognised by its id or its address (`openrouter.ai`,
`api.deepseek.com`, `primalabs.ai`), so a reseller under another name shows its
spend and not its balance. **A provider that publishes no balance says so — «no
lo dice» — and is not called at all**: Mistral publishes no balance endpoint, and
neither do OpenAI, Anthropic or a local llama-server. It is not an error and not
a zero. A provider this period spent money on appears with its spend and no
balance; one with no key says which key is missing and is not called either. The
first figure in the row is what this book recorded for that provider in the
period; the second is the provider's own. They answer different questions.

**One routine, two surfaces.** The asking lives in `blazer_common::balance`
(`for_provider`), so the TUI and the server cannot disagree about what to ask or
where. In **direct mode** the TUI asks its own providers with its own keys. In
**server mode** the accounts that matter are the server's, and the keys are the
server's too: the TUI reads `GET /api/accounts`, which is the server asking its
own providers once per request. The web's Ajustes → Costes does the same. Keys
never travel in either answer.

## `/usage`

`/usage` (`/uso`) prints into the chat, in this order:

1. the provider and model the next turn will use;
2. the subscription windows, when the provider publishes them — what is left in
   each, its length, and when it refills;
3. what this conversation has cost, with a per-model breakdown, images and video
   apart;
4. what everything has cost today, this week and this month;
5. the tokens this sitting spent, and how full the context window is.

The money figures come from the ledger, the same lines `/cost` adds up.

### The windows

A subscription (a ChatGPT plan, today) reports itself in headers on every
response — `x-codex-primary-used-percent` and its secondary — so the numbers
arrive on the turn you just spent: no polling, no extra request. They are shown
as **what is left**, the way the plan's own screen shows them, and a window is
marked `!` past 75 % used and `!!` past 90 %.

`/usage` shows every window the provider announced. The status bar shows the
shortest one always, and a longer one once it is past 80 % used — the week is
what stops you, not the afternoon.

When the provider announces none, `/usage` says so in one line. That is not a
fault: a local model and most providers publish nothing, and empty is "says
nothing", never "a full allowance". A provider Blazer knows to be a subscription
shows its plan in the status bar instead of a price, because on a flat plan a
price per token would be fiction.

### When the ledger is off

`/usage` prints no money and falls back to pricing this sitting from token counts
with the catalogue rate. That figure is labelled for what it is, and the label
travels with it or the figure is not printed: `≤` means the cache split is not
recorded and the number can only be too high, `~` means the same except that this
model charges more to write the cache than to read fresh input, so it is close
but not a ceiling. A model with no known price prints no figure at all.

## The status bar and `/status`

The bar carries what this conversation has cost, in the same money format
(`$0.0526`, with a trailing `+` when some call could not be priced), refreshed at
most once a second and only re-read when the month file changed. On a
subscription it shows the windows instead, or the word for a plan that announces
none.

`/status` repeats the same numbers for the sitting — the cache row, the last six
calls and the reason each one lost its cache — and is otherwise about tokens and
containment, not money: [`status.md`](status.md).

## Where a price comes from

Prices are in US dollars per **million** tokens, the same units models.dev
publishes. The lookup for one `(provider, model)` tries these in order, and the
first answer wins:

| Order | Source | Where it comes from |
|---|---|---|
| 1 | a price you pinned by hand | `modelOverrides` in the providers file the picker writes: `~/.blazer/providers.json`, or `BLAZER_PROVIDERS_FILE` when it is set |
| 2 | the price book | `~/.blazer/prices.json` (`BLAZER_PRICE_BOOK`): a price the provider itself published, recorded by `/probe` or by the periodic refresh; for a custom id, first its own id and then its template's id |
| 3 | the resolved provider entry | the provider files — a project's `.blazer/providers.json` included — then the models.dev cache in `~/.blazer/models.json`, then the snapshot baked into the binary |
| 4 | the template the custom provider was created from | for a custom id, the single catalogue template with the same endpoint; local/LAN endpoints and endpoints shared by several template ids never inherit an internet price |
| 5 | the model's origin | only for a call recorded with no provider, or with `unknown`: the first-party entry models.dev gives that model |
| 6 | nothing | the call is stored with no cost, and counted apart |

A price is pinned in that providers file, per model, and `plan: true` marks one
that is covered by a subscription and has no per-token price on purpose:

```json
{
  "providers": [
    {
      "id": "primalabs",
      "baseUrl": "https://api.primalabs.ai/v1",
      "contextSize": 200000,
      "modelOverrides": {
        "some-model": {
          "cost": { "input": 0.27, "output": 1.1, "cacheRead": 0.07 }
        },
        "covered-by-a-plan": { "plan": true }
      }
    }
  ]
}
```

`cacheRead` and `cacheWrite` are optional; when they are absent every prompt
token is priced at `input`. `plan: true` wins over everything below it: the model
is deliberately unpriced, and no catalogue figure is borrowed for it.

### Setting a missing price by hand

If `/cost` marks calls as `+?` / «sin precio», no price is invented. Add the
rate to `~/.blazer/prices.json` (or to the file named by `BLAZER_PRICE_BOOK`).
The outer key is the provider id exactly as the ledger records it and the inner
key is the model id. Prices are US dollars per **million** tokens:

```json
{
  "my-provider": {
    "my-model": {
      "input": 0.5,
      "output": 1.5,
      "cache_read": 0.05
    }
  }
}
```

`input` and `output` are required; `cache_read` and `cache_write` are optional.
The example numbers above only show the format — replace them with the rate your
provider actually publishes. The file is read on the next lookup; restart the
TUI/server if its price memo has already cached the pair. A manual entry for the
custom id wins over the template and catalogue prices. New calls get the new
price; older ledger lines are not rewritten.

The same rate can be pinned in `modelOverrides` in `providers.json`, as above.
Use `plan: true` instead when a subscription covers the model and no per-token
price should apply.

**A price is stamped when the call is written.** If a provider changes its rates
next month, last month's lines keep what they cost then. What the model picker
shows is the same lookup, so the figure you choose a model by is the figure the
ledger bills.

### Keeping the book current

A catalogue price goes stale, and a stale price is a wrong total that looks
right. Two things move it:

- **`/probe`** asks the active provider for the price table it publishes (a
  LiteLLM proxy such as PrimaLabs), saves it to the price book, makes one minimal
  call and compares what the provider says it charged against tokens × price.
  `/probe forget` drops the saved prices for that provider, and the catalogue
  applies again. `/probe endpoints <model>` lists an OpenRouter model's upstreams
  cheapest first, in any mode.
- **The periodic refresh** re-reads each provider's own table from time to time:
  one `GET` per provider, only when its last read is older than the interval, a
  random head start so a fleet does not arrive together, and after a failure no
  new attempt for a day. `BLAZER_PRICE_REFRESH_HOURS` sets the interval (default
  `6`; `0` turns it off). The TUI does this in direct mode and the server does
  its own. A price that moved is announced once in the open chat.

| Variable | Default | What it does |
|---|---|---|
| `BLAZER_PRICE_BOOK` | `~/.blazer/prices.json` | where the recorded prices live |
| `BLAZER_PRICE_REFRESH_HOURS` | `6` | hours between reads of each provider's table; `0` turns the reading off |

They are in [`environment.md`](environment.md) with every other variable Blazer
reads.

## How far a figure can be trusted

`cost_source` on every line, and the marks in `/cost`, say what the figure is:

| `cost_source` | Meaning | Shown as |
|---|---|---|
| `computed` | real token counts, cache split included, times a known price | `$0.0526` |
| `estimated` | the cache split was not recorded, so the whole prompt was charged at the fresh rate: a maximum, or close to it when this model charges more to write the cache than to read fresh input | `$0.0042~`, `≤` |
| `provider` | the provider said what the call cost (a generation: OpenRouter's own `cost`, or fal's billed units times its rate) | `$0.20` |
| `unknown` | no price for that model | `+?`, and `cost_usd` empty in the CSV |

An LLM call is priced from tokens and the price in force; a generation is priced
from what the provider reported if it did, else the units it billed times its
rate, else a forecast from the rate, marked `estimated`.

### What it is not

- **Not a bill.** It is arithmetic over the counts the provider sent and the
  price Blazer knows. A provider with its own markup, a promotional rate, a
  batch discount or a currency other than dollars is outside it.
- **Not an audit of a plan.** On a subscription the turn costs nothing extra, and
  the honest figure is the window, not a number of dollars.
- **Not retroactive.** A price learned later does not rewrite older lines.
- **Not complete without a server.** A TUI in direct mode books in its own
  folder; only when it has a server does the one book hold all of it. A coder
  job's calls are on the server from the start.
