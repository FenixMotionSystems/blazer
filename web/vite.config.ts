import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';
import fontStep from './postcss-font-step.js';

// The blazer-server the dev server proxies to. BLAZER_DEV_BACKEND points it
// elsewhere, e.g. `BLAZER_DEV_BACKEND=http://server:8181 bun run dev`.
const backend = process.env.BLAZER_DEV_BACKEND ?? 'http://localhost:8080';

export default defineConfig({
  plugins: [sveltekit()],
  css: { postcss: { plugins: [fontStep()] } },
  server: {
    port: 5173,
    proxy: {
      // Proxy API calls to the Rust blazer-server during dev
      '/api': backend,
      '/ws':  { target: backend.replace(/^http/, 'ws'), ws: true }
    }
  }
});
