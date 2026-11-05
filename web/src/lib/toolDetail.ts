// What a tool card shows when opened: the whole call and its whole result.

/** Past this the browser struggles to lay out one block of text. */
export const TOOL_OUTPUT_DISPLAY_CHARS = 200_000;

/** The call's arguments, readable. `args` is the raw JSON the server sent. */
export function prettyToolArgs(args: string): string {
  let value: unknown;
  try {
    value = JSON.parse(args);
  } catch {
    return args;
  }
  if (value === null || (typeof value === 'object' && Object.keys(value).length === 0)) {
    return '';
  }
  // JSON writes a line break in a string as `\n`. A script reads as a script
  // only with real ones.
  return JSON.stringify(value, null, 2).replace(/\\n/g, '\n');
}

export function toolOutputForDisplay(output: string): { text: string; hiddenChars: number } {
  return {
    text: output.slice(0, TOOL_OUTPUT_DISPLAY_CHARS),
    hiddenChars: Math.max(0, output.length - TOOL_OUTPUT_DISPLAY_CHARS),
  };
}
