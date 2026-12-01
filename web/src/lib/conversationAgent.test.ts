import { describe, test, expect } from 'bun:test';
import { conversationAgentName } from './conversationAgent';

const project = {
  agents: [
    { slug: 'traductor', name: 'Traductor' },
    { slug: 'revisor', name: 'Revisor' },
  ],
  hasAgent: true,
  agentName: 'Traductor',
};

describe('conversationAgentName', () => {
  test('names the agent the conversation was opened with, not the first one', () => {
    // P15: the header always showed the project's first agent, so a chat with
    // the second one was labelled with the first one's name.
    expect(conversationAgentName(project, 'revisor')).toBe('Revisor');
    expect(conversationAgentName(project, 'traductor')).toBe('Traductor');
  });

  test('a plain chat in a project with two agents says nothing', () => {
    // No record and no right guess: naming the first agent is how the header
    // lied before. Nothing is better than the wrong name.
    expect(conversationAgentName(project, null)).toBeNull();
    expect(conversationAgentName(project, '   ')).toBeNull();
    expect(conversationAgentName(project, undefined)).toBeNull();
  });

  test('a project with one agent is that agent, record or not', () => {
    // The server binds a session with no slug to the only specialist, so here
    // the header is telling the truth.
    const single = { agents: [{ slug: 'traductor', name: 'Traductor' }], hasAgent: true, agentName: 'Traductor' };
    expect(conversationAgentName(single, null)).toBe('Traductor');
    expect(conversationAgentName(single, 'traductor')).toBe('Traductor');
  });

  test('a slug the listing does not have yet is said as it is', () => {
    // The project list refreshes on its own; a name invented from another agent
    // would be a lie, a slug is at worst ugly.
    expect(conversationAgentName(project, 'recien-creado')).toBe('recien-creado');
  });

  test('an older payload without the list still works', () => {
    expect(conversationAgentName({ hasAgent: true, agentName: 'Traductor' }, null)).toBe('Traductor');
    expect(conversationAgentName({ hasAgent: false }, null)).toBeNull();
    expect(conversationAgentName(null, 'revisor')).toBeNull();
  });
});
