# Coder jobs: autonomous coding on the server

A **coder job** is the autonomous coding agent. You give it a GitHub repository
and a task; it gets a workspace of its own in the runner, clones the repository,
cuts a branch, works, and is expected to finish by pushing that branch and
opening a pull request. It runs in `blazer-server`, with its shell and git in
`blazer-runner`'s jail, so nothing of it runs in your terminal.

It is the third way to program with Blazer, beside the TUI (your files, your
shell) and the web chat (a chatbot with a sandboxed runner).

## Where a job is launched

In the web app: the **Coder** tab in the sidebar, **New job**, and the form
**New autonomous job**. **Launch agent** sends it. Or by another program, with
the API below. There is no `/coder` order and no coder pane in the TUI.

## Launching jobs from another program

`POST /api/coder/jobs`, with a bearer key:

```json
{
  "request_id": "invoice-bug-41",
  "repo": "owner/name",
  "base_branch": "main",
  "prompt": "Find why the totals are rounded twice and explain it",
  "mode": "look",
  "max_cost": 0.50,
  "max_steps": 40,
  "origin": "My service"
}
```

| Field | Meaning |
|---|---|
| `request_id` | Yours, one per piece of work. Sending the same request again answers with the job it launched (200) instead of launching another (201). The same id with a different request is a 409, `request_id_reused` |
| `mode` | `look` reads and answers: the jail keeps no GitHub credential after the clone, the agent runs in `plan` and gets no connectors. `change` (the default) works on a branch and opens a pull request |
| `max_cost` | US dollars, for everything the job asks of a model, its sub-agents included. The price of a call is known when it ends, so the calls already running when the limit is reached can go past it; no other leaves. A model with no known price is refused (`no_price`). Web search providers and the model that judges permissions are not counted |
| `max_steps` | Calls to a model, sub-agents' included |
| `provider_id`, `model`, `project`, `origin` | Optional |

`GET /api/coder/jobs/{id}` answers with `state` (`cloning`, `running`,
`stopping`, `done`, `error`, `stopped`, `budget`), `finished`, `report` (the
agent's last words), `pr_url`, `cost_usd` (`null` when nobody knows),
`cost_is_minimum`, `model_calls` and `pending_question`.
`POST /api/coder/jobs/{id}/cancel` asks it to stop; it is `stopped`, and no
longer spends, only when `state` says so.

**Give a program a key of its own.** Settings → API keys: with **Repositories**
filled in (`owner/name` or `owner/*`), the key launches jobs on those
repositories, reads and cancels its own jobs, and nothing else on the server.
With such a key, `max_cost` and `max_steps` are required. The list says which
repositories it may ask for; a `change` job still works with the GitHub account
connected in the server.

A person's key or token sees every job, in the web's own format.
`DELETE /api/coder/jobs/{id}` and `POST /api/coder/jobs/{id}/resume` are for a
person only.

## What a job needs

Three things have to be in place before the form can do anything:

| Needs | What happens without it |
|---|---|
| The runner sidecar, `BLAZER_RUNNER_URL` | The server's `coder` capability is false and the Coder tab is locked — *"the coder needs the runner and this server has none"* — instead of offering a form that cannot work |
| A GitHub account connected in that server (**Connect GitHub**) | The launch is refused with `coder_no_github_account` |

The runner image carries `gh`, which the agent uses to open the pull request.

## The form

| Field | What it is |
|---|---|
| **GitHub account** | Whose token clones the repository and signs the commits. **Sync repos** lists them |
| **Repository** | `owner/repo`, as `protocol.rs` documents it and as the field's own example shows. It becomes `https://github.com/<owner>/<repo>.git` |
| **Base branch** | What is cloned and what the work is cut from. `main` by default. The agent then works on a branch of its own, `blazer-auto-<8 hex>` |
| **Project (optional)** | The job runs inside that project and brings its knowledge and memory |
| **Provider (optional)** | Otherwise the server's default. Only providers that are configured are offered |
| **Model** | Filled in from the provider when it changes |
| **The task** | *Describe what you want the agent to do.* `Attach context` and `Add spec file (.md)` add attachments to it |

## What the job does, in order

1. It takes the token of the GitHub account for that repository. No account, no
   job.
2. It creates a job-scoped workspace in the runner: `/workspaces/<workspace>/`
   with `repo/`, `scratch/` (the jail's `HOME`), `artifacts/`, `logs/` and
   `attachments/`. The server and the runner share that volume, so the agent's
   file tools read and write the clone directly while every command goes
   through the jail.
3. It clones the repository **at depth 1, single branch**, on the base branch
   you named. The token goes to the runner in the request body and reaches git
   inside the jail as an `http.extraHeader` on the clone command, which also
   leaves it in the clone's own `.git/config` — the push needs it there later.
4. Inside the jail, in one command: it prepares the commit signature — Blazer as
   author, you as co-author, unless you turned that off in Settings → **Commit
   signature** — cuts the agent branch **`blazer-auto-<8 hex>`** (the first eight
   characters of the job id), and puts `GH_TOKEN` in the login shell's profile so
   `gh` works for every command the agent runs after.
5. It runs the agent with the task. The turn's text says only what is not in
   the tools: where the clone is, which branch it is on, and that it finishes by
   committing, pushing that branch and opening a pull request with a title and a
   body that says what changed and how it was verified. Which tools it has, what
   the shell is and where commands start is the job's host-capabilities manifest,
   not that text (`coder.rs`, `host_capabilities.rs`).
6. It looks for the pull request the agent opened (`gh pr view --json url`).
   When there is none, it counts the commits ahead of the base branch to tell
   the two cases apart: nothing to propose, or work that never got to a PR.
7. The job ends as **done**, **error** or **stopped**.

**The server never commits and never pushes for the agent.** Inside the jail the
agent owns git: the pipeline runs `gh pr view` and `git rev-list --count` at the
end and nothing else.

## What runs where

| Piece | Where |
|---|---|
| The agent loop | `blazer-server` |
| `Bash` and `Git` | `blazer-runner`, in a bubblewrap jail, profile `git_lab` |
| File tools | `blazer-server`, on the shared volume (`repo/` of the job's workspace) |
| The clone, the branch and the push | Inside the jail, by the agent |

A coder job runs with the `autonomous` workload, not with the web chat's
`chat` workload, and that is why it keeps `Bash` and `Git` while the web chat
does not ([`connection-modes.md`](connection-modes.md)).

The tools the agent gets are the ones the server writes into the job's
host-capabilities manifest. Its model sees the **TUI's own set, under the TUI's
names** — `bash`, `git`, `read_file`, `edit_file`, `write_file`, `list_dir`,
`grep`, `glob`, and the rest — because that is what a coding model is trained
on. `bash` is the jail: every command the agent runs goes to the job's runner
and is executed by the same bubblewrap jail `workspace_exec` uses, starting in
the clone. The web chat's `workspace_exec` wrapper is **not** offered to a
coder job (nor its `workspace_*` family, nor the artifact tools: a job has no
panel and no download button — what it delivers is a branch and a pull
request), so the model is never told to reach for a tool it does not have. The
protocol the tools are called in, native or the `<tool_call>` text, is the one
**Provider** and **Model** resolve for the job. The server's own active model is
not its answer: a job may name a pair the server is not running.

For the approval question: the runner's jail is the containment, exactly as it
is for the web chat's `workspace_exec`, so a contained `bash` carries no risk
level and nobody is asked. What still applies is the hard guardrail in front of
every call (`hard_block_reason`: the credential store, a system place, a delete
outside the working folder, a `Forbidden` line) and the person's own rules in
`permissions.json`. Git that would lose work is **not** refused: it is graded
like any other line and runs inside the jail (decision of 13-12-2026). A job's
clone is the job's own, so there is nothing of the person's to lose in it — the
recovery point is the TUI's, where those commands run against a real checkout.

## Following it

The job panel shows **Repo**, **Branch** (`⎇ blazer-auto-…`), **Task** and a
coarse status — *cloning*, *running*, *done*, *error*, *stopped*. The
conversation is in the chat pane beside it, tool calls included: *"see the
conversation for live progress"*.

The live feed (`coder_job_started`, `coder_job_progress`, `coder_job_done`,
`coder_job_error`) reaches **the tab that launched the job**, and no other. A
tab that reloads, or a second tab, catches up by asking
`GET /api/coder/jobs` every three seconds while a job is cloning or running
(`CODER_POLL_MS`); the transcript is written to disk as the agent works, so the
list is the same story a little later.

The lines the web understands in that transcript are:

| Line | Meaning |
|---|---|
| plain text | One whole message or one whole reasoning block |
| `[tool:<name>]` | A tool call started. The replay from disk also carries its arguments |
| `[ask:{"question":"…","options":["…"]}]` | The agent is blocked on a question |
| `[stopped:{"code":…,"message":…}]` | The person pressed Stop |
| `[compacting]`, `[compacted:<auto\|micro\|emergency>:<before>:<after>]` | Compaction started and finished |
| `[pr] <url>` | A pull request was found |
| `[done:no-changes]`, `[done:no-pr:<commits>]`, `[done:no-pr]` | The job ended without a PR. The marker carries the case and the count; the sentence is the reader's, in their language |
| `[ERROR] …` | The job failed; the words after the tag are the reason the server or the agent gave |

While a job waits on a question, the input reads **Answer the agent…** and the
answer goes straight to it. Otherwise it reads **Send a clarification (without
stopping)…**: the text is injected as a user turn at the next iteration
boundary, without cutting the call in flight. **Stop generating** cancels the
job.

The sidebar lists the jobs with a status dot, the repository, the time, the task
and the branch; the delete button removes a job from the list, and refuses while
it is cloning or running — *"Cannot delete a job that is currently running or
cloning. Cancel it first."*

## How it ends

| Ending | What you see |
|---|---|
| **done**, with a PR | The panel's **Pull Request opened** card and **View PR on GitHub** |
| **done**, without a PR | A sentence in the conversation, in the reader's language: the agent finished with no new commits, or with N commits and no PR (check the log or the workspace) |
| **error** | The reason, and `[ERROR] …` in the conversation. A restart of the server becomes `coder_server_restarted`: the transcript was preserved, the process is no longer attached |
| **stopped** | *"Stopped - the worktree is preserved to resume later."*, and `[stopped:…]` |

## What the job does not do

- **There is no resume.** Stopping keeps the workspace on the runner, and the
  job cannot be reattached; the workspace is reaped after the ephemeral TTL
  (`BLAZER_RUNNER_EPHEMERAL_TTL_SECS`, seven days by default, one day in the
  compose file). A server restart ends every job that was cloning or running.
- **No concurrency limit.** Every launch starts its own workspace and its own
  agent.
- **No interactive permission gate.** Nobody is there to answer a permission
  card: what the mode would ask about goes through the decision reviewer when a
  `decision` route is configured. The one thing that can block is
  `AskUserQuestion`, answered from the web.
- **It is not a git worktree.** The workspace holds a fresh `git clone --depth
  1`; the panel's sentence about "the worktree" is the word, not the mechanism.

## See also

- [`connection-modes.md`](connection-modes.md) — the surfaces and where tools run
- [`permissions.md`](permissions.md) — what the jail covers
- [`providers.md`](providers.md) — the provider and model a job can use
- [`web.md`](web.md) — the rest of the web app
