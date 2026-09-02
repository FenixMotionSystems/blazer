import { describe, test, expect } from 'bun:test';
import { skillLoadName } from './skillNotes';
import type { ToolCall } from './types';

function call(name: string, args: unknown, status: ToolCall['status'] = 'done'): ToolCall {
  return { name, args: JSON.stringify(args), status };
}

describe('skillLoadName', () => {
  test('names the skill a finished skill_read loaded', () => {
    expect(skillLoadName(call('skill_read', { name: 'diagram-design' }))).toBe('diagram-design');
  });

  test('names it while the load is still running', () => {
    expect(skillLoadName(call('skill_read', { name: 'diagram-design' }, 'running'))).toBe(
      'diagram-design'
    );
  });

  test('accepts the variant spelling a provider may echo back', () => {
    expect(skillLoadName(call('SkillRead', { name: 'writing-plans' }))).toBe('writing-plans');
  });

  test('a failed load is NOT a note — the tool row keeps the failure visible', () => {
    expect(skillLoadName(call('skill_read', { name: 'nope' }, 'error'))).toBeNull();
  });

  test('a load still awaiting approval keeps its row, buttons and all', () => {
    // A note has no Allow/Deny, so hiding this state would strand the turn.
    const pending: ToolCall = {
      name: 'skill_read',
      args: JSON.stringify({ name: 'diagram-design' }),
      status: 'running',
      requires_approval: true,
    };
    expect(skillLoadName(pending)).toBeNull();
    // ...and becomes a note once the user has said yes.
    expect(skillLoadName({ ...pending, status: 'done' })).toBe('diagram-design');
  });

  test('any other tool is not a skill load', () => {
    expect(skillLoadName(call('read_file', { path: '/tmp/x' }))).toBeNull();
    expect(skillLoadName(call('skill_index', {}))).toBeNull();
    expect(skillLoadName(call('skill_write', { name: 'x', body: 'y' }))).toBeNull();
  });

  test('a call with no usable name yields no note', () => {
    expect(skillLoadName(call('skill_read', {}))).toBeNull();
    expect(skillLoadName(call('skill_read', { name: '   ' }))).toBeNull();
    expect(skillLoadName(call('skill_read', { name: 42 }))).toBeNull();
    expect(skillLoadName({ name: 'skill_read', args: 'not json', status: 'done' })).toBeNull();
  });

  test('the scope argument does not change the name shown', () => {
    expect(skillLoadName(call('skill_read', { name: 'blazer-swarm', scope: 'global' }))).toBe(
      'blazer-swarm'
    );
  });
});
