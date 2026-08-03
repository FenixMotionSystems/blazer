import { test, expect } from 'bun:test';
import {
  CANVAS_ERROR_MESSAGE,
  injectErrorReporter,
  parseCanvasErrorReport,
} from './canvasErrorReporter';

test('the reporter runs before the document own scripts', () => {
  const html =
    '<!DOCTYPE html><html><head><title>Game</title><script>boom()</script></head><body></body></html>';
  const out = injectErrorReporter(html);

  expect(out.indexOf(CANVAS_ERROR_MESSAGE)).toBeLessThan(out.indexOf('boom()'));
  // An error thrown by the first inline script is the case worth catching, so
  // being merely present is not enough — it has to be first.
  expect(out).toContain('<title>Game</title>');
});

test('the doctype stays first so the document does not fall into quirks mode', () => {
  const out = injectErrorReporter('<!DOCTYPE html><html><head></head><body>hi</body></html>');
  expect(out.startsWith('<!DOCTYPE html>')).toBe(true);
});

test('a document with no head still gets the reporter', () => {
  const out = injectErrorReporter('<html><body><script>boom()</script></body></html>');
  expect(out.indexOf(CANVAS_ERROR_MESSAGE)).toBeLessThan(out.indexOf('boom()'));
});

test('a bare fragment gets it at the front', () => {
  const out = injectErrorReporter('<p>hello</p>');
  expect(out.indexOf(CANVAS_ERROR_MESSAGE)).toBeLessThan(out.indexOf('<p>hello</p>'));
});

test('empty content is left alone', () => {
  expect(injectErrorReporter('')).toBe('');
});

test('a report is recognised and its text kept', () => {
  expect(
    parseCanvasErrorReport({ type: CANVAS_ERROR_MESSAGE, message: "localStorage is not available" }),
  ).toBe('localStorage is not available');
});

/// The frame is the thing being contained, so anything else it posts up is not
/// a report and must not reach the panel.
test('anything that is not a report is ignored', () => {
  expect(parseCanvasErrorReport({ type: 'something-else', message: 'hi' })).toBeNull();
  expect(parseCanvasErrorReport({ type: CANVAS_ERROR_MESSAGE })).toBeNull();
  expect(parseCanvasErrorReport({ type: CANVAS_ERROR_MESSAGE, message: '   ' })).toBeNull();
  expect(parseCanvasErrorReport('a string')).toBeNull();
  expect(parseCanvasErrorReport(null)).toBeNull();
});

/// An error thrown inside a render loop fires continuously; the panel must not
/// grow without bound.
test('a very long message is truncated', () => {
  const long = 'x'.repeat(5000);
  const parsed = parseCanvasErrorReport({ type: CANVAS_ERROR_MESSAGE, message: long });
  expect(parsed).not.toBeNull();
  expect(parsed!.length).toBe(400);
});
