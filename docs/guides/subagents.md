# Sub-agents

A sub-agent is a second agent the one you are talking to starts for one job:
"find every place this is configured", "write the tests while I fix the parser".
It gets a brief, works in the background and reports back. It is not the same
thing as the **swarm**, which is a durable team of workers that message each
other; that has its own page:
[`local-swarm.md`](local-swarm.md).

## Starting one

The tool is `sub_agent`, with three kinds:

| `type` | What it may do |
|---|---|
| `plan` | study the code and write a plan — read-only |
| `investigate` | search and report findings — read-only |
| `execute` | change code |

`task` is the brief, and it is all the child has: a sub-agent does not see your
conversation, so the context it needs goes in the brief (or in `context`).
`mode` is `blocking` (the answer comes back as the tool's result) or `async` (the
call returns a session id and the result is injected when it is done).
`profile` runs the worker on a saved profile; `provider` + `model` +
`reasoning_effort` run it on one model without a profile. A pair this host cannot
serve is refused with the list of what it can, never quietly replaced by the
parent's model.

A worker is watched in the TUI's agents panel, and `sub_agent_inject` sends it
more direction while it runs. `sub_agent_resume` starts a finished one again
with a new brief.

## Nobody is there to answer it

A child cannot stop to ask you a question, so every call it makes is decided up
front, in one place: `crates/blazer-core/src/agent/subagent_policy.rs`. There are
three answers, and `ALLOWANCES` in that file is the list — the section in
[`local-swarm.md`](local-swarm.md) mirrors it row for row, and a test fails if
the two drift apart:

- **On the list: it runs.** Reading files, searching, writing inside its own work
  folder, non-destructive commands, its own notes, and talking to its
  coordinator or team.
- **Off the list: the reviewer decides.** The child inherits the reviewer the
  coordinator has — the *Auto-mode reviewer* row of `/models`, or the server's
  `POST /api/decision` route — and is asked one question, with the brief and the
  call in hand and no tool result in sight: *is this action necessary and
  coherent with this brief, without going outside it?* What it approves runs;
  what it refuses comes back with the reason. **No reviewer is a refusal**, and
  so is a reviewer that fails or times out: a child never turns into a question
  for you.
- **The fixed refusals** — admin rights, one-line installers, deleting outside
  the work folder, forcing a push, keys and scheduled tasks, spending money,
  writing mail/GitHub/storage, asking the person, launching more children — are
  refused before the list is even read.

A connector is its own case: it can send mail or change something outside, so it
is not on the list. A child may call one only when your own `permissions.json`
already allows that call, and a connector whose card says `always_ask` is refused
outright, because a child cannot ask.

A `plan` turn is the exception to all of it: its children are how it looks
around, so they stay read-only and the mode's own rules answer.

## Cost and shape

Each child is a model call of its own, on the model you named, and its tokens are
booked like the parent's. The cheap shape is one `investigate` child per question
you would otherwise have taken two turns to answer, and an `execute` child when
the work is separable — not a child per file.
