import { describe, expect, test as it } from 'bun:test';
import { prettyToolArgs, toolOutputForDisplay, TOOL_OUTPUT_DISPLAY_CHARS } from './toolDetail';

describe('prettyToolArgs', () => {
  it('lays out the JSON so a long call can be read', () => {
    expect(prettyToolArgs('{"path":"a.rs","limit":3}')).toBe('{\n  "path": "a.rs",\n  "limit": 3\n}');
  });

  it('shows a real newline in a script, not a backslash and an n', () => {
    expect(prettyToolArgs('{"command":"cd a\\nls"}')).toContain('cd a\nls');
  });

  it('leaves alone what is not JSON', () => {
    expect(prettyToolArgs('html\n<parameter name="title">')).toBe('html\n<parameter name="title">');
  });

  it('shows nothing for a call without arguments', () => {
    expect(prettyToolArgs('{}')).toBe('');
    expect(prettyToolArgs('null')).toBe('');
  });
});

describe('toolOutputForDisplay', () => {
  it('passes an ordinary output through', () => {
    expect(toolOutputForDisplay('hi')).toEqual({ text: 'hi', hiddenChars: 0 });
  });

  it('keeps a huge output from freezing the page and says how much is left out', () => {
    const shown = toolOutputForDisplay('x'.repeat(TOOL_OUTPUT_DISPLAY_CHARS + 5));
    expect(shown.text.length).toBe(TOOL_OUTPUT_DISPLAY_CHARS);
    expect(shown.hiddenChars).toBe(5);
  });
});
