import { describe, expect, it } from 'bun:test';
import { exportMenuFor, requestDocx } from './canvasExport';

describe('exportMenuFor', () => {
  it('offers no menu for an html artifact — the file IS the answer', () => {
    expect(exportMenuFor({ type: 'html', viewMode: 'preview', docxAvailable: true })).toEqual([]);
  });

  it('offers no menu for code', () => {
    expect(exportMenuFor({ type: 'code', viewMode: 'preview', docxAvailable: true })).toEqual([]);
  });

  it('offers the full set for a rendered report', () => {
    expect(exportMenuFor({ type: 'markdown', viewMode: 'preview', docxAvailable: true })).toEqual([
      'copy',
      'markdown',
      'word',
      'pdf',
    ]);
  });

  it('drops word when the server has no pandoc', () => {
    expect(exportMenuFor({ type: 'markdown', viewMode: 'preview', docxAvailable: false })).toEqual([
      'copy',
      'markdown',
      'pdf',
    ]);
  });

  it('drops pdf in the code view — there is no sheet to print', () => {
    expect(exportMenuFor({ type: 'markdown', viewMode: 'code', docxAvailable: true })).toEqual([
      'copy',
      'markdown',
      'word',
    ]);
  });
});

describe('requestDocx', () => {
  it('posts the markdown and returns the blob', async () => {
    let seen: { url: string; body: unknown } | null = null;
    const fake = (async (url: string, init: RequestInit) => {
      seen = { url, body: JSON.parse(String(init.body)) };
      return new Response(new Blob(['PK...']), { status: 200 });
    }) as unknown as typeof fetch;

    const blob = await requestDocx('# Hola', 'Un informe', 'https://server:8181', fake);

    expect(seen!.url).toBe('https://server:8181/api/export/docx');
    expect(seen!.body).toEqual({ markdown: '# Hola', title: 'Un informe' });
    expect(await blob.text()).toBe('PK...');
  });

  it('surfaces the server error message, not just the status', async () => {
    const fake = (async () =>
      new Response(JSON.stringify({ error: 'pandoc is not installed on this server' }), {
        status: 503,
      })) as unknown as typeof fetch;

    await expect(requestDocx('# Hola', null, '', fake)).rejects.toThrow(
      'pandoc is not installed on this server'
    );
  });

  it('falls back to the status when the body is not json', async () => {
    const fake = (async () =>
      new Response('<html>gateway</html>', { status: 502 })) as unknown as typeof fetch;

    await expect(requestDocx('# Hola', null, '', fake)).rejects.toThrow('HTTP 502');
  });
});
