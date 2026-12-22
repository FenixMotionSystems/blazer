// Encargo 268: where the floating «Citar / Pregunta aparte» button goes. Pure,
// so the clamping rules are pinned without a DOM.

import { describe, expect, test } from 'bun:test';
import { placeFloating, type Rect } from './floatingMenu';

const rect = (over: Partial<Rect> = {}): Rect => ({
  top: 300,
  bottom: 320,
  left: 400,
  right: 600,
  ...over,
});

describe('placeFloating', () => {
  test('above the selection, centered on it, by default', () => {
    const at = placeFloating(rect(), 1200, 800, 200, 36, false);
    expect(at.x).toBe(400); // (400+600)/2 - 200/2
    expect(at.y).toBe(300 - 36 - 8);
  });

  test('it never covers the selection: below when there is no room above', () => {
    const at = placeFloating(rect({ top: 20, bottom: 40 }), 1200, 800, 200, 36, false);
    expect(at.y).toBe(40 + 8);
  });

  test('and back above when there is no room below either', () => {
    const at = placeFloating(rect({ top: 700, bottom: 780 }), 1200, 800, 200, 36, true);
    expect(at.y).toBe(700 - 36 - 8);
  });

  test('a touch screen gets it below, clear of the system menu above', () => {
    const at = placeFloating(rect(), 1200, 800, 200, 36, true);
    expect(at.y).toBe(320 + 8);
  });

  test('it stays inside the screen horizontally', () => {
    const left = placeFloating(rect({ left: 0, right: 100 }), 1200, 800, 200, 36, false);
    expect(left.x).toBe(8);
    const right = placeFloating(rect({ left: 1100, right: 1200 }), 1200, 800, 200, 36, false);
    expect(right.x).toBe(1200 - 200 - 8);
  });

  test('and vertically, even for a selection at the very edge', () => {
    const at = placeFloating(rect({ top: 0, bottom: 4 }), 1200, 800, 200, 36, false);
    expect(at.y).toBeGreaterThanOrEqual(8);
    expect(at.y + 36).toBeLessThanOrEqual(800 - 8);
  });
});
