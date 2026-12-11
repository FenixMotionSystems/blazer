// El idioma con el que abre una instalación nueva (lote 203, decisión 5): el
// del navegador —el del sistema, en la práctica—, como la TUI lee el locale del
// sistema. El español sigue siendo uno de los dos y, una vez elegido, manda lo
// guardado.
//
// La regla es pura a propósito: se prueba sin navegador y sin tocar el store,
// que es lo que permite fijar los tres casos de verdad (guardado, navegador y
// ninguno de los dos).

import { describe, expect, test } from 'bun:test';
import { resolveLocale } from './app.svelte';

describe('el idioma de una instalación nueva', () => {
  test('lo guardado manda sobre el navegador', () => {
    expect(resolveLocale('en', ['es-ES'])).toBe('en');
    expect(resolveLocale('es', ['en-US'])).toBe('es');
  });

  test('sin nada guardado, el del navegador', () => {
    expect(resolveLocale(null, ['en-GB'])).toBe('en');
    expect(resolveLocale(null, ['es-AR'])).toBe('es');
  });

  test('manda el primero que Blazer habla, no el primero de la lista', () => {
    expect(resolveLocale(null, ['fr-FR', 'en-US'])).toBe('en');
    expect(resolveLocale(null, ['de-DE', 'es-MX', 'en-US'])).toBe('es');
  });

  test('un navegador que no habla ninguno de los dos cae en el español, como la TUI', () => {
    expect(resolveLocale(null, ['fr-FR'])).toBe('es');
    expect(resolveLocale(null, [])).toBe('es');
  });

  test('lo guardado que no es un idioma no cuenta', () => {
    expect(resolveLocale('fr', ['en-US'])).toBe('en');
  });
});
