# Permissions, modes and the jail

Two different things decide what the agent may do: your **rules**, which name a
tool and an argument, and the **mode**, which decides who answers for everything
the rules do not cover. Neither replaces the hard refusals at the bottom.

## The rules file

`~/.blazer/permissions.json` is yours; `.blazer/permissions.json` inside a
project is that project's. The agent re-reads both, so an edit applies to the
next call without a restart. The shape is three lists of patterns:

```json
{
  "deny":  ["bash(rm -rf *)", "write_file(.env*)"],
  "ask":   ["bash(git push*)", "web_fetch"],
  "allow": ["bash(cargo test*)", "bash(cargo check*)"]
}
```

- A pattern is `tool(argument-prefix)`, or just `tool` for every call of it.
- `deny` wins over `ask`, and `ask` over `allow`.
- `allow` skips the question for an ordinary call. It never skips a tool that
  always asks (money, skills, a connector whose card says `always_ask`), and it
  never reaches a level the mode refuses outright.
- `mcp_call` names a server and a tool: `mcp_call(mail/mail_send)`,
  `mcp_call(mail/*)`.

`examples/permissions.example.json` is the file to copy. The TUI edits the same
rules with `/permisos`, and the web with Settings → Permissions.

## Modes

The mode is chosen with `/mode`. The name you see on screen is not always the
name in the file or in the tool the model calls, which is why the second column
is here:

| On screen | `switch_mode` / config | What it decides |
|---|---|---|
| `chat` | `default` | reading passes; anything that changes something asks |
| `ask` | `ask` | everything asks, reading included — the mode for a conversation you want to watch call by call |
| `edit` | `accept_edits` | reading, edits, moves and its own notes pass; the rest asks |
| `auto` | `bypass_permissions` | almost everything passes; a `High` action goes to the reviewer, a `Critical` one still asks |
| `plan` | `plan` | read-only: reading and the plan file pass, everything else is refused instead of asked |
| `swarm` | `swarm` | nobody is there to answer: critical actions are refused, the rest passes |
| `yolo` | `yolo` | asks nothing; only the hard refusals and the always-ask tools stop a call. User-chosen only: the model cannot switch into it |

`swarm` is not a `/mode` choice: a session enters it when it becomes the
coordinator of a team, and leaves it with the team.

Every shell command is graded before any of this (`Safe`, `Low`, `Medium`,
`High`, `Critical`, `Forbidden`), and a write that leaves the working folder is
a `High` action. The matrix is `decision_for` in
`crates/blazer-core/src/tools/bash_classifier.rs`; the modes are `PermissionMode`
in `crates/blazer-core/src/agent_profile.rs`.

## The reviewer

In `auto`, nobody reads every `High` action, so a **decision model** does: a
small local model asked fixed yes/no questions over `POST /v1/systemone` in
direct mode, or the server's `POST /api/decision` route. It is the *Auto-mode
reviewer* row of `/models` (`decision_provider_id` on the server). The mean of
its answers above a threshold blocks the call.

- No reviewer configured: the action passes, as it did before the reviewer
  existed. That is the one setting where "unset" is not a safe default, so choose
  one if you use `auto`.
- A reviewer that fails or times out asks you instead of guessing.
- A sub-agent never asks you: an action of its own that is off its list goes to
  the same reviewer, and no reviewer there is a refusal. See
  [`guides/subagents.md`](guides/subagents.md).

## What the jail covers, and what it does not

The sandbox is `blazer-runner`, and its jail is built on **bubblewrap**
(`crates/blazer-common/src/sandbox.rs`): a read-only system, only the workspace
folders writable, `HOME` and `/tmp` pointed at the workspace's scratch, a
wall-clock timeout per command, and memory, process and CPU caps per run through
cgroup v2 where the host allows it
(`crates/blazer-runner/src/cgroup.rs`). Where cgroups are not writable — a dev
box with no delegated cgroup — the run goes ahead without those caps and logs
it; the container's own limits stay.

What that covers: the **web chat's** `workspace_exec`, and the **coder jobs**
that run in the same jail. What it does not cover:

- **The TUI.** It executes its own tools, as you, on your machine, so there is
  no jail between the agent and your files. The rules and the modes above are
  the boundary; `plan` and a narrow `allow` list are the answer today.
- **A local MCP connector.** Blazer starts it as your user; it can read what you
  read. See [`connectors.md`](connectors.md).
- **Windows.** The jail is bubblewrap, which is Linux. Isolation on Windows is
  planned and not built.

The hard refusals come first, in every mode and before any reviewer is asked.
They are `hard_block_reason` in `crates/blazer-core/src/tools/guardrails.rs`:
reading the credential store, writing into a system place (`/etc`, `/usr`,
`C:\Windows`…), deleting or moving outside the working folder, and any command
the classifier grades `Forbidden` — formatting a disk, shredding a device,
wiping a protected tree. A sub-agent has its own fixed list on top of these,
because it has nobody to ask; it is in [`guides/subagents.md`](guides/subagents.md).
