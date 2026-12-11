// Qué manda cada Enter del cuadro, como en la TUI (lote 192).
//
// Enter deja el mensaje a la cola, al final del turno. Ctrl+Enter es un «ya»:
// el agente lo lee en el siguiente punto seguro, sin cortar la generación.
// Ctrl+Shift+Enter corta en seco y manda el texto como cambio de dirección.
//
// La decisión es pura y vive aquí porque tiene cuatro maneras de equivocarse:
// el Enter de un IME (que confirma un candidato), el teclado de cristal de un
// móvil (donde Enter es un salto de línea), Shift+Enter (que lleva siéndolo
// siempre) y el Mac, donde el equivalente de Ctrl es Cmd.

/** Lo que un Enter pide: uno de los tres tipos, o nada (lo trata el textarea). */
export type SendKind = 'queue' | 'now' | 'steer';

/** La parte de un `KeyboardEvent` que esta decisión lee. */
export interface SendKey {
  key: string;
  shiftKey: boolean;
  ctrlKey: boolean;
  metaKey: boolean;
  /** True mientras un IME está componiendo (texto predictivo, candidatos CJK). */
  isComposing?: boolean;
  /** 229 es el «lo lleva el IME» de los teclados de Android y de todo IME. */
  keyCode?: number;
}

/**
 * El tipo que pide esta tecla, o `null` cuando el cuadro no la reclama y el
 * textarea hace lo suyo (que para Enter es un salto de línea).
 *
 * `softKeyboard` es el móvil: allí no hay Ctrl con el que distinguir nada, así
 * que Enter escribe y manda el botón (con su menú de tres opciones).
 */
export function sendKindFor(e: SendKey, softKeyboard: boolean): SendKind | null {
  if (e.key !== 'Enter') return null;
  // El IME decide primero: un Ctrl+Enter de un IME sigue siendo suyo.
  if (e.isComposing || e.keyCode === 229) return null;
  const ctrl = e.ctrlKey || e.metaKey;
  if (ctrl && e.shiftKey) return 'steer';
  if (ctrl) return 'now';
  if (softKeyboard) return null;
  // Shift+Enter es el salto de línea explícito en un teclado físico.
  if (e.shiftKey) return null;
  return 'queue';
}
