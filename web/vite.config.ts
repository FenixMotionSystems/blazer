import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

export default defineConfig({
  plugins: [sveltekit()],
  server: {
    port: 5173,
    proxy: {
      // Proxy API calls to the Rust blazer-server during dev
      '/api': 'http://localhost:8080',
      '/ws':  { target: 'ws://localhost:8080', ws: true }
    }
  }
});
