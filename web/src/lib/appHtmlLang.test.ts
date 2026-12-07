import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';

// 07-12: after a redeploy Edge offered to translate the page "from English" while the
// app was in Spanish. The first HTML said `lang="en"` and only the app, once loaded,
// set the real language: a browser deciding at first paint saw English. The page must
// be born in the saved language (Spanish unless the person chose English), before the
// app runs, with the same storage key the app uses.
const html = readFileSync(new URL('../app.html', import.meta.url), 'utf8');
const store = readFileSync(new URL('./stores/app.svelte.ts', import.meta.url), 'utf8');

describe('app.html language', () => {
  test('does not declare English up front', () => {
    expect(html).not.toContain('<html lang="en">');
  });

  test('applies the saved locale before first paint with the store key', () => {
    const key = store.match(/const LOCALE_STORAGE_KEY = '([^']+)'/)?.[1];
    expect(key).toBeTruthy();
    expect(html).toContain(`localStorage.getItem('${key}')`);
    expect(html).toContain('document.documentElement.lang');
  });
});
