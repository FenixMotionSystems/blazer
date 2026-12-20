# Deferred tools: minimal definitions in the native `tools` array

**Status:** implemented 2026-12-21 (lote 262)

## The problem

In native mode (function calling) every offered tool travels in the request's
`tools` array with its full description and its full JSON schema. A TUI session
offers ~60–90 tools, and the array weighed **~11.1k tokens** on the standard
fixture — paid on every request, while almost every session only ever calls a
handful of tools (measured over ~170 local conversations: `read_file`, `bash`,
`grep`, `edit_file` and the todos are >90% of all calls).

Text mode already solved this in lote 115: only the daily tools get a line in
the prompt, everything else is one `tool_search` away. Deferred tools bring the
same shape to the native array.

## How it works

- **The list lives in one place**: `DEFERRED_TOOLS` in
  `crates/blazer-common/src/tools.rs`. To defer a tool (or to bring one back),
  move it in or out of that constant. `ToolType::is_deferred()` reads it.
- **A deferred tool stays in the array** — no tool is added or removed
  mid-session. It travels with:
  - a **one-line description** (`ToolType::deferred_description()`): what it
    does, plus «use tool_search to read its full description and parameters
    before calling it». The swarm and sub-agent lines also name the skill to
    load for coordinating (`swarm-coordinator`, or «the corresponding skill»).
  - an **open schema** (`deferred_parameters_schema()`):
    `{"type": "object", "additionalProperties": true}` — no required keys, no
    properties.
- **The array never changes during a session.** The tool list is frozen when
  the agent is built, and the mapping tool → definition is deterministic
  (`NativeToolDef::for_surface` in `crates/blazer-common/src/llm.rs`), so every
  request of the session sends the identical array and the provider's prompt
  cache survives. This is the golden rule; a test locks it
  (`the_array_is_frozen_and_carries_the_minimal_definition`).
- **`tool_search select:<name>` returns the full definition** — description and
  schema whole — exactly as it always did; deferral changes only what the
  array carries, not the catalog.
- **Calls are validated against the full schema before they run**
  (`validate_arguments_against_schema` in `blazer-common/src/tools.rs`, hooked
  in the dispatch loop of `crates/blazer-core/src/agent/run_loop.rs`). A call
  whose arguments do not fit (missing required key, wrong JSON type, enum
  violation) is answered with the problem **and the full schema**, so the model
  corrects and repeats; the tool never runs and the refusal is announced to the
  person like any other. A call that fits executes exactly as always.

## What never defers

Even when the usage data would put a tool on the list:

- the dailies (`ToolType::is_daily()`): the file tools, bash, git, the todos,
  the plans, `ask_user`, `tool_search`, `host_capabilities`, `run_script`, the
  `super_shell` bus and the background-task pair;
- the web chat's daily drivers (`workspace_exec`, the artifact tools, canvas,
  `web_fetch`, `web_search`) — invisible in TUI usage data but daily there;
- the agent designer's seven tools: its manifest carries no `tool_search`, so a
  deferred tool there would have no door to its own schema;
- the skill-loading path (`skill_index`, `skill_read`): the swarm line sends
  the model to load a skill, and loading cannot depend on `tool_search`;
- the switch-gated families (browser, computer-use): daily in the session that
  opens the door.

The choice was made with data (lote 262, paso 1): calls per tool counted over
the local `conversation.jsonl` files, and definition weight measured on the
wire shape. The measurement and the reasoning are in the lot's report
(`~/.local/share/encargos/262/salida/medicion.md`).

## The numbers

On the TUI fixture (63 tools offered), the native array went from **11.092
tokens to 5.365** (~52% less). The ceiling test
`the_native_tools_array_stays_under_its_ceiling` in
`crates/blazer-core/src/agent/prompt_breakdown.rs` holds the line at 5.600;
the text-prompt ceilings do not move (text mode already listed only the daily
tools since lote 115).

## Where each piece lives

- The list, the one-line descriptions, the open schema, the validator:
  `crates/blazer-common/src/tools.rs` (`DEFERRED_TOOLS`,
  `deferred_description`, `deferred_parameters_schema`,
  `validate_arguments_against_schema`).
- The minimal definition in the array: `NativeToolDef::for_surface` in
  `crates/blazer-common/src/llm.rs`. Both the TUI and the server build their
  request arrays through it, so both get the same logic.
- The validation hook: the tool-call dispatch loop in
  `crates/blazer-core/src/agent/run_loop.rs`.
- The weight ceiling: `crates/blazer-core/src/agent/prompt_breakdown.rs`.

## Known limits

- Calls a `run_script` script makes go through the script engine's own gate,
  not the dispatch loop above; they are not re-validated here (the script
  author already had to know the arguments to write the call).
- The validator checks what the schema declares (required keys, JSON types,
  enums, root alternatives). Deeper constraints (array item shapes —
  `swarm_spawn`'s `members[]` entries among them —, nested `oneOf` inside
  properties, format strings) are left to the tool itself, as they always
  were.
- The schema is the contract the call is validated against. Where a handler
  is more lenient than its schema (it defaults an argument the schema
  requires, as `sub_agent` does with `type` when `profile` is set), a call
  that omits it is refused once with the full schema and the model corrects
  and repeats — the behavior the lot asks for, at the cost of one round-trip.
