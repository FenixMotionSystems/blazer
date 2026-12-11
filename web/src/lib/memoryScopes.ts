/**
 * Names for the Memory screen's groups. On the server each memory file lives
 * in a "scope"; for the person reading the screen that is *where the note
 * applies*: everywhere (`workspace`) or in one project (`project:<name>`).
 */

type MemoryCopy = {
  memoryGeneral: string;
  memoryProject: string;
  memoryManaged: string;
  memoryUser: string;
  memoryLocal: string;
  memoryPlatform: string;
  memoryFileOne: string;
  memoryFileMany: string;
};

export function memoryScopeLabel(scope: string, copy: MemoryCopy): string {
  if (scope.startsWith('project:')) {
    return `${copy.memoryProject} · ${scope.slice('project:'.length)}`;
  }
  const names: Record<string, string> = {
    workspace: copy.memoryGeneral,
    global: copy.memoryGeneral,
    project: copy.memoryProject,
    managed: copy.memoryManaged,
    user: copy.memoryUser,
    local: copy.memoryLocal,
    platform: copy.memoryPlatform,
  };
  return names[scope] ?? scope;
}

export function memoryFileCount(count: number, copy: MemoryCopy): string {
  return (count === 1 ? copy.memoryFileOne : copy.memoryFileMany).replace('{n}', String(count));
}

/** Where a note can be filed: the general memory (`workspace`, the "General"
 *  the panel names) and one folder per project (lote 206, decision Memoria 7 —
 *  «Mover a…»: General ↔ un proyecto). */
export function memoryTargets(projects: { slug: string; name?: string }[]): string[] {
  const targets = ['workspace'];
  for (const project of projects) {
    const slug = project.slug?.trim();
    if (!slug) continue;
    const scope = `project:${slug}`;
    if (!targets.includes(scope)) targets.push(scope);
  }
  return targets;
}

/** A note's file name, or what is wrong with it.
 *
 *  The same rules the server applies to a name before it touches a path
 *  (`safe_name` in `memory_api.rs`): a note is one `.md` file inside its folder,
 *  so a slash, a `..` or a missing extension would either be refused after the
 *  write or land somewhere nobody asked for. Checked here first so the person is
 *  told before the request, not after. */
export function memoryNoteName(raw: string): { name: string } | { problem: 'empty' | 'invalid' } {
  const name = raw.trim();
  if (!name) return { problem: 'empty' };
  if (name.includes('/') || name.includes('\\') || name.includes('..')) return { problem: 'invalid' };
  if (name.startsWith('.')) return { problem: 'invalid' };
  if (!name.endsWith('.md') || name.length < 4) return { problem: 'invalid' };
  return { name };
}
