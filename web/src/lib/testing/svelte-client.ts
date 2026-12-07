// Everything a component test needs before `mount` exists.
//
// `import 'svelte'` outside a bundler resolves to the SERVER build, where
// `mount` throws. Svelte's exports map picks the client entry only with the
// `browser` condition, which `bun test` cannot be given from the repo (bunfig
// knows `[run] conditions`, `bun test` ignores it). So the two files that
// matter are imported by URL: the browser `init-operations` (the one that wires
// Svelte's DOM helpers to `document`) and the client entry itself.
//
// DOM: happy-dom, registered once per test process. A test imports this module
// BEFORE the component it mounts — ESM evaluates imports in order, so the
// globals and the DOM helpers exist by the time the component's module runs.

import { GlobalRegistrator } from '@happy-dom/global-registrator';

if (typeof globalThis.window === 'undefined') {
  GlobalRegistrator.register({ url: 'http://localhost/' });
}

const svelteSrc = new URL('../../../node_modules/svelte/src/', import.meta.url);

await import(new URL('internal/init-operations.js', svelteSrc).href);

const client: any = await import(new URL('index-client.js', svelteSrc).href);

/** Mounts a component into `target`, like `svelte`'s own `mount`. */
export const mount: (
  component: any,
  options: { target: Element; props?: Record<string, any> },
) => any = client.mount;

export const unmount: (component: any) => void = client.unmount;
export const flushSync: () => void = client.flushSync;
export const tick: () => Promise<void> = client.tick;

/**
 * A `fetch` that answers 503 for everything: the screens under test fire their
 * own loads, and a test order must not depend on a real server or on a
 * connection refused turning into an unhandled rejection.
 */
export function stubFetch(status = 503): void {
  globalThis.fetch = (async () => new Response('{}', { status })) as unknown as typeof fetch;
}

/** An empty, mounted target, so each test starts on a clean document. */
export function target(): HTMLElement {
  document.body.innerHTML = '<div id="app"></div>';
  return document.getElementById('app') as HTMLElement;
}
