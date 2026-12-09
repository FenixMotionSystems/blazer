import { describe, test, expect } from 'bun:test';
import { shouldFocusSessionSearch, type SearchFocusEnvironment } from './sessionSearchFocus';

/** A surface is a width, the media queries that match and a user agent. */
function surface(
  narrow: boolean,
  matching: string[],
  userAgent = '',
  userAgentData?: { mobile?: boolean },
): SearchFocusEnvironment {
  return {
    narrow,
    matches: (query: string) => matching.includes(query),
    userAgent,
    userAgentData,
  };
}

const COARSE = '(pointer: coarse)';

const DESKTOP =
  'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36';
const ANDROID_PHONE =
  'Mozilla/5.0 (Linux; Android 14; SM-S918B) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Mobile Safari/537.36';
const ANDROID_PHONE_DESKTOP_MODE =
  'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36';

/**
 * 09-12: «Buscar sesiones…» is the most circumstantial field in the
 * sidebar. Opening the drawer on a phone focused it and raised the keyboard
 * over the list the person had just asked to see.
 */
describe('who may take the focus to the session search', () => {
  test('a desktop keeps the focus it already took', () => {
    expect(shouldFocusSessionSearch(surface(false, [], DESKTOP))).toBe(true);
  });

  test('a narrow window does not, even with a mouse', () => {
    expect(shouldFocusSessionSearch(surface(true, [], DESKTOP))).toBe(false);
    // 390×844 in a browser's responsive mode: narrow and coarse at once.
    expect(shouldFocusSessionSearch(surface(true, [COARSE], ANDROID_PHONE))).toBe(false);
  });

  test('a tablet is touch below any width', () => {
    expect(shouldFocusSessionSearch(surface(false, [COARSE], DESKTOP))).toBe(false);
    expect(
      shouldFocusSessionSearch(surface(false, [COARSE], '', { mobile: true })),
    ).toBe(false);
  });

  test('a phone lying about its width is still a phone', () => {
    // Desktop mode: both the pointer and the width lie, the user agent does not.
    expect(
      shouldFocusSessionSearch(surface(false, [], ANDROID_PHONE_DESKTOP_MODE, { mobile: true })),
    ).toBe(false);
    expect(shouldFocusSessionSearch(surface(false, [], ANDROID_PHONE))).toBe(false);
  });
});
