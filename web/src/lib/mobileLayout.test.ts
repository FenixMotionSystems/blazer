import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';

// Guards from the 360×780 audit (lot 172). Every rule here exists because what
// it watches overflowed its box on a phone: the Design selector cut on the
// right, the row of a provider turned into a column of letters, the modals
// measuring with `vh` (which includes the browser bar) eating the header and
// the footer, the rows that scroll without saying there is more, and a floating
// element (the toasts) painted over an open modal.
const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

const settings = read('./components/settings/SettingsView.svelte');
const providers = read('./components/settings/sections/ProvidersSection.svelte');
const design = read('./components/settings/sections/DesignSection.svelte');
const selector = read('./components/ModelSelector.svelte');
const modal = read('./components/ui/Modal.svelte');
const toasts = read('./components/ui/Toasts.svelte');
const designer = read('./components/settings/ConfigDesignerPanel.svelte');
const appCss = read('../app.css');

/** No comments: the prose may name what the rules no longer do. */
const bare = (source: string) => source.replace(/\/\*[\s\S]*?\*\//g, '');

/** The body of the first rule whose selector matches, or null. */
function rule(source: string, selector: RegExp): string | null {
  const text = bare(source);
  const styles = text.slice(text.lastIndexOf('<style')).replace(/^<style[^>]*>/, '');
  for (const match of styles.matchAll(/([^{}]+)\{([^}]*)\}/g)) {
    if (selector.test(match[1].trim())) return match[2];
  }
  return null;
}

/** The body of an @media block, by its condition. */
function mediaBlock(source: string, condition: string): string {
  const styles = bare(source);
  const at = styles.indexOf(`@media (${condition})`);
  if (at === -1) return '';
  const open = styles.indexOf('{', at);
  let depth = 0;
  for (let i = open; i < styles.length; i += 1) {
    if (styles[i] === '{') depth += 1;
    else if (styles[i] === '}') {
      depth -= 1;
      if (depth === 0) return styles.slice(open + 1, i);
    }
  }
  return '';
}

describe('una fila de opciones cabe en un móvil', () => {
  // «Favoritos en el cuadro de texto | Píldora» measured 326 px in a 260 box
  // and ran out of the card on the right (360 px, Android, 10-12).
  test('la caja segmentada parte en dos líneas en vez de salirse', () => {
    const body = rule(settings, /\.s-panel :global\(\.preset-row:has\(> \.active-pill\)\)/);
    expect(body).not.toBeNull();
    expect(body).toContain('flex-wrap: wrap');
    expect(body).not.toContain('nowrap');
  });

  test('los botones del tema y del acento siguen viviendo en Diseño', () => {
    expect(design).toContain('settingsTheme');
    // Fénix among the three themes, and through the same `setTheme` as General:
    // two different paths would end up saying different things about the same
    // theme.
    expect(design).toContain("id: 'fenix'");
    expect(design).toContain('setTheme(choice.id)');
    expect(design).toContain('accentFollowsDesign');
  });
});

describe('la fila de un provider en un móvil', () => {
  // At 360 the name was down to 21 px: one letter per line, and the URL
  // vertical. The whole row has to be able to break in two.
  test('parte en dos líneas y las acciones van debajo, a la derecha', () => {
    const mobile = mediaBlock(settings, 'max-width: 720px');
    expect(mobile).toMatch(/\.provider-row\)\s*\{[^}]*flex-wrap:\s*wrap/);
    expect(mobile).toMatch(/\.prov-row-actions\)\s*\{[^}]*margin-left:\s*auto/);
  });

  test('el nombre y el endpoint ya no se aprietan a una letra por línea', () => {
    // The minimum of the identity cell is what decides whether the name fits.
    expect(providers).toContain('prov-id-cell');
    expect(rule(settings, /\.s-panel :global\(\.provider-row\)/) ?? '').not.toContain('nowrap');
  });
});

describe('un modal cabe en la pantalla visible', () => {
  // `vh` measures the layout window: on Android that includes the browser bar,
  // so an 85vh modal runs off the top and the bottom.
  test('los modales miden con dvh y no solo con vh', () => {
    expect(rule(modal, /^\.modal$/)).toContain('80dvh');
    expect(rule(modal, /^\.modal\.settings-modal$/)).toContain('85dvh');
    expect(rule(modal, /^\.modal\.agent-project-modal$/)).toContain('85dvh');
    // The veil leaves enough air that the modal does not touch the edges.
    expect(mediaBlock(modal, 'max-width: 720px')).toMatch(/\.overlay\s*\{[^}]*padding:/);
  });

  test('el de modelos mide con dvh en escritorio y en móvil', () => {
    expect(rule(selector, /^\.selector-modal$/)).toContain('dvh');
    expect(mediaBlock(selector, 'max-width: 840px')).toMatch(/\.selector-modal\s*\{[^}]*dvh/);
  });

  test('el del diseñador de configuración también', () => {
    // The first `.designer-panel` rule only carries `position: relative`; the
    // one that sizes the panel is the second, so it is looked up by its height.
    expect(designer).toContain('height: min(88dvh, 900px)');
    expect(mediaBlock(designer, 'max-width: 900px')).toMatch(/height:\s*100dvh/);
  });
});

describe('los flotantes no tapan un modal abierto', () => {
  test('los avisos se pintan debajo del velo del modal', () => {
    const overlay = Number(/z-index:\s*(\d+)/.exec(rule(modal, /^\.overlay$/) ?? '')?.[1]);
    const stack = Number(/z-index:\s*(\d+)/.exec(rule(toasts, /^\.toasts$/) ?? '')?.[1]);
    expect(overlay).toBeGreaterThan(0);
    expect(stack).toBeGreaterThan(0);
    expect(stack).toBeLessThan(overlay);
  });
});

describe('una fila que se desplaza dice que hay más', () => {
  test('las pestañas de proveedores del modal de modelos', () => {
    expect(selector).toContain('use:edgeFade');
  });

  test('la barra de secciones de Ajustes', () => {
    expect(settings).toContain('use:edgeFade');
  });

  test('el degradado está en la hoja global, que es de donde lo leen las dos', () => {
    expect(appCss).toContain("[data-fade-end='1']");
    expect(appCss).toContain("[data-fade-start='1']");
  });
});
