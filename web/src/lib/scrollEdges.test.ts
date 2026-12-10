import { describe, expect, test } from 'bun:test';
import { fadeEdges } from './scrollEdges';

// A row of tabs that scrolls sideways (the providers of the models modal, the
// section bar of Settings on a phone) does not say there is more: the last tab
// ends up clipped and it looks like nothing follows. These two flags are what
// lights up the gradient of the edge that still has more.

describe('fadeEdges', () => {
  test('sin nada que desplazar no se enciende ningún borde', () => {
    expect(fadeEdges(0, 320, 320)).toEqual({ start: false, end: false });
    expect(fadeEdges(0, 300, 320)).toEqual({ start: false, end: false });
  });

  test('al principio solo se enciende el borde de la derecha', () => {
    expect(fadeEdges(0, 900, 320)).toEqual({ start: false, end: true });
  });

  test('en medio se encienden los dos', () => {
    expect(fadeEdges(300, 900, 320)).toEqual({ start: true, end: true });
  });

  test('al final solo queda el de la izquierda', () => {
    expect(fadeEdges(580, 900, 320)).toEqual({ start: true, end: false });
  });

  test('un píxel de suciedad del subpíxel no enciende el degradado de más', () => {
    // Browsers round scrollWidth and scrollLeft to whole pixels, and an edge
    // that stays half a pixel away flickers just as the row reaches its end.
    expect(fadeEdges(579.6, 900, 320)).toEqual({ start: true, end: false });
    expect(fadeEdges(0.4, 900, 320)).toEqual({ start: false, end: true });
  });
});
