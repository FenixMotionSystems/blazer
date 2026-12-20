import { beforeEach, describe, expect, test } from 'bun:test';
import { mount, target, tick, stubFetch } from '$lib/testing/svelte-client';
import type { ChatMessage } from '$lib/types';
import { app } from '$lib/stores/app.svelte';

// Lote 257: parity with the TUI — a compaction marker paints as ONE folded
// line (the rung + before/after tokens), not the summary text, and expands on
// demand; a finished turn's reasoning block paints folded too. The live
// stream keeps its own behaviour (the TUI expands while the model thinks and
// folds when the answer starts); this pins the folded-by-default state both
// surfaces share.

const MessageList = (await import('./MessageList.svelte')).default;

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  app.locale = 'es';
  app.activeChatId = 'session-folded';
  app.messages = [];
  app.chatMessages = {};
  app.isGenerating = false;
});

function mountMessages(messages: ChatMessage[]): HTMLElement {
  const host = target();
  mount(MessageList, { target: host, props: { messages } });
  return host;
}

const compactionMarker = (overrides?: Partial<ChatMessage>): ChatMessage =>
  ({
    id: 'compact-1',
    role: 'assistant',
    content: 'Sesión compactada · resumen · 25.7k → 491 tokens',
    compactionDetail:
      'resumen largo de la conversación\n\nMensajes: 90 → 12 · Tokens: 25700 → 491\n78 mensajes reemplazados por un resumen',
    kind: 'compaction',
    timestamp: '12:00',
    done: true,
    ...overrides,
  }) as ChatMessage;

const thinkingMessage = (overrides?: Partial<ChatMessage>): ChatMessage =>
  ({
    id: 'think-1',
    role: 'assistant',
    content: 'la respuesta',
    thinkingContent: 'pensando en voz alta sobre el problema',
    isThinking: true,
    isThinkingDone: true,
    timestamp: '12:00',
    done: true,
    ...overrides,
  }) as ChatMessage;

describe('the compaction marker starts folded', () => {
  test('paints the one-liner, not the summary, behind a closed <details>', async () => {
    const host = mountMessages([compactionMarker()]);
    await tick();

    const details = host.querySelector('details.compaction-details') as HTMLDetailsElement;
    expect(details).not.toBeNull();
    expect(details.open).toBe(false);

    const summary = host.querySelector('summary.compaction-text');
    expect(summary?.textContent?.trim()).toContain('Sesión compactada');
    expect(summary?.textContent?.trim()).toContain('25.7k');

    // The detail body exists in the DOM but the closed <details> hides it:
    // what a person sees is the one-liner alone.
    const body = host.querySelector('.compaction-body');
    expect(body).not.toBeNull();
    // happy-dom does not apply the UA stylesheet that hides a closed
    // <details>' content, so assert on the element's own state instead of
    // textContent: the fold is the `open` attribute, not a display rule.
    expect(details.open).toBe(false);
  });

  test('opens on demand and reveals the summary and the report', async () => {
    const host = mountMessages([compactionMarker()]);
    await tick();

    const summary = host.querySelector('summary.compaction-text') as HTMLElement;
    summary.click();
    await tick();

    const details = host.querySelector('details.compaction-details') as HTMLDetailsElement;
    expect(details.open).toBe(true);
    const body = host.querySelector('.compaction-body');
    expect(body?.textContent ?? '').toContain('resumen largo');
    expect(body?.textContent ?? '').toContain('reemplazados');
  });

  test('a marker with no detail paints as a plain line, no fold offered', async () => {
    const host = mountMessages([
      compactionMarker({ compactionDetail: undefined }),
    ]);
    await tick();

    expect(host.querySelector('details.compaction-details')).toBeNull();
    const text = host.querySelector('.compaction-text');
    expect(text?.textContent ?? '').toContain('Sesión compactada');
  });
});

describe('a finished turn’s reasoning starts folded', () => {
  test('the thinking content is not in the DOM until toggled', async () => {
    const host = mountMessages([thinkingMessage()]);
    await tick();

    // The toggle row is there, but the content div is not rendered at all:
    // MessageList gates it behind {#if expandedThinking.has(msg.id)}, and the
    // set starts empty — the same folded-by-default state the TUI reconstructed
    // on reload before lote 257.
    expect(host.querySelector('.think-toggle')).not.toBeNull();
    expect(host.querySelector('.think-content')).toBeNull();
  });

  test('a message with no reasoning paints no thinking block at all', async () => {
    const host = mountMessages([
      {
        id: 'plain-1',
        role: 'assistant',
        content: 'solo texto',
        timestamp: '12:00',
        done: true,
      } as ChatMessage,
    ]);
    await tick();

    expect(host.querySelector('.think-block')).toBeNull();
  });
});
