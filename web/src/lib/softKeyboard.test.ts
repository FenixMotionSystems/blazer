import { describe, test, expect } from 'bun:test';
import { hasSoftKeyboard, shouldSendOnEnter, type InputEnvironment } from './softKeyboard';

/** A device is a set of media queries that match plus a user agent. */
function device(matching: string[], userAgent = '', userAgentData?: { mobile?: boolean }): InputEnvironment {
  return {
    matches: (query: string) => matching.includes(query),
    userAgent,
    userAgentData,
  };
}

const COARSE = '(pointer: coarse)';

const UA = {
  androidPhone:
    'Mozilla/5.0 (Linux; Android 14; SM-S918B) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Mobile Safari/537.36',
  androidTablet:
    'Mozilla/5.0 (Linux; Android 14; SM-X710) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36',
  iphone:
    'Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1',
  ipad:
    'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15',
  desktop:
    'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36',
};

describe('hasSoftKeyboard', () => {
  test('a coarse primary pointer is a touch keyboard', () => {
    expect(hasSoftKeyboard(device([COARSE], UA.androidPhone))).toBe(true);
    // An iPad reports its own UA as a Mac, so the pointer is all we have.
    expect(hasSoftKeyboard(device([COARSE], UA.ipad))).toBe(true);
    expect(hasSoftKeyboard(device([COARSE], UA.androidTablet))).toBe(true);
  });

  test('a desktop with a mouse keeps its physical keyboard', () => {
    expect(hasSoftKeyboard(device([], UA.desktop))).toBe(false);
  });

  test('a touchscreen laptop keeps its physical keyboard', () => {
    // It has a coarse pointer available, but the *primary* one is the trackpad,
    // so `(pointer: coarse)` stays false and the UA is a desktop.
    expect(hasSoftKeyboard(device(['(any-pointer: coarse)'], UA.desktop))).toBe(false);
  });

  test('an Android phone whose firmware fakes a mouse is still a phone', () => {
    // Samsung and older OnePlus builds report a virtual mouse, so the browser
    // answers `(pointer: fine)`. The UA is the backstop.
    expect(hasSoftKeyboard(device([], UA.androidPhone))).toBe(true);
    expect(hasSoftKeyboard(device([], UA.iphone))).toBe(true);
    expect(hasSoftKeyboard(device([], UA.desktop, { mobile: true }))).toBe(true);
  });

  test('an Android tablet is not caught by the UA backstop', () => {
    // No "Mobile" token. It needs a coarse pointer to count, which is right:
    // the backstop must never promote a device that might have a keyboard.
    expect(hasSoftKeyboard(device([], UA.androidTablet))).toBe(false);
  });

  test('an empty environment falls back to the physical keyboard contract', () => {
    expect(hasSoftKeyboard({})).toBe(false);
  });
});

describe('shouldSendOnEnter', () => {
  const enter = (over: Partial<{ shiftKey: boolean; isComposing: boolean; keyCode: number }> = {}) => ({
    key: 'Enter',
    shiftKey: false,
    ...over,
  });

  test('physical keyboard: Enter sends, Shift+Enter does not', () => {
    expect(shouldSendOnEnter(enter(), false)).toBe(true);
    expect(shouldSendOnEnter(enter({ shiftKey: true }), false)).toBe(false);
  });

  test('touch keyboard: Enter never sends', () => {
    expect(shouldSendOnEnter(enter(), true)).toBe(false);
    expect(shouldSendOnEnter(enter({ shiftKey: true }), true)).toBe(false);
  });

  test('any other key is left alone', () => {
    expect(shouldSendOnEnter({ key: 'a', shiftKey: false }, false)).toBe(false);
    expect(shouldSendOnEnter({ key: 'Tab', shiftKey: false }, false)).toBe(false);
    expect(shouldSendOnEnter({ key: 'Escape', shiftKey: false }, true)).toBe(false);
  });

  test('an Enter that belongs to an IME never sends, on any device', () => {
    // Confirming a CJK candidate, or an Android keyboard routing Enter through
    // composition — the user is finishing a word, not a message.
    expect(shouldSendOnEnter(enter({ isComposing: true }), false)).toBe(false);
    expect(shouldSendOnEnter(enter({ keyCode: 229 }), false)).toBe(false);
    expect(shouldSendOnEnter(enter({ isComposing: true }), true)).toBe(false);
  });

  test('a plain Enter with a normal keyCode still sends on a desktop', () => {
    expect(shouldSendOnEnter(enter({ keyCode: 13 }), false)).toBe(true);
  });
});
