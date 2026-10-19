import { describe, expect, it } from 'bun:test';
import { greetingsFor, pickGreeting } from './greetings';

describe('greetingsFor', () => {
  it('sin nombre no ofrece plantillas con {name} ni comas colgando', () => {
    for (const locale of ['es', 'en'] as const) {
      for (const hour of [9, 16, 23]) {
        for (const g of greetingsFor(locale, null, hour)) {
          expect(g.text).not.toContain('{name}');
          expect(g.text).not.toMatch(/,\s*$/);
          expect(g.text).not.toMatch(/,\s*[!?.]?$/);
        }
      }
    }
  });

  it('con nombre hay al menos 3 opciones que lo contienen', () => {
    const withName = greetingsFor('es', 'Ana', 10).filter((g) => g.text.includes('Ana'));
    expect(withName.length).toBeGreaterThanOrEqual(3);
  });

  it('hay entre 10 y 14 saludos por idioma con nombre', () => {
    for (const locale of ['es', 'en'] as const) {
      const n = greetingsFor(locale, 'Ana', 10).length;
      expect(n).toBeGreaterThanOrEqual(10);
      expect(n).toBeLessThanOrEqual(14);
    }
  });

  it('nombre vacío o solo espacios se trata como sin nombre', () => {
    for (const g of greetingsFor('es', '   ', 10)) {
      expect(g.text).not.toContain('{name}');
      expect(g.text).not.toMatch(/,\s*$/);
    }
  });

  it('el saludo por franja horaria depende de la hora (es)', () => {
    const timeText = (hour: number) =>
      greetingsFor('es', null, hour).find((g) => g.key === 'time')!.text;
    expect(timeText(9)).toStartWith('Buenos días');
    expect(timeText(16)).toStartWith('Buenas tardes');
    expect(timeText(23)).toStartWith('Buenas noches');
    expect(timeText(3)).toStartWith('Buenas noches');
  });

  it('el saludo por franja horaria depende de la hora (en)', () => {
    const timeText = (hour: number) =>
      greetingsFor('en', null, hour).find((g) => g.key === 'time')!.text;
    expect(timeText(9)).toStartWith('Good morning');
    expect(timeText(16)).toStartWith('Good afternoon');
    expect(timeText(23)).toStartWith('Good night');
  });

  it('el saludo de franja incluye el nombre cuando lo hay', () => {
    const text = greetingsFor('es', 'Ana', 16).find((g) => g.key === 'time')!.text;
    expect(text).toBe('Buenas tardes, Ana');
  });
});

describe('pickGreeting', () => {
  it('nunca repite previousKey si hay alternativas', () => {
    const previous = pickGreeting('es', 'Ana', 10, null, () => 0).key;
    for (let i = 0; i < 50; i++) {
      const picked = pickGreeting('es', 'Ana', 10, previous, () => i / 50);
      expect(picked.key).not.toBe(previous);
    }
  });

  it('elige con random inyectable', () => {
    const first = pickGreeting('en', null, 10, null, () => 0);
    expect(first.key).toBe(greetingsFor('en', null, 10)[0].key);
  });
});
