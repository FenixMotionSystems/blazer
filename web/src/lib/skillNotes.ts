/**
 * Skill loads, shown for what they are.
 *
 * When the agent reads a skill it uses the ordinary `skill_read` tool, so the
 * transcript showed a generic tool row with a JSON blob for arguments. The
 * reader could see a capability being applied but not WHICH skill taught it —
 * the complaint that started this: "no sé de qué skill viene".
 *
 * Nothing new crosses the wire. The skill's name is already in the call's
 * arguments, so this is purely presentational: turn that call into a one-line
 * note naming the skill, rendered inline where the tool row would have been.
 *
 * A note is not a result to inspect, so it carries no expander — there is
 * nothing behind it. And it is a POSITIVE signal (the agent found the right
 * instructions), so it must never read as an error or a warning.
 */

import type { ToolCall } from './types';

/**
 * The wire name is `skill_read`; some providers echo back the variant spelling
 * that `ToolType::from_name` also accepts (crates/blazer-common/src/tools.rs).
 */
const SKILL_READ_NAMES = new Set(['skill_read', 'skillread']);

function isSkillRead(name: string): boolean {
  // MCP servers namespace their tools; a builtin never does, but splitting
  // costs nothing and keeps a namespaced echo from slipping past.
  const bare = name.split(/__|\./).pop() ?? name;
  return SKILL_READ_NAMES.has(bare.trim().toLowerCase());
}

/**
 * The skill this call loaded, or null when the call is not a skill load worth
 * announcing.
 *
 * A FAILED `skill_read` deliberately returns null: "Skill cargada" next to a
 * red cross is a lie, and a load that did not happen should keep the ordinary
 * tool row so the failure stays legible.
 */
export function skillLoadName(tc: ToolCall): string | null {
  if (!isSkillRead(tc.name)) return null;
  if (tc.status === 'error') return null;
  // `skill_read` is NOT always auto-approved: Ask and AcceptEdits modes gate
  // it (crates/blazer-core/src/agent/mod.rs). A note carries no buttons, so
  // swallowing this state would leave the user with no way to say yes and the
  // turn stuck. Same condition the tool row uses to show Allow/Deny; once
  // approved the call goes done and becomes a note like any other.
  if (tc.requires_approval && tc.status === 'running') return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(tc.args);
  } catch {
    return null;
  }
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return null;
  const name = (parsed as Record<string, unknown>).name;
  if (typeof name !== 'string') return null;
  const trimmed = name.trim();
  return trimmed ? trimmed : null;
}
