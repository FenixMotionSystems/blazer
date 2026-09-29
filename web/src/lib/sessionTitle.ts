// Names a chat carries before it has a real title. The server always says
// "New conversation" (it does not know the web's language), so every
// language's placeholder has to count, not just the current one.
const PLACEHOLDER_TITLES = new Set(['new conversation', 'nueva conversación', 'nuevo chat']);

export function isPlaceholderSessionTitle(title: string | null | undefined): boolean {
  const normalized = (title ?? '').trim().toLowerCase();
  return normalized === '' || PLACEHOLDER_TITLES.has(normalized);
}
