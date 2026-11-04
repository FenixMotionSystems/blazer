// Build-time PostCSS plugin behind the "text size" setting.
//
// The stylesheet states almost every size in px, so changing the root font
// size would not move them, and `zoom` would also scale spacing and break the
// pixel maths in the JS that positions menus. Instead, each `font-size: Npx`
// becomes `calc(Npx + var(--font-step, 0px))`. With the variable unset (or 0)
// the computed value is the same Npx as before.
//
// Written without importing postcss so it works with any hoisting layout.
const PX = /^(-?(?:\d+\.?\d*|\.\d+))px$/;

/** @returns {string | null} rewritten value, or null when it must stay as is. */
export function withFontStep(value) {
  const match = PX.exec(value.trim());
  if (!match) return null;
  if (Number(match[1]) <= 0) return null;
  return `calc(${match[1]}px + var(--font-step, 0px))`;
}

/** @type {import('postcss').PluginCreator<void>} */
export default function fontStepPlugin() {
  return {
    postcssPlugin: 'blazer-font-step',
    Declaration: {
      'font-size'(decl) {
        const next = withFontStep(decl.value);
        if (next !== null) decl.value = next;
      },
    },
  };
}
fontStepPlugin.postcss = true;
