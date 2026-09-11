import { describe, expect, it } from 'bun:test';
import { tableOfContents } from './tableOfContents';
import { renderMarkdown } from './markdown';

describe('tableOfContents', () => {
  it('lists headings in order with slugged ids', () => {
    const toc = tableOfContents('# Informe\n\ntexto\n\n## Resumen ejecutivo\n\n### Detalle\n');
    expect(toc).toEqual([
      { level: 1, text: 'Informe', id: 'informe' },
      { level: 2, text: 'Resumen ejecutivo', id: 'resumen-ejecutivo' },
      { level: 3, text: 'Detalle', id: 'detalle' },
    ]);
  });

  it('folds accents the same way the renderer does', () => {
    expect(tableOfContents('## Evolución de Transformers')[0].id).toBe('evolucion-de-transformers');
  });

  it('ignores headings inside fenced code', () => {
    const md = '# Real\n\n```sh\n# no soy una sección\n```\n\n## También real\n';
    expect(tableOfContents(md).map((e) => e.text)).toEqual(['Real', 'También real']);
  });

  it('ignores h4 and deeper — an index is a map, not a street list', () => {
    expect(tableOfContents('#### Nota al pie')).toEqual([]);
  });

  it('ignores a bare # with no text', () => {
    expect(tableOfContents('#\n#   \n')).toEqual([]);
  });

  it('disambiguates repeated headings so each addresses its own section', () => {
    const toc = tableOfContents('## Fuentes\n\n## Fuentes\n\n## Fuentes\n');
    expect(toc.map((e) => e.id)).toEqual(['fuentes', 'fuentes-2', 'fuentes-3']);
  });

  it('every entry addresses an anchor the renderer actually emits', () => {
    // The invariant. Before this was shared, the renderer numbered duplicate
    // slugs in level order (h3s, then h2s, then h1s) while the index numbered
    // them in document order, so entries pointed at anchors nothing carried.
    const md = [
      '# Informe',
      '## Fuentes',
      '### Detalle',
      '## Fuentes',
      '# Informe',
      '## Fuentes',
    ].join('\n\n');
    const html = renderMarkdown(md);
    for (const entry of tableOfContents(md)) {
      expect(html).toContain(`id="${entry.id}"`);
    }
    expect(tableOfContents(md).map((e) => e.id)).toEqual([
      'informe',
      'fuentes',
      'detalle',
      'fuentes-2',
      'informe-2',
      'fuentes-3',
    ]);
  });

  it('returns nothing for a document with no headings', () => {
    expect(tableOfContents('solo texto plano')).toEqual([]);
  });
});
