import { test, expect } from 'bun:test';
import { CanvasParser, patchesFromEdits } from './canvas-parser';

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

// 2026-11-02: canvas_edit carries its changes in `edits` instead of a
// :::canvasedit block; each becomes the same patch text the applier reads.
test('patchesFromEdits turns search/replace and inserts into applier patches', () => {
  const patches = patchesFromEdits([
    { search: '<p>hola</p>', replace: '<p>adiós</p>' },
    { insert_after: '</p>', text: '<p>más</p>' },
    { insert_before: '<p>', text: '<h1>t</h1>' },
  ]);
  expect(patches).toEqual([
    '<<<<<<< SEARCH\n<p>hola</p>\n=======\n<p>adiós</p>\n>>>>>>> REPLACE',
    '@@ insert after "</p>"\n<p>más</p>',
    '@@ insert before "<p>"\n<h1>t</h1>',
  ]);
});

test('patchesFromEdits skips malformed edits and non-arrays', () => {
  expect(patchesFromEdits([{ search: 'x' }, 'nope', null])).toEqual([]);
  expect(patchesFromEdits(undefined)).toEqual([]);
});
