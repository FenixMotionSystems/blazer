import adapter from '@sveltejs/adapter-static';

/** @type {import('@sveltejs/kit').Config} */
const config = {
  kit: {
    adapter: adapter({
      fallback: 'index.html' // SPA mode
    }),
    alias: {
      $lib: './src/lib'
    },
    version: {
      // Poll _app/version.json so a tab holding an old build is detected and
      // reloaded (see src/lib/staleClient.ts) instead of 404ing a dead chunk.
      pollInterval: 60_000
    }
  }
};

export default config;
