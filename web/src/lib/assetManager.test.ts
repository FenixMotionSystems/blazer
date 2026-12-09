import { describe, test, expect } from 'bun:test';
import {
  assetSessionLabel,
  buildAssetRows,
  buildScopeAssetRows,
  chatRowName,
  describeDeleteImpact,
  describeProject,
  formatSize,
  type AssetFile,
  type ProjectAssetSummary,
  type ChatAssetGroup,
} from './assetManager';
import { copyFor } from './i18n';

/** The words the panel hands the list, one per language. */
const untitledEs = copyFor('es').assetUntitled;
const untitledEn = copyFor('en').assetUntitled;

function file(over: Partial<AssetFile> = {}): AssetFile {
  return {
    id: 'f1',
    sessionId: 's1',
    originalName: 'informe.pdf',
    storedName: 'f1-informe.pdf',
    sizeBytes: 1024,
    createdAt: '2026-08-04T10:00:00Z',
    mimeType: 'application/pdf',
    kind: 'pdf',
    ...over,
  };
}

function project(over: Partial<ProjectAssetSummary> = {}): ProjectAssetSummary {
  return {
    slug: 'hypercar',
    fileCount: 2,
    artifactCount: 1,
    sizeBytes: 5_000_000,
    newestAt: '2026-08-04T09:00:00Z',
    ...over,
  };
}

describe('formatSize', () => {
  test('keeps a decimal below ten so 1.4 GB is not read as 1 GB', () => {
    expect(formatSize(1.4 * 1024 ** 3)).toBe('1.4 GB');
    expect(formatSize(512)).toBe('512 B');
    expect(formatSize(20 * 1024 ** 2)).toBe('20 MB');
  });

  test('nonsense sizes do not render as a number', () => {
    expect(formatSize(Number.NaN)).toBe('—');
    expect(formatSize(-1)).toBe('—');
  });
});

describe('buildAssetRows', () => {
  test('a project competes with loose files instead of sitting in its own block', () => {
    // The whole point of the collapsed row: activity inside a project surfaces
    // in the global list without expanding it.
    const rows = buildAssetRows(
      [file({ id: 'old', createdAt: '2026-08-01T00:00:00Z' })],
      [project({ newestAt: '2026-08-04T23:00:00Z' })],
      untitledEs,
    );
    expect(rows[0].type).toBe('project');
    expect(rows[1].type).toBe('file');
  });

  test('sorting by size answers the question the screen exists for', () => {
    const rows = buildAssetRows(
      [file({ id: 'small', sizeBytes: 10 })],
      [project({ sizeBytes: 900_000 })],
      untitledEs,
      'largest',
    );
    expect(rows[0].name).toBe('hypercar');
  });

  test('an empty project sinks under recency rather than leading the list', () => {
    // No timestamp must not sort as "newest"; an empty group is not news.
    const rows = buildAssetRows(
      [file({ createdAt: '2026-01-01T00:00:00Z' })],
      [project({ newestAt: null })],
      untitledEs,
    );
    expect(rows[0].type).toBe('file');
  });

  test('a file with no original name still has something to click', () => {
    const rows = buildAssetRows(
      [file({ originalName: '', storedName: 'f1-x.bin' })],
      [],
      untitledEs,
    );
    expect(rows[0].name).toBe('f1-x.bin');
  });
});

// Las palabras las pone la pantalla (i18n), no este módulo: lo que se prueba aquí
// es qué se cuenta y en qué orden, no en qué idioma.
const rowCopy = { yours: '{count} tuyos', agent: '{count} del agente', empty: 'vacío' };
const impactCopy = {
  alone: 'Nada más lo enlaza: se borrará el fichero.',
  keptByOne: 'Otra sesión lo sigue enlazando, así que el fichero se conserva.',
  keptByMany: 'Otras {count} sesiones lo siguen enlazando, así que el fichero se conserva.',
};

describe('describeProject', () => {
  test('names both origins so the row says what is inside', () => {
    expect(describeProject(project(), rowCopy)).toBe('2 tuyos · 1 del agente');
  });

  test('omits an origin that has nothing rather than printing a zero', () => {
    expect(describeProject(project({ artifactCount: 0 }), rowCopy)).toBe('2 tuyos');
    expect(describeProject(project({ fileCount: 0, artifactCount: 0 }), rowCopy)).toBe('vacío');
  });
});

describe('describeDeleteImpact', () => {
  test('says plainly when this is the last reference', () => {
    expect(describeDeleteImpact([file({ id: 'f1' })], 'f1', impactCopy)).toBe(impactCopy.alone);
  });

  test('says the file survives when others hold it — or nobody dares press it', () => {
    const refs = [file({ id: 'f1', sessionId: 's1' }), file({ id: 'f2', sessionId: 's2' })];
    expect(describeDeleteImpact(refs, 'f1', impactCopy)).toBe(impactCopy.keptByOne);
  });

  test('counts sessions, not records, so two refs from one session read as one', () => {
    const refs = [
      file({ id: 'f1', sessionId: 's1' }),
      file({ id: 'f2', sessionId: 's2' }),
      file({ id: 'f3', sessionId: 's2' }),
    ];
    expect(describeDeleteImpact(refs, 'f1', impactCopy)).toBe(impactCopy.keptByOne);
    const twoOthers = [
      file({ id: 'f1', sessionId: 's1' }),
      file({ id: 'f2', sessionId: 's2' }),
      file({ id: 'f3', sessionId: 's3' }),
    ];
    expect(describeDeleteImpact(twoOthers, 'f1', impactCopy)).toContain('Otras 2 sesiones');
  });
});

describe('the loose file subtitle', () => {
  test('shows the conversation title, not the session uuid', () => {
    const titles = { '6f1c2b7a-un-uuid': 'Presupuesto de la caseta' };
    expect(assetSessionLabel('6f1c2b7a-un-uuid', titles)).toBe(
      'Presupuesto de la caseta',
    );
  });

  test('falls back to the session id only when there is no title', () => {
    const titles = { 'otra-sesion': 'Algo' };
    // Unknown session (a project-scoped one the client has not listed) or a
    // blank title: the uuid is the only thing left that identifies the row.
    expect(assetSessionLabel('6f1c2b7a-un-uuid', titles)).toBe('6f1c2b7a-un-uuid');
    expect(assetSessionLabel('otra-sesion', { 'otra-sesion': '   ' })).toBe('otra-sesion');
    expect(assetSessionLabel('', {})).toBe('');
  });
});

describe('chats without a project', () => {
  const chat = (over: Partial<ChatAssetGroup> = {}): ChatAssetGroup => ({
    sessionId: 'chat-a',
    title: 'Fotos del viaje',
    sizeBytes: 3000,
    newestAt: '2026-08-04T12:00:00Z',
    items: [
      { id: 'upl-1', sessionId: 'chat-a', name: 'foto.png', storedName: 'upl-1-foto.png',
        mimeType: 'image/png', kind: 'image', sizeBytes: 2000,
        createdAt: '2026-08-04T12:00:00Z', origin: 'user' },
      { id: 'art-1', sessionId: 'chat-a', name: 'reporte.md', storedName: 'art-1-reporte.md',
        mimeType: 'text/markdown', kind: 'markdown', sizeBytes: 1000,
        createdAt: '2026-08-04T11:00:00Z', origin: 'model' },
    ],
    ...over,
  });

  test('a chat competes for position like a project, named by its title', () => {
    const rows = buildAssetRows(
      [file({ id: 'old', createdAt: '2026-08-01T00:00:00Z' })],
      [project({ newestAt: '2026-08-02T00:00:00Z' })],
      untitledEs,
      'recent',
      [chat({ newestAt: '2026-08-05T00:00:00Z' })],
    );
    expect(rows[0].type).toBe('chat');
    expect(rows[0].name).toBe('Fotos del viaje');
    expect(rows[1].type).toBe('project');
  });

  test('an untitled chat is named in the language the app speaks', () => {
    // The row used to say «Sin título» in English too: the parameter that
    // carries the translated word had a Spanish default and nobody passed it.
    const blank = chat({ title: '   ' });
    expect(chatRowName(blank, untitledEs)).toBe('Sin título');
    expect(chatRowName(blank, untitledEn)).toBe('Untitled');
    // And through the list the panel actually builds, in English.
    const rows = buildAssetRows([], [], untitledEn, 'recent', [blank]);
    expect(rows[0].name).toBe('Untitled');
  });

  test('a chat with nothing inside is not a row', () => {
    const rows = buildAssetRows([], [], untitledEs, 'recent', [chat({ items: [] })]);
    expect(rows).toEqual([]);
  });

  test('each item keeps its origin so the row can say who made it', () => {
    const rows = buildAssetRows([], [], untitledEs, 'recent', [chat()]);
    const row = rows[0];
    if (row.type !== 'chat') throw new Error('not a chat row');
    expect(row.chat.items.map((item) => item.origin)).toEqual(['user', 'model']);
  });
});

describe('a project opened in the manager', () => {
  const chat = (over: Partial<ChatAssetGroup> = {}): ChatAssetGroup => ({
    sessionId: 'chat-a',
    title: 'Diseño del logo',
    sizeBytes: 3000,
    newestAt: '2026-08-04T12:00:00Z',
    items: [
      { id: 'upl-1', sessionId: 'chat-a', name: 'foto.png', storedName: 'upl-1-foto.png',
        mimeType: 'image/png', kind: 'image', sizeBytes: 2000,
        createdAt: '2026-08-04T12:00:00Z', origin: 'user' },
    ],
    ...over,
  });

  test('its files come grouped by chat, like the loose ones', () => {
    // The drill-in listed every upload and artifact flat, with no conversation
    // in sight: the files of a chat inside a project read like the files of a
    // loose chat (lote 17) or they cannot be told apart.
    const rows = buildScopeAssetRows([file({ id: 'upl-1', sessionId: 'chat-a' })], [chat()], untitledEs);
    expect(rows.length).toBe(1);
    expect(rows[0].type).toBe('chat');
    if (rows[0].type !== 'chat') throw new Error('not a chat row');
    expect(rows[0].name).toBe('Diseño del logo');
    expect(rows[0].chat.items.map((item) => item.name)).toEqual(['foto.png']);
  });

  test('an upload no chat claims is still a row of its own', () => {
    // A session that was deleted kept its uploads in the project's pile: losing
    // them from the screen would make the bytes impossible to delete.
    const rows = buildScopeAssetRows(
      [
        file({ id: 'upl-1', sessionId: 'chat-a' }),
        file({ id: 'huerfano', sessionId: 'sesion-borrada', sizeBytes: 999 }),
      ],
      [chat()],
      untitledEs,
    );
    expect(rows.length).toBe(2);
    const flat = rows.filter((row) => row.type === 'file');
    expect(flat.map((row) => row.type === 'file' && row.file.id)).toEqual(['huerfano']);
  });

  test('the chat and the loose rows share one order', () => {
    const rows = buildScopeAssetRows(
      [file({ id: 'huerfano', sessionId: 'x', createdAt: '2026-08-01T00:00:00Z' })],
      [chat()],
      untitledEs,
      'recent',
    );
    expect(rows[0].type).toBe('chat');
    expect(rows[1].type).toBe('file');
  });


  test('un fichero repetido dentro de la conversación es una fila', () => {
    // El panel pinta los ficheros de una conversación con su id como clave, y
    // el servidor los arma juntando artefactos y subidas.
    const rows = buildScopeAssetRows(
      [],
      [
        chat({
          items: [
            { ...chat().items[0], id: 'same', name: 'viejo.png' },
            { ...chat().items[0], id: 'same', name: 'nuevo.png' },
          ],
        }),
      ],
      untitledEs,
    );
    const row = rows.find((entry) => entry.type === 'chat');
    if (!row || row.type !== 'chat') throw new Error('no chat row');
    expect(row.chat.items.map((item) => item.name)).toEqual(['viejo.png']);
  });
});
