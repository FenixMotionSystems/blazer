/** Short display name for a model id: drops a single plain provider namespace
 *  (`primalabs-ai/DeepSeek-V4-Flash-0731` → `DeepSeek-V4-Flash-0731`), so a
 *  label never spends its width repeating the provider. */
export function formatModelLabel(modelName: string): string {
  if (!modelName) return '';
  const parts = modelName.split('/');
  if (parts.length === 2) {
    const [namespace, name] = parts;
    if (/^[a-zA-Z0-9-]+$/.test(namespace)) {
      return name;
    }
  }
  return modelName;
}
