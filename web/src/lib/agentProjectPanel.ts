export type AgentTab =
  | { kind: 'project' }
  | { kind: 'agent'; slug: string }
  | { kind: 'draft'; id: string };

/**
 * Which tab the horizontal strip should land on when a project is opened.
 * Exactly 1 agent: jump straight to it (today's zero-friction single-agent
 * behavior). 0 or 2+ agents: land on "Proyecto" — for 0 agents that's the
 * only real content today; for 2+ there's no single "right" agent to guess.
 */
export function defaultAgentTab(agents: { slug: string }[]): AgentTab {
  if (agents.length === 1) return { kind: 'agent', slug: agents[0].slug };
  return { kind: 'project' };
}

/** The copy `designerOpeners` reads. Passed in, so the list is pure and testable. */
export interface DesignerOpenersCopy {
  agentOpenerSummarize: string;
  agentOpenerWriteBlog: string;
  agentOpenerResearch: string;
}

/**
 * The examples offered under the designer's fixed greeting.
 *
 * Opening a draft used to send "Hello, I want to create a new agent" by itself,
 * spending a whole turn (~5,500 prompt tokens) before anybody typed. Now the
 * model is called only when the person writes or picks one of these; picking
 * one sends that text as their first message, same path as typing it.
 */
export function designerOpeners(copy: DesignerOpenersCopy): string[] {
  return [copy.agentOpenerSummarize, copy.agentOpenerWriteBlog, copy.agentOpenerResearch];
}

/**
 * Whether an agent draft has anything worth keeping — used to decide if
 * discarding it (the tab's X) needs a confirmation. A brand-new empty draft can
 * be dropped silently; one the user (or the designer) has started filling in
 * should not vanish on a stray click.
 *
 * Any message at all counts: the draft opens with a fixed greeting and no turn
 * ("the greeting without a turn", 30-11), so message #1 in the designer chat is
 * always something the person typed or picked from the examples.
 */
export function draftHasContent(
  form: { name?: string; description?: string; system_prompt?: string } | null | undefined,
  messageCount: number,
): boolean {
  if (messageCount > 0) return true; // any real message in the designer chat
  if (!form) return false;
  return Boolean(
    form.name?.trim() || form.description?.trim() || form.system_prompt?.trim(),
  );
}

/** What one trial run of the draft answers (`POST …/test-agent`). */
export interface ProbeReport {
  answer: string;
  tools?: string[];
  model?: string;
  tokens?: number;
}

/** The copy `probeMetaLine` reads. Passed in, so the line is pure and testable. */
export interface ProbeCopy {
  probeTrialTools: string;
  probeTrialNone: string;
  probeTrialTokens: string;
  probeTrialModel: string;
}

/**
 * The line under a trial answer: what the agent used, on which model, and what
 * it cost. A trial is a real turn, so the person has to see that it spent
 * something and what it touched — the preview pane used to say "sin ejecución
 * de herramientas" and show a reply no chat would ever produce (P16).
 *
 * Repeats are counted (`read_file ×2`), because two reads is a different answer
 * from one and the panel is where the person judges whether the agent is
 * thrashing.
 */
export function probeMetaLine(
  report: ProbeReport,
  copy: ProbeCopy,
  formatNumber: (value: number) => string = (value) => String(value),
): string {
  const counts = new Map<string, number>();
  for (const tool of report.tools ?? []) {
    if (!tool) continue;
    counts.set(tool, (counts.get(tool) ?? 0) + 1);
  }
  const tools = counts.size
    ? [...counts].map(([name, count]) => (count > 1 ? `${name} ×${count}` : name)).join(', ')
    : copy.probeTrialNone;
  return [
    `${copy.probeTrialTools}: ${tools}`,
    `${copy.probeTrialModel}: ${report.model?.trim() || '—'}`,
    `${formatNumber(report.tokens ?? 0)} ${copy.probeTrialTokens}`,
  ].join(' · ');
}

// --- The form's tools, by family (DA4)--------------------------------------
//
// P10: the form offered fifteen names written by hand, six of which are not
// tools at all (`file_read`, `file_write`, `image`, `computer_use`, `memory`,
// `skills`), so blocking them blocked nothing. The server owns one table
// (`agent_tool_families()` in blazer-common, served by `GET /api/agent-tools`,
// the table the designer reads too), and the form paints that.

/** One family of tools, as `GET /api/agent-tools` sends it. */
export interface AgentToolFamily {
  key: string;
  label: string;
  label_es: string;
  paid: boolean;
  reaches_outside: boolean;
  tools: string[];
}

/** A family's switch: fully on, fully off, or half blocked by the designer. */
export type FamilyBlockState = 'on' | 'off' | 'mixed';

/**
 * What the switch for one family says.
 *
 * `mixed` is a real state, not a rounding: the designer blocks one tool by name
 * (`mail_write` but not `mail_read`), and a switch that called that "on" would
 * be claiming a capability the agent does not have.
 */
export function familyBlockState(family: AgentToolFamily, blocked: string[]): FamilyBlockState {
  const toolSet = new Set(family.tools);
  const blockedInFamily = blocked.filter((tool) => toolSet.has(tool)).length;
  if (blockedInFamily === 0) return 'on';
  if (blockedInFamily === family.tools.length) return 'off';
  return 'mixed';
}

/**
 * The blocked list after switching one family.
 *
 * Turning a family off blocks every one of its tools; turning it on unblocks
 * exactly its tools and leaves every other block alone. Names are not
 * duplicated, and the order of the list is preserved so a save is not a
 * rewrite.
 */
export function withFamilyEnabled(
  family: AgentToolFamily,
  blocked: string[],
  enabled: boolean,
): string[] {
  const toolSet = new Set(family.tools);
  const kept = blocked.filter((tool) => !toolSet.has(tool));
  if (enabled) return kept;
  const added = family.tools.filter((tool) => !kept.includes(tool));
  return [...kept, ...added];
}

/** Blocked names that belong to no family: left over from the old fake list. */
export function unknownBlockedTools(blocked: string[], families: AgentToolFamily[]): string[] {
  const known = new Set(families.flatMap((family) => family.tools));
  return blocked.filter((tool) => !known.has(tool));
}

/** A family's name in the person's language, falling back to the English one. */
export function familyLabel(family: AgentToolFamily, locale: 'es' | 'en'): string {
  return locale === 'en' ? family.label : family.label_es || family.label;
}

// --- The advanced section (DA4) --------------------------------------------

/** The copy `permissionModeOptions` reads. */
export interface PermissionModeCopy {
  modeDefault: string;
  modeAsk: string;
  modeEdit: string;
  modeAuto: string;
  modePlan: string;
  modeYolo: string;
}

/**
 * The permission modes an agent file may hold, in the order the form shows
 * them.
 *
 * The values are not invented here: `PermissionMode` in blazer-core is a closed
 * enum serialized with `rename_all = "snake_case"`, so a value outside this
 * list makes the whole save fail with a 400 and the panel would not know why.
 * `swarm` is left out on purpose: it is for sub-agent swarms, not for a project
 * specialist.
 */
export function permissionModeOptions(
  copy: PermissionModeCopy,
): { value: string; label: string }[] {
  return [
    { value: 'default', label: copy.modeDefault },
    { value: 'ask', label: copy.modeAsk },
    { value: 'accept_edits', label: copy.modeEdit },
    { value: 'bypass_permissions', label: copy.modeAuto },
    { value: 'plan', label: copy.modePlan },
    { value: 'yolo', label: copy.modeYolo },
  ];
}

/** `enable_thinking` as the form's three-way dropdown holds it. */
export function thinkingChoice(value: boolean | null | undefined): '' | 'on' | 'off' {
  if (value === true) return 'on';
  if (value === false) return 'off';
  return '';
}

/** The dropdown's answer back into the file's `Option<bool>`. */
export function thinkingFromChoice(choice: string): boolean | null {
  if (choice === 'on') return true;
  if (choice === 'off') return false;
  return null;
}

// --- What the instructions cost (DA4) --------------------------------------

/**
 * An agent's instructions in tokens, as the form says it under the field.
 *
 * Characters ÷ 4, the same estimate the server's validation prints (DA2): an
 * honest approximation, and the point is the order of magnitude ("this is 40
 * tokens" vs "this is 1.800"), not the digit. The real count is the tokenizer's
 * and only the model server knows it.
 */
export function instructionTokenEstimate(text: string | null | undefined): number {
  const trimmed = (text ?? '').trim();
  return trimmed.length === 0 ? 0 : Math.ceil(trimmed.length / 4);
}

// --- Versions and what changed between two of them (DA4) --------------------
//
// P18: Guardar overwrote the file. There was no way back and no way to see what
// the designer had changed, so a bad set of instructions was permanent. The
// server keeps the last twenty saves (`GET …/agents/<slug>/history`) and this
// is how the panel says what moved, field by field.

/** The parts of an agent the panel compares. Looser than `AgentDefinition`. */
export interface AgentLike {
  name?: string;
  description?: string;
  system_prompt?: string;
  recommended_model?: string | null;
  tools_blocked?: string[];
  conversation_starters?: string[];
  max_iterations?: number | null;
  permission_mode?: string;
  generation?: { temperature?: number | null; enable_thinking?: boolean | null } | null;
}

/** One comparable field of an agent, in the order the form shows them. */
export type AgentDiffField =
  | 'name'
  | 'description'
  | 'instructions'
  | 'recommendedModel'
  | 'toolsBlocked'
  | 'starters'
  | 'maxSteps'
  | 'permissionMode'
  | 'temperature'
  | 'thinking';

/** The copy `diffFieldLabel` and `diffAgentFields` read. */
export interface AgentDiffCopy {
  name: string;
  description: string;
  instructions: string;
  model: string;
  tools: string;
  starters: string;
  maxSteps: string;
  permissions: string;
  temperature: string;
  thinking: string;
  on: string;
  off: string;
  empty: string;
  permissionLabel: (value: string) => string;
}

/** One line of «Ver cambios»: the field, and what it was and is. */
export interface AgentFieldDiff {
  field: AgentDiffField;
  label: string;
  before: string;
  after: string;
}

/** The field's name in the person's language. */
export function diffFieldLabel(field: AgentDiffField, copy: AgentDiffCopy): string {
  switch (field) {
    case 'name': return copy.name;
    case 'description': return copy.description;
    case 'instructions': return copy.instructions;
    case 'recommendedModel': return copy.model;
    case 'toolsBlocked': return copy.tools;
    case 'starters': return copy.starters;
    case 'maxSteps': return copy.maxSteps;
    case 'permissionMode': return copy.permissions;
    case 'temperature': return copy.temperature;
    case 'thinking': return copy.thinking;
  }
}

/** A value as the diff paints it: text as it stands, lists as a sorted set. */
function diffText(value: unknown, copy: AgentDiffCopy): string {
  if (value === null || value === undefined) return copy.empty;
  if (Array.isArray(value)) {
    const names = [...new Set(value.map(String).map((name) => name.trim()).filter(Boolean))].sort();
    return names.length ? names.join(', ') : copy.empty;
  }
  if (typeof value === 'boolean') return value ? copy.on : copy.off;
  if (typeof value === 'number') return String(value);
  const text = String(value).trim();
  return text.length ? text : copy.empty;
}

/**
 * What changed between two agents, field by field.
 *
 * A list is compared as a set of names: the order the designer wrote a block
 * list in is not a change. Text is compared trimmed, because the file trims the
 * instructions when it saves them and a trailing space is not a version.
 * `copy` is passed in; without it the values read as raw names.
 */
export function diffAgentFields(
  before: AgentLike,
  after: AgentLike,
  copy?: AgentDiffCopy,
): AgentFieldDiff[] {
  const labels: AgentDiffCopy = copy ?? {
    name: 'name',
    description: 'description',
    instructions: 'instructions',
    model: 'model',
    tools: 'tools',
    starters: 'starters',
    maxSteps: 'max steps',
    permissions: 'permissions',
    temperature: 'temperature',
    thinking: 'thinking',
    on: 'on',
    off: 'off',
    empty: '',
    permissionLabel: (value: string) => value,
  };
  const rows: { field: AgentDiffField; a: unknown; b: unknown }[] = [
    { field: 'name', a: before.name, b: after.name },
    { field: 'description', a: before.description, b: after.description },
    { field: 'instructions', a: before.system_prompt, b: after.system_prompt },
    { field: 'recommendedModel', a: before.recommended_model, b: after.recommended_model },
    { field: 'toolsBlocked', a: before.tools_blocked, b: after.tools_blocked },
    { field: 'starters', a: before.conversation_starters, b: after.conversation_starters },
    { field: 'maxSteps', a: before.max_iterations, b: after.max_iterations },
    { field: 'permissionMode', a: before.permission_mode, b: after.permission_mode },
    { field: 'temperature', a: before.generation?.temperature, b: after.generation?.temperature },
    { field: 'thinking', a: before.generation?.enable_thinking, b: after.generation?.enable_thinking },
  ];
  const out: AgentFieldDiff[] = [];
  for (const row of rows) {
    // The permission mode is a closed set of names, and «accept_edits» is not
    // what the form calls it: the copy names it.
    const asText = row.field === 'permissionMode'
      ? (value: unknown) => (typeof value === 'string' && value.trim()
        ? labels.permissionLabel(value.trim())
        : labels.empty)
      : (value: unknown) => diffText(value, labels);
    const beforeText = asText(row.a);
    const afterText = asText(row.b);
    if (beforeText === afterText) continue;
    out.push({ field: row.field, label: diffFieldLabel(row.field, labels), before: beforeText, after: afterText });
  }
  return out;
}

/**
 * A version's stamp as the person reads it.
 *
 * The server stores UTC (`2026-12-01T23:10:00Z`); the browser paints its own
 * timezone and its own order of day and month, which is the whole point of not
 * pasting the file name into the list.
 */
export function formatVersionDate(iso: string, locale: 'es' | 'en'): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return date.toLocaleString(locale === 'en' ? 'en-GB' : 'es-ES', {
    dateStyle: 'short',
    timeStyle: 'short',
  });
}

/** One folder that announced itself as linked to the project (DA6). */
export interface LinkedFolder {
  machine: string;
  path: string;
  updatedAt?: string;
}

/**
 * A linked folder as one line: the machine, then the folder as that machine
 * spells it.
 *
 * The two computers of one project do not share a path — `D:\x` on the PC and
 * `/home/user/proyectos/x` on the laptop are the same project — so the line
 * shows both halves and normalises neither: the path is how the person
 * recognises which folder of which machine is talking to this project.
 */
export function linkedFolderLabel(folder: LinkedFolder): string {
  return `${folder.machine.trim()} · ${folder.path.trim()}`;
}
