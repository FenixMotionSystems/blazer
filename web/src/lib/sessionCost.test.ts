import { describe, expect, test } from 'bun:test';
import { describeSessionCost, formatSessionCost } from './sessionCost';

describe('gasto de la sesión', () => {
  test('sin libro de gasto o sin llamadas no se enseña nada', () => {
    expect(formatSessionCost(null)).toBe('');
    expect(formatSessionCost({ enabled: false })).toBe('');
    expect(formatSessionCost({ enabled: true, calls: 0, costUsd: 0 })).toBe('');
  });

  test('céntimos con dos decimales y menos de un céntimo como tal', () => {
    expect(formatSessionCost({ enabled: true, calls: 3, costUsd: 0.4231 })).toBe('$0.42');
    expect(formatSessionCost({ enabled: true, calls: 1, costUsd: 0.0004 })).toBe('<$0.01');
    expect(formatSessionCost({ enabled: true, calls: 9, costUsd: 12.34 })).toBe('$12.3');
  });

  test('un plan de suscripción a 0 se enseña como $0.00, no se esconde', () => {
    expect(formatSessionCost({ enabled: true, calls: 4, costUsd: 0 })).toBe('$0.00');
  });

  test('con llamadas sin precio, la cifra lleva + y el detalle lo explica', () => {
    const cost = { enabled: true, calls: 5, costUsd: 0.1, unpricedCalls: 2, inputTokens: 12000, cachedTokens: 9000, outputTokens: 800 };
    expect(formatSessionCost(cost)).toBe('$0.10+');
    expect(describeSessionCost(cost)).toContain('2 sin precio conocido');
    expect(describeSessionCost(cost)).toContain('12k de entrada (9k en caché)');
  });

  test('si ninguna llamada tiene precio no se inventa un $0', () => {
    expect(formatSessionCost({ enabled: true, calls: 3, costUsd: 0, unpricedCalls: 3 })).toBe('');
  });
});
