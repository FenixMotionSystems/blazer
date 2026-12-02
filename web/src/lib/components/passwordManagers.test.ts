import { describe, test, expect } from 'bun:test';
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';

/**
 * Guards the audit of credential-looking inputs.
 *
 * Password managers (Proton Pass, Brave's built-in, 1Password, Bitwarden,
 * LastPass) offer "update login" over any masked field they mistake for a
 * login form. The only real login here is the auth gate; every other masked
 * field is a key or a token and must say so.
 */
const COMPONENTS = import.meta.dir;
const AUTH_DIR = join(COMPONENTS, 'auth');

/** What each vendor documents as "leave this field alone". The value is part
 *  of the attribute for LastPass and Proton Pass, so it is checked whole. */
const IGNORE_ATTRIBUTES = [
  'data-1p-ignore', // 1Password
  'data-lpignore="true"', // LastPass
  'data-bwignore', // Bitwarden
  'data-protonpass-ignore="true"', // Proton Pass
];

type Source = { path: string; source: string };

function svelteFiles(dir: string): Source[] {
  const out: Source[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...svelteFiles(path));
    else if (entry.name.endsWith('.svelte'))
      out.push({ path, source: readFileSync(path, 'utf8') });
  }
  return out;
}

/** Index of the `>` that closes the tag starting at `start`.
 *
 * Hand-rolled because a regex stops at the first `>` and attribute expressions
 * such as `onchange={(e) => save()}` carry one. Quotes are skipped, and braces
 * are counted so object literals inside an expression do not end the tag. */
function tagEnd(source: string, start: number): number {
  let quote: '"' | "'" | null = null;
  let braces = 0;
  for (let i = start + '<input'.length; i < source.length; i += 1) {
    const ch = source[i];
    if (quote) {
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === '"' || (ch === "'" && braces > 0)) {
      quote = ch;
      continue;
    }
    if (ch === '{') braces += 1;
    else if (ch === '}') braces -= 1;
    else if (ch === '>' && braces === 0) return i;
  }
  return source.length;
}

/** Source of every `<input …>` opening tag in a component. */
function inputTags(source: string): string[] {
  const tags: string[] = [];
  let i = source.indexOf('<input');
  while (i !== -1) {
    const end = tagEnd(source, i);
    tags.push(source.slice(i, end + 1));
    i = source.indexOf('<input', end + 1);
  }
  return tags;
}

/** Raw value of `name=…`, without its quotes or braces, or null. */
function attribute(tag: string, name: string): string | null {
  const match = new RegExp(`(?:^|\\s)${name}\\s*=\\s*`).exec(tag);
  if (!match) return null;
  const from = match.index + match[0].length;
  const first = tag[from];
  if (first === '"' || first === "'") {
    const close = tag.indexOf(first, from + 1);
    return close === -1 ? tag.slice(from + 1) : tag.slice(from + 1, close);
  }
  if (first === '{') {
    let depth = 0;
    for (let i = from; i < tag.length; i += 1) {
      if (tag[i] === '{') depth += 1;
      else if (tag[i] === '}' && --depth === 0) return tag.slice(from + 1, i);
    }
    return tag.slice(from + 1);
  }
  const end = tag.slice(from).search(/[\s/>]/);
  return end === -1 ? tag.slice(from) : tag.slice(from, from + end);
}

/** True when the input renders masked: `type="password"` or the `'password'`
 *  branch of a show/hide expression. */
function isMasked(tag: string): boolean {
  const type = attribute(tag, 'type');
  return type !== null && /\bpassword\b/.test(type);
}

/** One line, for failure messages that a human has to read. */
const squeeze = (tag: string) => tag.replace(/\s+/g, ' ').trim();

const AUTH = svelteFiles(AUTH_DIR);
const OTHERS = svelteFiles(COMPONENTS).filter((file) => !file.path.startsWith(AUTH_DIR + '/'));

describe('masked fields outside the auth gate', () => {
  test('opt out of every password manager', () => {
    const offenders = OTHERS.flatMap(({ path, source }) =>
      inputTags(source)
        .filter(isMasked)
        .flatMap((tag) => {
          const problems: string[] = [];
          const missing = IGNORE_ATTRIBUTES.filter((name) => !tag.includes(name));
          if (missing.length) problems.push(`missing ${missing.join(', ')}`);
          const autocomplete = attribute(tag, 'autocomplete');
          // `off` is where browsers honour it; these inputs are `type=password`
          // and the ones that ignore `off` accept `new-password` as "not a
          // login password", so either is a real answer.
          if (autocomplete !== 'off' && autocomplete !== 'new-password') {
            problems.push(`autocomplete should be "off" or "new-password", got ${autocomplete === null ? 'none' : `"${autocomplete}"`}`);
          }
          if (!problems.length) return [];
          return [`${relative(COMPONENTS, path)}: ${problems.join('; ')} — ${squeeze(tag)}`];
        }),
    );

    expect(offenders).toEqual([]);
  });

  test('are not wrapped in a <form>, where they would look like a login', () => {
    const offenders = OTHERS.filter(
      ({ source }) => inputTags(source).some(isMasked) && /<form\b/.test(source),
    ).map(({ path }) => `${relative(COMPONENTS, path)}: a masked input inside a <form> looks like a login; submit with a plain button instead`);

    expect(offenders).toEqual([]);
  });
});

describe('the auth gate', () => {
  test('stays a login form password managers can recognise', () => {
    const { source } = AUTH.find((file) => file.path.endsWith('/AuthGate.svelte'))!;
    const tags = inputTags(source);

    // A username hint and a password hint are what let a manager offer to fill.
    expect(tags.map((tag) => attribute(tag, 'autocomplete'))).toContain('username');
    expect(/<form\b[^>]*onsubmit=/.test(source)).toBe(true);

    const masked = tags.filter(isMasked);
    expect(masked.length).toBeGreaterThan(0);
    for (const tag of masked) {
      expect(attribute(tag, 'autocomplete')).toMatch(/current-password|new-password/);
    }
  });

  test('is never hidden from password managers', () => {
    const offenders = AUTH.flatMap(({ path, source }) =>
      IGNORE_ATTRIBUTES.filter((name) => source.includes(name)).map(
        (name) => `${relative(COMPONENTS, path)}: ${name} must not be used here — this is the real login`,
      ),
    );

    expect(offenders).toEqual([]);
  });
});

/**
 * The rest of the account: the API keys, the connectors and the linked
 * ChatGPT account. Same complaint, one round later (PENDIENTES, «Estado
 * 02-12»): providers and the server token already opt out, these panels did
 * not, and all of them share the one page a password manager looks at.
 *
 * `ChatGptLinkSection.svelte` has no field today — a device code is text to
 * copy, not something to fill in — so there the guard is for the next field
 * that lands, not a change to make now.
 */
const ACCOUNT_SECTIONS = [
  'ApiKeysSection.svelte', // Claves de API y la tarjeta de la cuenta
  'ConnectorsSection.svelte', // Integraciones
  'ChatGptLinkSection.svelte', // Cuenta de ChatGPT, dentro de Proveedores
];

describe('the keys, connectors and account panels', () => {
  const sections = join(COMPONENTS, 'settings', 'sections');
  const files = ACCOUNT_SECTIONS.map((name) => {
    const path = join(sections, name);
    return { path, source: readFileSync(path, 'utf8') };
  });

  test('opt out of every password manager', () => {
    const offenders = files.flatMap(({ path, source }) =>
      inputTags(source).flatMap((tag) => {
        const problems: string[] = [];
        const missing = IGNORE_ATTRIBUTES.filter((name) => !tag.includes(name));
        if (missing.length) problems.push(`missing ${missing.join(', ')}`);
        const autocomplete = attribute(tag, 'autocomplete');
        if (autocomplete !== 'off' && autocomplete !== 'new-password') {
          problems.push(`autocomplete should be "off" or "new-password", got ${autocomplete === null ? 'none' : `"${autocomplete}"`}`);
        }
        if (!problems.length) return [];
        return [`${relative(COMPONENTS, path)}: ${problems.join('; ')} — ${squeeze(tag)}`];
      }),
    );

    expect(offenders).toEqual([]);
  });

  test('are not a <form>, where any field looks like a login', () => {
    const offenders = files
      .filter(({ source }) => /<form\b/.test(source))
      .map(({ path }) => `${relative(COMPONENTS, path)}: submit with a plain button, not a <form>`);

    expect(offenders).toEqual([]);
  });

  test('name their fields after what they are', () => {
    // The key label sits right under the account's username. A field the
    // browser has to guess a name for is where a manager reads "user".
    const offenders = files.flatMap(({ path, source }) =>
      inputTags(source)
        .filter((tag) => attribute(tag, 'name') === null)
        .map((tag) => `${relative(COMPONENTS, path)}: no name — ${squeeze(tag)}`),
    );

    expect(offenders).toEqual([]);
  });
});
