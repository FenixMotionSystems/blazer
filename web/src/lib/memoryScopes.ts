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
