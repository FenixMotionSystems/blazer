import { describe, test, expect } from 'bun:test';
import {
  buildLibrary,
  countItems,
  filterLibrary,
  fold,
  libraryPath,
  tabOf,
  type LibraryChat,
  type LibraryItem,
} from './artifactLibrary';

function item(over: Partial<LibraryItem> = {}): LibraryItem {
  return {
    id: 'item-1',
    sessionId: 'chat-a',
    name: 'informe.md',
    mimeType: 'text/markdown',
    kind: 'markdown',
    sizeBytes: 10,
    createdAt: '2026-12-01T10:00:00Z',
    origin: 'model',
    ...over,
  };
}

function chat(over: Partial<LibraryChat> = {}): LibraryChat {
  return {
    sessionId: 'chat-a',
    title: 'Cocina nueva',
    project: null,
    sizeBytes: 10,
    newestAt: '2026-12-01T10:00:00Z',
    items: [item()],
    ...over,
  };
}

describe('the two tabs', () => {
  test('a chat lands in the tab of what it holds, and only there', () => {
    const tabs = buildLibrary(
      [
        chat({
          items: [
            item({ id: 'up', origin: 'user', name: 'foto.png', createdAt: '2026-12-01T09:00:00Z' }),
            item({ id: 'gen', origin: 'model', name: 'informe.md' }),
          ],
        }),
      ],
      'Sin título',
    );
    expect(tabs.user.map((g) => g.sessionId)).toEqual(['chat-a']);
    expect(tabs.agent.map((g) => g.sessionId)).toEqual(['chat-a']);
    expect(tabs.user[0].items.map((i) => i.id)).toEqual(['up']);
    expect(tabs.agent[0].items.map((i) => i.id)).toEqual(['gen']);
  });

  test('a chat with nothing in a tab is not a header with nothing under it', () => {
    const tabs = buildLibrary(
      [chat({ items: [item({ origin: 'user' })] })],
      'Sin título',
    );
    expect(tabs.agent).toEqual([]);
    expect(tabs.user.length).toBe(1);
  });

  test('the title is the pretty session name, and a chat without one says so', () => {
    const tabs = buildLibrary(
      [chat({ sessionId: 'a', title: '  ' }), chat({ sessionId: 'b', title: 'Presupuesto' })],
      'Sin título',
    );
    expect(tabs.agent.map((g) => g.title)).toEqual(['Sin título', 'Presupuesto']);
  });

  test('newest first, inside the group and between groups', () => {
    const tabs = buildLibrary(
      [
        chat({
          sessionId: 'viejo',
          items: [item({ id: 'v', createdAt: '2026-11-01T10:00:00Z' })],
        }),
        chat({
          sessionId: 'nuevo',
          items: [
            item({ id: 'antiguo', createdAt: '2026-12-01T08:00:00Z' }),
            item({ id: 'reciente', createdAt: '2026-12-02T08:00:00Z' }),
          ],
        }),
      ],
      'Sin título',
    );
    expect(tabs.agent.map((g) => g.sessionId)).toEqual(['nuevo', 'viejo']);
    expect(tabs.agent[0].items.map((i) => i.id)).toEqual(['reciente', 'antiguo']);
  });

  test('the project travels with the group: the picker says where a chat lives', () => {
    const tabs = buildLibrary([chat({ project: 'cocina' })], 'Sin título');
    expect(tabs.agent[0].project).toBe('cocina');
  });
});

describe('the filter', () => {
  const groups = buildLibrary(
    [
      chat({
        sessionId: 'cocina',
        title: 'Planos de la cocina',
        items: [
          item({ id: 'plano', name: 'Plano_Camión.dwg' }),
          item({ id: 'otro', name: 'notas.txt' }),
        ],
      }),
      chat({
        sessionId: 'coche',
        title: 'Presupuesto coche',
        items: [item({ id: 'factura', name: 'factura.pdf' })],
      }),
    ],
    'Sin título',
  ).agent;

  test('matches a file by part of its name, without accents or case', () => {
    const kept = filterLibrary(groups, 'camion');
    expect(kept.map((g) => g.sessionId)).toEqual(['cocina']);
    expect(kept[0].items.map((i) => i.id)).toEqual(['plano']);
  });

  test('a group whose own name matches keeps every file in it', () => {
    const kept = filterLibrary(groups, 'coche');
    expect(kept.map((g) => g.sessionId)).toEqual(['coche']);
    expect(kept[0].items.map((i) => i.id)).toEqual(['factura']);
  });

  test('nothing matching is an empty list, and an empty query is everything', () => {
    expect(filterLibrary(groups, 'zzz')).toEqual([]);
    expect(filterLibrary(groups, '   ')).toEqual(groups);
  });

  test('filtering does not mutate the groups it was given', () => {
    const before = JSON.stringify(groups);
    filterLibrary(groups, 'camion');
    expect(JSON.stringify(groups)).toBe(before);
  });

  test('the count on a tab is what it would show', () => {
    expect(countItems(groups)).toBe(3);
    expect(countItems(filterLibrary(groups, 'camion'))).toBe(1);
  });
});

describe('what the picker asks for', () => {
  test('the ask names the project, so no other project comes back', () => {
    expect(libraryPath('cocina')).toBe('/api/library?project=cocina');
    expect(libraryPath('trajes-2026')).toBe('/api/library?project=trajes-2026');
  });

  test('a chat with no project asks for the loose library', () => {
    expect(libraryPath('')).toBe('/api/library?project=');
  });

  test('the library page asks for everything, with its label', () => {
    expect(libraryPath(null)).toBe('/api/library');
  });
});

describe('pieces', () => {
  test('folding strips accents in the three languages that show up', () => {
    expect(fold('Informe_Q3.PDF')).toBe('informe_q3.pdf');
    expect(fold('Camión')).toBe('camion');
    expect(fold('Größe')).toBe('grosse');
  });

  test('the tab of an origin has one answer', () => {
    expect(tabOf('model')).toBe('agent');
    expect(tabOf('user')).toBe('user');
  });

  test('a library with nothing in it is two empty tabs, not an error', () => {
    expect(buildLibrary([], 'Sin título')).toEqual({ user: [], agent: [] });
  });


  test('un fichero repetido en la conversación es una fila', () => {
    // El servidor arma `items` pegando artefactos y subidas; la lista los pinta
    // con su id como clave. El más nuevo de cada id es la fila.
    const tabs = buildLibrary(
      [
        chat({
          items: [
            item({ id: 'same', name: 'viejo.md', createdAt: '2026-12-01T08:00:00Z' }),
            item({ id: 'same', name: 'nuevo.md', createdAt: '2026-12-02T08:00:00Z' }),
          ],
        }),
      ],
      'Sin título',
    );
    expect(tabs.agent).toHaveLength(1);
    expect(tabs.agent[0].items).toHaveLength(1);
    expect(tabs.agent[0].items[0].name).toBe('nuevo.md');
  });
});
