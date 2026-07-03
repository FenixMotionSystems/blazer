import { test, expect } from 'bun:test';
import { splitThinkingChunk, type ThinkState } from './thinkStream';

function fresh(): ThinkState {
  return { inThinking: false, tagBuffer: '', answerStarted: false, thinkingResolved: false };
}

test('normal leading thinking block splits into thinking + visible', () => {
  const r = splitThinkingChunk('<think>reason</think>answer', fresh());
  expect(r.thinking).toBe('reason');
  expect(r.visible).toBe('answer');
  expect(r.inThinking).toBe(false);
  expect(r.thinkingResolved).toBe(true);
});

test('REPRO: literal <think> after answer started stays in visible text', () => {
  const r = splitThinkingChunk(
    'hola esto es un ejemplo <think> si sigues leyendo está bien',
    fresh(),
  );
  // Nothing swallowed — the full text (including the literal tag) is visible.
  expect(r.visible).toBe('hola esto es un ejemplo <think> si sigues leyendo está bien');
  expect(r.thinking).toBe('');
  expect(r.inThinking).toBe(false);
  expect(r.tagBuffer).toBe('');
});

test('literal <think> after a resolved thinking block stays visible', () => {
  const r = splitThinkingChunk('<think>r</think>answer with <think> inside', fresh());
  expect(r.thinking).toBe('r');
  expect(r.visible).toBe('answer with <think> inside');
  expect(r.thinkingResolved).toBe(true);
});

test('legit thinking split across a chunk boundary is honored', () => {
  let state = fresh();
  const a = splitThinkingChunk('<thi', state);
  expect(a.visible).toBe('');
  expect(a.thinking).toBe('');
  expect(a.tagBuffer).toBe('<thi'); // held back
  // thread state forward
  state = {
    inThinking: a.inThinking,
    tagBuffer: a.tagBuffer,
    answerStarted: a.answerStarted,
    thinkingResolved: a.thinkingResolved,
  };
  const b = splitThinkingChunk('nk>reason</think>ans', state);
  expect(b.thinking).toBe('reason');
  expect(b.visible).toBe('ans');
  expect(b.inThinking).toBe(false);
});

test('partial <think> across a boundary AFTER answer started stays literal (not held back)', () => {
  // First chunk: answer starts and ends mid-'<thi'.
  const a = splitThinkingChunk('hi <thi', fresh());
  expect(a.visible).toBe('hi <thi'); // emitted verbatim, nothing held back
  expect(a.tagBuffer).toBe('');
  expect(a.answerStarted).toBe(true);
  const state: ThinkState = {
    inThinking: a.inThinking,
    tagBuffer: a.tagBuffer,
    answerStarted: a.answerStarted,
    thinkingResolved: a.thinkingResolved,
  };
  const b = splitThinkingChunk('nk> more text', state);
  expect(b.visible).toBe('nk> more text');
  expect(b.thinking).toBe('');
});

test('leading whitespace before a real <think> does not count as answer content', () => {
  const r = splitThinkingChunk('  \n<think>reason</think>answer', fresh());
  expect(r.thinking).toBe('reason');
  expect(r.visible).toBe('  \nanswer');
});

test('fresh message after a tool call honors its own leading <think>', () => {
  // Simulates a brand-new message object: fresh state, thinkingResolved false.
  const r = splitThinkingChunk('<think>new reasoning</think>reply', fresh());
  expect(r.thinking).toBe('new reasoning');
  expect(r.visible).toBe('reply');
});
