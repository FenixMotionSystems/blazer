/**
 * Copy the Pyodide runtime files the code runner needs from the npm package
 * into static/pyodide/, where the app serves them at /pyodide/.
 *
 * Runs as predev/prebuild so the runtime is always present without committing
 * a 12 MB blob to git history. Offline at runtime, exactly as before — the
 * files end up in the built site; they are just sourced from node_modules
 * instead of from the repository.
 */
import { copyFileSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const webRoot = join(dirname(fileURLToPath(import.meta.url)), '..');
const src = join(webRoot, 'node_modules', 'pyodide');
const dest = join(webRoot, 'static', 'pyodide');

const FILES = ['pyodide.js', 'pyodide.asm.js', 'pyodide.asm.wasm', 'python_stdlib.zip', 'pyodide-lock.json'];

mkdirSync(dest, { recursive: true });
for (const file of FILES) {
  copyFileSync(join(src, file), join(dest, file));
}
console.log(`pyodide: ${FILES.length} files -> static/pyodide/`);
