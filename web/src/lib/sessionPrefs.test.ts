// Lote 192: cómo se lleva una conversación — el par que corre y el modo en que
// pregunta — se guarda con la conversación, en el servidor. Lo que llega de
// allí se lee sin fiarse: un servidor viejo, un campo vacío o un modo que ya no
// existe no pueden dejar la píldora ni el chip con un nombre que nadie puede
// mandar.

import { describe, expect, test } from 'bun:test';
import { modeFromPrefs, pairFromPrefs, parseSessionPrefs, prefsBody } from './sessionPrefs';

describe('lo que el servidor dice de una conversación', () => {
  test('el par y el modo se leen enteros', () => {
    expect(
      parseSessionPrefs({ providerId: 'chatgpt', model: 'gpt-6.2-sol', mode: 'plan' }),
    ).toEqual({ providerId: 'chatgpt', model: 'gpt-6.2-sol', mode: 'plan' });
  });

  test('un campo vacío no es un valor', () => {
    expect(parseSessionPrefs({ providerId: '  ', model: '  ', mode: '' })).toEqual({});
    expect(parseSessionPrefs(null)).toEqual({});
    expect(parseSessionPrefs('no soy un objeto')).toEqual({});
  });

  test('un modo que la web ya no ofrece se descarta, no se pinta', () => {
    expect(parseSessionPrefs({ mode: 'yolo' })).toEqual({});
    expect(modeFromPrefs({ mode: 'ask' })).toBe('ask');
    expect(modeFromPrefs({ mode: 'yolo' })).toBeNull();
  });

  test('sin modelo no hay par que poner en la píldora', () => {
    expect(pairFromPrefs({ providerId: 'local' })).toBeNull();
    expect(pairFromPrefs({ model: 'ornith' })).toEqual({ model: 'ornith' });
    expect(pairFromPrefs({ providerId: 'local', model: 'ornith' })).toEqual({
      providerId: 'local',
      model: 'ornith',
    });
  });

  test('lo que se escribe lleva solo lo que cambia', () => {
    expect(prefsBody({ mode: 'ask' })).toEqual({ mode: 'ask' });
    expect(prefsBody({ providerId: 'local', model: 'ornith' })).toEqual({
      providerId: 'local',
      model: 'ornith',
    });
    expect(prefsBody({})).toEqual({});
  });
});
