import { describe, test, expect } from 'bun:test';
import { readFileSync } from 'node:fs';
import { designerOpeners, defaultAgentTab, draftHasContent, probeMetaLine } from './agentProjectPanel';
import { I18N } from './i18n';

const PANEL_SOURCE = readFileSync(
  new URL('./components/agentes/AgentProjectPanel.svelte', import.meta.url),
  'utf8',
);

const WS_SOURCE = readFileSync(new URL('./stores/ws.svelte.ts', import.meta.url), 'utf8');

/**
 * Every `$effect(...)` call in a component, source order.
 *
 * Hand-rolled because a regex stops at the first `)` and a `//` note with a
 * parenthesis would end a block early. Quotes and comments are tracked so the
 * scan cannot be fooled by them; the test then checks that the scan found as
 * many blocks as the file has `$effect(`, so a shape it cannot parse fails
 * loudly instead of passing vacuously.
 */
function effectBlocks(source: string): string[] {
  const blocks: string[] = [];
  const needle = '$effect(';
  let from = 0;
  for (;;) {
    const start = source.indexOf(needle, from);
    if (start < 0) return blocks;
    let depth = 0;
    let quote: '"' | "'" | '`' | null = null;
    let i = start + needle.length - 1; // on the opening parenthesis
    for (; i < source.length; i += 1) {
      const ch = source[i];
      if (quote) {
        if (ch === '\\') i += 1;
        else if (ch === quote) quote = null;
        continue;
      }
      if (ch === '"' || ch === "'" || ch === '`') {
        quote = ch;
        continue;
      }
      if (ch === '/' && source[i + 1] === '/') {
        const end = source.indexOf('\n', i);
        i = end < 0 ? source.length : end;
        continue;
      }
      if (ch === '/' && source[i + 1] === '*') {
        const end = source.indexOf('*/', i + 2);
        i = end < 0 ? source.length : end + 1;
        continue;
      }
      if (ch === '(') depth += 1;
      else if (ch === ')') {
        depth -= 1;
        if (depth === 0) break;
      }
    }
    blocks.push(source.slice(start, i + 1));
    from = i + 1;
  }
}

describe('opening a draft', () => {
  test('sends no message by itself: no $effect calls the designer', () => {
    // The regression this guards: an $effect greeted the designer with
    // "Hello, I want to create a new agent" on open, which spent a whole turn
    // (~5,500 prompt tokens) before anybody typed. The model is called only
    // when the person writes or picks an example.
    const blocks = effectBlocks(PANEL_SOURCE);

    expect(blocks).toHaveLength(PANEL_SOURCE.split('$effect(').length - 1);
    expect(blocks.filter((b) => /sendBuilderChatMessage|designerController\.send\(/.test(b))).toEqual([]);
    // The click path is still there, so the guard cannot pass by the send
    // having been removed from the panel altogether.
    expect(PANEL_SOURCE).toContain('sendBuilderChatMessage');
  });
});

describe('the draft lives on the server', () => {
  test('the designer chat does not send the draft with every message', () => {
    // DA2: the draft used to ride in each message (`agent_draft`), which is what
    // kept the system prompt changing and the model server re-reading the whole
    // conversation (P2). The server holds it now.
    expect(WS_SOURCE).not.toContain('agent_draft:');
    // The project goes instead: it is how the designer reads the documents and
    // the agents it has to talk about.
    expect(WS_SOURCE).toContain('project: projectSlug');
    expect(WS_SOURCE).toContain('export function sendBuilderChatMessage(content: string, projectSlug: string)');
  });

  test('the panel paints its form from the agent_draft frame', () => {
    // The server runs `update_agent_draft` now; the form is filled from the
    // frame it emits, not from a patch this client applies on its own.
    expect(WS_SOURCE).toContain("case 'agent_draft':");
    expect(PANEL_SOURCE).toContain('ws.onAgentDraft =');
    expect(PANEL_SOURCE).toContain('applyServerDraft(');
    expect(PANEL_SOURCE).not.toContain('applyAgentDraftPatch');
    // And the old client-side answer to the tool is gone: two truths were one
    // too many.
    expect(WS_SOURCE).not.toContain('Agent draft updated.');
  });

  test('a hand edit in Configurar is saved to the server', () => {
    // Task 5: what the person types by hand is the newest word on a field, and
    // the designer hears about it at the end of its next message.
    expect(PANEL_SOURCE).toContain('scheduleDraftSave()');
    expect(PANEL_SOURCE).toContain('/api/designer-sessions/${sessionId}/draft');
    expect(PANEL_SOURCE).toContain("method: 'PUT'");
  });

  test('reloading reads the draft back instead of losing it', () => {
    // P17: the draft and the designer chat died with the tab.
    expect(PANEL_SOURCE).toContain('blazer.designer-session.');
    expect(PANEL_SOURCE).toContain('restoreDraft(');
  });
});

describe('designerOpeners', () => {
  // Every locale the app ships, so a third one cannot arrive with two examples
  // or with the same example twice.
  for (const locale of Object.keys(I18N) as (keyof typeof I18N)[]) {
    test(`offers exactly three distinct, non-empty examples in ${locale}`, () => {
      const openers = designerOpeners(I18N[locale]);
      expect(openers).toHaveLength(3);
      for (const opener of openers) {
        expect(opener.trim().length).toBeGreaterThan(0);
      }
      expect(new Set(openers).size).toBe(3);
    });
  }
});

describe('draftHasContent', () => {
  test('a brand-new draft with no messages is discardable silently', () => {
    expect(draftHasContent({ name: '', description: '', system_prompt: '' }, 0)).toBe(false);
    expect(draftHasContent(null, 0)).toBe(false);
    expect(draftHasContent({}, 0)).toBe(false);
  });

  test('the first real message counts as content', () => {
    // The designer no longer greets with a turn of its own: the greeting is
    // fixed text and never becomes a chat message, so message #1 is always
    // something the person typed or picked.
    expect(draftHasContent({}, 1)).toBe(true);
    expect(draftHasContent({ name: '', description: '', system_prompt: '' }, 1)).toBe(true);
    expect(draftHasContent({}, 3)).toBe(true);
  });

  test('a filled field counts as content', () => {
    expect(draftHasContent({ name: 'Agente X' }, 0)).toBe(true);
    expect(draftHasContent({ description: 'hace algo' }, 0)).toBe(true);
    expect(draftHasContent({ system_prompt: 'Eres...' }, 0)).toBe(true);
  });

  test('whitespace-only fields do not count', () => {
    expect(draftHasContent({ name: '   ', description: '  ' }, 0)).toBe(false);
  });
});

describe('the trial run (Probar)', () => {
  test('the panel tries the real agent, not a preview prompt', () => {
    // DA3, task 1. The tab posted the form to `/api/backend/complete` with a
    // `[PREVIEW MODE]` system prompt: another prompt, no tools, the active
    // model (P16). What the person saw there was not the agent they built.
    expect(PANEL_SOURCE).not.toContain('/api/backend/complete');
    expect(PANEL_SOURCE).not.toContain('PREVIEW MODE');
    expect(PANEL_SOURCE).toContain('/test-agent`');
    // The draft the trial reads is the server's copy: the debounced save is
    // flushed first, or a keystroke 300 ms before «Probar» would be missing.
    expect(PANEL_SOURCE).toContain('await saveDraftNow()');
    // The pane says what a trial is, instead of claiming nothing runs.
    expect(PANEL_SOURCE).not.toContain('Sin ejecución de herramientas');
    expect(PANEL_SOURCE).toContain('copy.probeTrialHint');
  });

  test('what the trial used and cost is painted under the answer', () => {
    expect(PANEL_SOURCE).toContain('testReport = report');
    expect(PANEL_SOURCE).toContain('probeMetaLine(testReport');
  });
});

describe('probeMetaLine', () => {
  const copy = {
    probeTrialTools: 'Tools used',
    probeTrialNone: 'none',
    probeTrialTokens: 'tokens',
    probeTrialModel: 'Model',
  };

  test('names the tools, repeats included, the model and the tokens', () => {
    const line = probeMetaLine(
      {
        answer: 'hola',
        tools: ['read_file', 'read_file', 'knowledge_search'],
        model: 'inkling',
        tokens: 1940,
      },
      copy,
      (value) => value.toString().replace(/\B(?=(\d{3})+(?!\d))/g, '.'),
    );
    expect(line).toBe('Tools used: read_file ×2, knowledge_search · Model: inkling · 1.940 tokens');
  });

  test('an agent that used no tool says so instead of showing nothing', () => {
    // Answer 3 of the design: an agent with no tools is a perfectly good agent,
    // and a trial of one has to read like a finished turn, not a gap.
    const line = probeMetaLine({ answer: 'hola', tools: [], model: 'inkling', tokens: 812 }, copy);
    expect(line).toContain('Tools used: none');
    expect(line).toContain('812 tokens');
  });

  test('a report with no model still paints a line', () => {
    const line = probeMetaLine({ answer: 'hola', tokens: 0 }, copy);
    expect(line).toContain('Model: —');
    expect(line).toContain('0 tokens');
  });
});

describe('defaultAgentTab', () => {
  test('selects project tab when there are no agents', () => {
    expect(defaultAgentTab([])).toEqual({ kind: 'project' });
  });

  test('selects the single agent when there is exactly one', () => {
    expect(defaultAgentTab([{ slug: 'a' }]))
      .toEqual({ kind: 'agent', slug: 'a' });
  });

  test('selects project tab (not the first agent) when there are 2+', () => {
    expect(defaultAgentTab([{ slug: 'a' }, { slug: 'b' }]))
      .toEqual({ kind: 'project' });
  });
});

describe('the fields the form does and does not edit (DA3, task 4)', () => {
  test('the form no longer offers mcp', () => {
    // P12: an agent's `mcp` list was saved and read by nobody. The form stopped
    // offering it, and the server keeps whatever the file already carries.
    expect(PANEL_SOURCE).not.toContain('mcp:');
  });

  test('the form shows the step ceiling and the draft can set it', () => {
    // «Máx. pasos» was saved and never applied; it is applied now, so it is
    // editable. The draft calls it `max_steps`, the agent file calls it
    // `max_iterations`: the translation lives in the frame handler.
    expect(PANEL_SOURCE).toContain('Máx. pasos');
    expect(PANEL_SOURCE).toContain('draft.max_steps');
    expect(PANEL_SOURCE).toContain('max_iterations');
  });
});
