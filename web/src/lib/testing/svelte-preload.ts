// bun test loads a `.svelte` file as text: it has no idea what a component is.
// This preload teaches it — components and rune modules compile with Svelte's
// own compiler, client side, so a test can mount a real screen and see the real
// errors the browser sees (`each_key_duplicate`, a boundary catching it, …).
//
// Only the tests that import a component pay for it; everything else runs as
// before.

import { plugin } from 'bun';
import { afterEach } from 'bun:test';
import { join } from 'node:path';

// A hook in the preload runs after every test of every file. A screen a test
// mounted and never unmounted would otherwise keep its effects alive into the
// next files and answer their `fetch` (see `svelte-client.ts`).
afterEach(() => {
  (globalThis as any).__blazerUnmountAll?.();
});
import { compile, compileModule } from 'svelte/compiler';

/** Svelte's module compiler wants plain JS: the TS types come off first. */
const typescript = new Bun.Transpiler({ loader: 'ts' });

// `import 'svelte'` outside a bundler resolves to the SERVER build, where
// `onMount` is a no-op and `mount` throws. A component that uses either has to
// get the client entry, so both specifiers are pointed at it here.
const svelteSrc = join(import.meta.dir, '..', '..', '..', 'node_modules', 'svelte', 'src')
  .split('\\')
  .join('/');
const clientEntry = `${svelteSrc}/index-client.js`;
const clientInit = `${svelteSrc}/internal/init-operations.js`;

/**
 * `import 'svelte'` inside a compiled component must be the CLIENT entry: the
 * server build answers `onMount` with a no-op, so a screen mounted in a test
 * would never load anything. The plugin's `onResolve` does not see a bare
 * specifier reached from a compiled module here, so the compiled code is
 * rewritten: the two specifiers that differ by build.
 */
function toClient(code: string): string {
  return code
    .replace(/(['"])svelte\/internal\/init-operations\1/g, `'${clientInit}'`)
    .replace(/(['"])svelte\1/g, `'${clientEntry}'`);
}

const sveltePlugin = {
  name: 'blazer-svelte-test',
  setup(build: any) {
    build.onResolve({ filter: /^svelte$/ }, () => ({ path: join(svelteSrc, 'index-client.js') }));
    build.onResolve({ filter: /^svelte\/internal\/init-operations$/ }, () => ({
      path: join(svelteSrc, 'internal', 'init-operations.js'),
    }));
    build.onLoad({ filter: /\.svelte\.(ts|js)$/ }, async (args: any) => {
      const source = await Bun.file(args.path).text();
      const stripped = args.path.endsWith('.ts') ? typescript.transformSync(source) : source;
      const { js } = compileModule(stripped, { generate: 'client', dev: true, filename: args.path } as any);
      return { contents: toClient(js.code), loader: 'js' };
    });
    build.onLoad({ filter: /\.svelte$/ }, async (args: any) => {
      const source = await Bun.file(args.path).text();
      const { js } = compile(source, { generate: 'client', css: 'external', dev: true, filename: args.path } as any);
      return { contents: toClient(js.code), loader: 'js' };
    });
  },
};

plugin(sveltePlugin);
