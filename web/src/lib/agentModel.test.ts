import { describe, test, expect } from 'bun:test';
import { agentModelToApply, parseAgentModel } from './agentModel';

const providers = [
  { id: 'local', models: ['inkling', 'qwen3-8b'] },
  { id: 'openrouter', models: ['qwen/qwen3-8b', 'anthropic/claude-sonnet-4'] },
];

describe('parseAgentModel', () => {
  test('a bare model name is that model, on whichever provider lists it', () => {
    expect(parseAgentModel('inkling', providers)).toEqual({ model: 'inkling', providerId: 'local' });
  });

  test('a model id with a slash of its own is not read as provider/model', () => {
    // `qwen/qwen3-8b` is a model on OpenRouter, not provider "qwen". Splitting
    // first would have sent the conversation to a provider that does not exist.
    expect(parseAgentModel('qwen/qwen3-8b', providers)).toEqual({
      model: 'qwen/qwen3-8b',
      providerId: 'openrouter',
    });
  });

  test('provider/model is read as a pair when the provider is one we have', () => {
    expect(parseAgentModel('local/inkling', providers)).toEqual({
      model: 'inkling',
      providerId: 'local',
    });
  });

  test('a name nothing lists stays a bare model', () => {
    // The server can still resolve it (a model added to a provider after the
    // listing was fetched); inventing a provider here would not.
    expect(parseAgentModel('modelo-desconocido', providers)).toEqual({ model: 'modelo-desconocido' });
  });

  test('an empty recommendation is no model at all', () => {
    expect(parseAgentModel('', providers)).toBeNull();
    expect(parseAgentModel('   ', providers)).toBeNull();
    expect(parseAgentModel(null, providers)).toBeNull();
    expect(parseAgentModel(undefined, providers)).toBeNull();
  });
});

describe('agentModelToApply', () => {
  const project = {
    agents: [
      { slug: 'traductor', recommendedModel: 'local/inkling' },
      { slug: 'revisor', recommendedModel: null },
    ],
  };

  test('opening a chat with an agent moves the pill to its model', () => {
    expect(
      agentModelToApply({
        agentSlug: 'traductor',
        project,
        providers,
        hasOwnModel: false,
        current: { providerId: 'openrouter', model: 'anthropic/claude-sonnet-4' },
      }),
    ).toEqual({ model: 'inkling', providerId: 'local' });
  });

  test('a model the person chose for that conversation wins over the agent', () => {
    // Answer 1: "si la cambias, manda la tuya en esa conversación".
    expect(
      agentModelToApply({
        agentSlug: 'traductor',
        project,
        providers,
        hasOwnModel: true,
        current: { providerId: 'openrouter', model: 'anthropic/claude-sonnet-4' },
      }),
    ).toBeNull();
  });

  test('an agent that recommends nothing leaves the pill alone', () => {
    expect(
      agentModelToApply({
        agentSlug: 'revisor',
        project,
        providers,
        hasOwnModel: false,
        current: { providerId: 'local', model: 'inkling' },
      }),
    ).toBeNull();
  });

  test('a plain chat, or an agent the listing does not have, changes nothing', () => {
    const base = { project, providers, hasOwnModel: false, current: { model: 'inkling' } };
    expect(agentModelToApply({ ...base, agentSlug: null })).toBeNull();
    expect(agentModelToApply({ ...base, agentSlug: 'no-existe' })).toBeNull();
    expect(agentModelToApply({ ...base, agentSlug: 'traductor', project: null })).toBeNull();
  });

  test('no switch when the pill is already on it', () => {
    expect(
      agentModelToApply({
        agentSlug: 'traductor',
        project,
        providers,
        hasOwnModel: false,
        current: { providerId: 'local', model: 'inkling' },
      }),
    ).toBeNull();
  });
});
