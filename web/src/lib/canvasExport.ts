/** What the canvas's download button offers, and how Word gets made.
 *
 *  A report is not the same artifact as a web page. Asked to "download" a
 *  generated HTML page, the only sane answer is the HTML file — nobody wants
 *  their game handed over as a Word document. Asked to download a written
 *  report, the file format is a real question, so that is the only case that
 *  opens a menu.
 */

export type ExportFormat = 'copy' | 'markdown' | 'word' | 'pdf';

/** Artifact kinds whose download is a document decision rather than a file. */
function isDocument(type: string | null | undefined): boolean {
  return type === 'markdown';
}

/**
 * The menu for this artifact, in order. An empty array means "no menu" — the
 * caller should download the source directly on click.
 *
 * `word` drops out when the server has no pandoc: an entry that always fails
 * is worse than no entry. `pdf` needs the rendered sheet, so it drops out in
 * the code view, where there is nothing laid out to print.
 */
export function exportMenuFor(options: {
  type: string | null | undefined;
  viewMode: 'code' | 'preview';
  docxAvailable: boolean;
}): ExportFormat[] {
  if (!isDocument(options.type)) return [];
  const menu: ExportFormat[] = ['copy', 'markdown'];
  if (options.docxAvailable) menu.push('word');
  if (options.viewMode === 'preview') menu.push('pdf');
  return menu;
}

/** Ask the server to turn markdown into a real `.docx`.
 *
 *  The conversion is pandoc's, server-side — the same route ChatGPT's export
 *  takes. Building OOXML in the browser would mean a dependency and a
 *  hand-written translator for every markdown construct; pandoc already knows
 *  headings, tables, lists and hyperlinks.
 */
export async function requestDocx(
  markdown: string,
  title: string | null | undefined,
  baseUrl: string,
  fetchImpl: typeof fetch = fetch,
  headers?: HeadersInit,
): Promise<Blob> {
  const res = await fetchImpl(`${baseUrl}/api/export/docx`, {
    method: 'POST',
    headers: new Headers([
      ...new Headers(headers ?? {}),
      ['content-type', 'application/json'],
    ] as unknown as HeadersInit),
    body: JSON.stringify({ markdown, title: title ?? null }),
  });
  if (!res.ok) {
    let detail = `HTTP ${res.status}`;
    try {
      const body = await res.json();
      if (typeof body?.error === 'string' && body.error.trim()) detail = body.error.trim();
    } catch {
      // Not JSON — the status is all there is to report.
    }
    throw new Error(detail);
  }
  return res.blob();
}
