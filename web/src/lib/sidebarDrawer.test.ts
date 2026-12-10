// The width at which the sidebar is a drawer, boundary included.

import { describe, expect, test } from 'bun:test';
import { DRAWER_MAX_WIDTH, isDrawerWidth } from './sidebarDrawer';

describe('the sidebar is a drawer', () => {
  test('on a phone, yes', () => {
    expect(isDrawerWidth(360)).toBe(true);
    expect(isDrawerWidth(390)).toBe(true);
  });

  test('at the media query width itself, also yes', () => {
    // `(max-width: 768px)` includes 768: the sidebar is no longer a column.
    expect(isDrawerWidth(DRAWER_MAX_WIDTH)).toBe(true);
  });

  test('one pixel more and it is a column again', () => {
    expect(isDrawerWidth(DRAWER_MAX_WIDTH + 1)).toBe(false);
  });

  test('on a desktop, no', () => {
    expect(isDrawerWidth(1024)).toBe(false);
    expect(isDrawerWidth(1600)).toBe(false);
  });
});
