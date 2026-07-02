import { test, expect } from 'bun:test';
import { CanvasParser } from './canvas-parser';

test('consumeCompletedCanvases returns a plain canvas block once it closes', () => {
  const parser = new CanvasParser();
  parser.feed(':::canvas type=html title="Demo"\n<p>hi</p>\n:::end\nAll done.');

  const canvases = parser.consumeCompletedCanvases();
  expect(canvases).toHaveLength(1);
  expect(canvases[0].title).toBe('Demo');
  expect(canvases[0].content).toBe('<p>hi</p>\n');

  // Draining is one-shot: a second call returns nothing new.
  expect(parser.consumeCompletedCanvases()).toHaveLength(0);
});

test('consumeCompletedCanvases is empty while the block is still streaming', () => {
  const parser = new CanvasParser();
  parser.feed(':::canvas type=html title="Demo"\n<p>partial');
  expect(parser.consumeCompletedCanvases()).toHaveLength(0);
});

test('a canvasedit block does not get reported as a completed plain canvas', () => {
  const parser = new CanvasParser();
  parser.feed(':::canvasedit type=html title="Demo"\n<<<<<<< SEARCH\nold\n=======\nnew\n>>>>>>> REPLACE\n:::end');
  expect(parser.consumeCompletedCanvases()).toHaveLength(0);
  expect(parser.consumeCompletedEdits()).toHaveLength(1);
});
