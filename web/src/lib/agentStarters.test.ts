import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { MAX_STARTERS, startersFor } from './agentStarters';

const CHAT_VIEW = readFileSync(
  new URL('./components/chat/ChatView.svelte', import.meta.url),
  'utf8',
);

const AGENT = {
  slug: 'facturas',
  name: 'Lector de facturas',
  description: 'Saca los importes de un PDF',
  conversationStarters: ['Resume esta factura', '¿Cuánto he pagado este mes?'],
};

describe('startersFor', () => {
  test('a project with one agent and starters offers them, in file order', () => {
    expect(startersFor({ agents: [AGENT] }, null)).toEqual([
      'Resume esta factura',
      '¿Cuánto he pagado este mes?',
    ]);
  });

  test('no project, no agents or no starters → nothing to offer', () => {
    expect(startersFor(null, null)).toEqual([]);
    expect(startersFor({}, 'facturas')).toEqual([]);
    expect(startersFor({ agents: [] }, null)).toEqual([]);
    expect(startersFor({ agents: [{ slug: 'x' }] }, null)).toEqual([]);
    expect(startersFor({ agents: [{ slug: 'x', conversationStarters: [] }] }, 'x')).toEqual([]);
  });

  test('the named agent wins over the first one', () => {
    const project = {
      agents: [
        AGENT,
        { slug: 'revisor', conversationStarters: ['Revisa este contrato'] },
      ],
    };
    expect(startersFor(project, 'revisor')).toEqual(['Revisa este contrato']);
    // Without a name the header shows the first agent, so its starters are the
    // honest ones to offer.
    expect(startersFor(project, null)).toEqual(AGENT.conversationStarters);
    expect(startersFor(project, '  ')).toEqual(AGENT.conversationStarters);
  });

  test('an agent the project no longer has offers nothing', () => {
    // The turn would run on the generic prompt: that agent's sentences would
    // promise something this conversation cannot do.
    expect(startersFor({ agents: [AGENT] }, 'borrado')).toEqual([]);
  });

  test('blank entries are dropped, text is trimmed and duplicates keep one place', () => {
    const project = {
      agents: [
        {
          slug: 'x',
          conversationStarters: ['  Resume esto  ', '', '   ', 'Resume esto', 'Otra cosa'],
        },
      ],
    };
    expect(startersFor(project, 'x')).toEqual(['Resume esto', 'Otra cosa']);
  });

  test('a hand-edited file with too many keeps the first six', () => {
    const many = Array.from({ length: MAX_STARTERS + 3 }, (_, i) => `Idea ${i + 1}`);
    const project = { agents: [{ slug: 'x', conversationStarters: many }] };
    expect(startersFor(project, 'x')).toEqual(many.slice(0, MAX_STARTERS));
  });
});

describe('the buttons in the empty chat (DA3, task 5)', () => {
  test('the empty chat draws the starters of the conversation agent', () => {
    expect(CHAT_VIEW).toContain('startersFor(');
    expect(CHAT_VIEW).toContain('{#if starters.length > 0}');
    expect(CHAT_VIEW).toContain('{#each starters as starter');
  });

  test('pressing one sends its text as the person’s message', () => {
    // Not a preview and not a fill of the composer: the same call the composer
    // makes, so the turn runs with the agent, its tools and its model.
    expect(CHAT_VIEW).toMatch(/onclick=\{\(\) => session\.send\(starter\)\}/);
  });
});
