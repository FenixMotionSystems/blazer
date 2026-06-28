/// <reference types="vite/client" />

// Side-effect CSS imports (e.g. `import 'katex/dist/katex.min.css'`, app.css).
declare module '*.css';

declare global {
  // eslint-disable-next-line @typescript-eslint/no-namespace
  namespace App {}
}

export {};
