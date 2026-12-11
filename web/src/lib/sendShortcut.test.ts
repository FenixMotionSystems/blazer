// Los tres tipos de mensaje del cuadro, como en la TUI (lote 192): Enter deja
// el mensaje a la cola, al final del turno; Ctrl+Enter es un «ya», que el
// agente lee en el siguiente punto seguro sin cortar nada; Ctrl+Shift+Enter
// corta la generación en seco y manda el texto como cambio de dirección.
//
// La decisión vive aquí, pura, porque tiene cuatro formas de equivocarse: un
// IME que confirma con Enter, un teclado de cristal donde Enter es un salto de
// línea, Shift+Enter que lleva siéndolo siempre, y el Mac, donde el equivalente
// de Ctrl es Cmd.

import { describe, expect, test } from 'bun:test';
import { sendKindFor, type SendKey } from './sendShortcut';

function key(over: Partial<SendKey> = {}): SendKey {
  return { key: 'Enter', shiftKey: false, ctrlKey: false, metaKey: false, ...over };
}

describe('qué manda cada Enter', () => {
  test('Enter a secas deja el mensaje a la cola', () => {
    expect(sendKindFor(key(), false)).toBe('queue');
  });

  test('Ctrl+Enter es un «ya»', () => {
    expect(sendKindFor(key({ ctrlKey: true }), false)).toBe('now');
  });

  test('Ctrl+Shift+Enter corta y redirige', () => {
    expect(sendKindFor(key({ ctrlKey: true, shiftKey: true }), false)).toBe('steer');
  });

  test('en un Mac, Cmd hace lo mismo que Ctrl', () => {
    expect(sendKindFor(key({ metaKey: true }), false)).toBe('now');
    expect(sendKindFor(key({ metaKey: true, shiftKey: true }), false)).toBe('steer');
  });

  test('Shift+Enter sigue siendo un salto de línea', () => {
    expect(sendKindFor(key({ shiftKey: true }), false)).toBeNull();
  });

  test('en el móvil Enter es un salto de línea y manda el botón', () => {
    expect(sendKindFor(key(), true)).toBeNull();
    // …pero las teclas con Ctrl, si el teclado las tiene, siguen diciendo lo suyo.
    expect(sendKindFor(key({ ctrlKey: true }), true)).toBe('now');
  });

  test('una tecla que no es Enter no es asunto de este cuadro', () => {
    expect(sendKindFor(key({ key: 'a' }), false)).toBeNull();
    expect(sendKindFor(key({ key: 'Escape' }), false)).toBeNull();
  });

  test('el Enter de un IME confirma el candidato, no manda nada', () => {
    expect(sendKindFor(key({ isComposing: true }), false)).toBeNull();
    expect(sendKindFor(key({ keyCode: 229 }), false)).toBeNull();
    // Ni siquiera con Ctrl: un IME con Ctrl+Enter sigue siendo suyo.
    expect(sendKindFor(key({ ctrlKey: true, isComposing: true }), false)).toBeNull();
  });
});
