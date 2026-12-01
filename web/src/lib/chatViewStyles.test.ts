import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';

// ChatView renders no message bubble: the transcript lives in MessageList, a
// child component, and Svelte's scoped CSS never reaches a child's elements.
// Every `.msg-wrap` rule left in ChatView is therefore dead — the compiler
// lists each one as an unused selector. This guard keeps them from creeping
// back: a copied block is how they got here in the first place.
const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

const chatView = read('./components/chat/ChatView.svelte');
const messageList = read('./components/chat/MessageList.svelte');

/** Selectors in the component's <style> block that mention `.msg-wrap`. */
function msgWrapSelectors(source: string): string[] {
  const start = source.lastIndexOf('<style');
  const style = start === -1 ? '' : source.slice(start);
  return style
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => /^\.msg-wrap(\b|[.:{])/.test(line))
    .map((line) => line.replace(/\s*\{.*$/, ''));
}

describe('ChatView styles', () => {
  test('carries no dead .msg-wrap rules', () => {
    expect(msgWrapSelectors(chatView)).toEqual([]);
  });

  test('MessageList keeps the live .msg-wrap rules', () => {
    expect(msgWrapSelectors(messageList).length).toBeGreaterThan(0);
  });
});
