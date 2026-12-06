import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';
import fontStep from './postcss-font-step.js';

// The blazer-server the dev server proxies to. BLAZER_DEV_BACKEND points it
// elsewhere, e.g. `BLAZER_DEV_BACKEND=http://server:8181 bun run dev`.
const backend = process.env.BLAZER_DEV_BACKEND ?? 'http://localhost:8080';

export default defineConfig({
  plugins: [
    sveltekit({
      // SPA mode: no route is prerendered, so the adapter writes index.html as
      // the fallback and the client router takes it from there.
      adapter: adapter({
        fallback: 'index.html'
      }),
      // $lib is an explicit alias since SvelteKit 3 no longer generates it.
      // Deprecated in favour of package.json `imports` (#lib), kept for now so
      // the 500-odd imports in src/ stay untouched.
      alias: {
        $lib: './src/lib'
      },
      version: {
        // Poll _app/version.json so a tab holding an old build is detected and
        // reloaded (see src/lib/staleClient.ts) instead of 404ing a dead chunk.
        pollInterval: 60_000
      }
    })
  ],
  css: { postcss: { plugins: [fontStep()] } },
  server: {
    port: 5173,
    proxy: {
      // Proxy API calls to the Rust blazer-server during dev
      '/api': backend,
      '/ws': { target: backend.replace(/^http/, 'ws'), ws: true }
    }
  }
});
