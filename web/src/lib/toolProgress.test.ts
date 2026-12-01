import { describe, expect, test } from 'bun:test';
import { copyFor } from './i18n';
import { formatToolProgress, runningToolCall, secondsSince } from './toolProgress';
import type { ChatMessage, ToolCall } from './types';

const call = (name: string, over: Partial<ToolCall> = {}): ToolCall => ({
  id: `${name}-1`,
  name,
  args: '{}',
  status: 'running',
  ...over,
});

describe('runningToolCall', () => {
  test('names the newest call still running', () => {
    const messages: ChatMessage[] = [
      { id: 'a', role: 'assistant', content: '', timestamp: '', done: true,
        toolCalls: [call('edit_file', { status: 'done' }), call('grep')] },
      { id: 'b', role: 'assistant', content: '', timestamp: '', done: true,
        toolCalls: [call('workspace_exec')] },
    ];
    expect(runningToolCall(messages)?.name).toBe('workspace_exec');
  });

  test('a call waiting for approval is not "running": it is asking', () => {
    const messages: ChatMessage[] = [
      { id: 'a', role: 'assistant', content: '', timestamp: '', done: false,
        toolCalls: [call('bash', { requires_approval: true })] },
    ];
    expect(runningToolCall(messages)).toBeNull();
  });

  test('nothing running means no line', () => {
    const messages: ChatMessage[] = [
      { id: 'a', role: 'assistant', content: 'hola', timestamp: '', done: true,
        toolCalls: [call('grep', { status: 'done' }), call('edit_file', { status: 'error' })] },
    ];
    expect(runningToolCall(messages)).toBeNull();
  });
});

describe('secondsSince', () => {
  test('counts whole seconds from the call start', () => {
    expect(secondsSince(1_000, 4_900)).toBe(3);
  });

  test('a call the client did not see start has no count, not a fake zero', () => {
    expect(secondsSince(undefined, 9_000)).toBeNull();
  });

  test('never goes negative when the clocks disagree', () => {
    expect(secondsSince(5_000, 4_000)).toBe(0);
  });
});

describe('formatToolProgress', () => {
  test('Spanish names the tool and the seconds', () => {
    const line = formatToolProgress('workspace_exec', 3, copyFor('es'));
    expect(line).toContain('workspace_exec');
    expect(line).toContain('3 s');
  });

  test('the counter rises with the clock', () => {
    const start = 1_000;
    const at3 = formatToolProgress('workspace_exec', secondsSince(start, 4_000), copyFor('es'));
    const at4 = formatToolProgress('workspace_exec', secondsSince(start, 5_000), copyFor('es'));
    expect(at3).toContain('3 s');
    expect(at4).toContain('4 s');
  });

  test('English says it in English', () => {
    const line = formatToolProgress('grep', 7, copyFor('en'));
    expect(line).toContain('grep');
    expect(line).toContain('7');
    expect(line.toLowerCase()).toContain('running');
  });

  test('without a start time it still names the tool', () => {
    const line = formatToolProgress('grep', null, copyFor('es'));
    expect(line).toContain('grep');
    expect(line).not.toContain('{seconds}');
  });
});
