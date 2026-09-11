import { describe, expect, it } from 'bun:test';
import {
  faviconFor,
  hostFor,
  linkifyCitations,
  splitReportSources,
} from './reportCitations';
import { escHtml, renderMarkdown } from './markdown';

const REPORT = `# Informe

La eólica lidera [1] y la solar la sigue [2].

## Fuentes

- [1] *Un título* — ACM — https://dl.acm.org/doi/10.1145/x
- [2] *Otro* — Nature — https://www.nature.com/articles/y
`;

describe('splitReportSources', () => {
  it('returns null for an ordinary message', () => {
    expect(splitReportSources('Hola, mira el paso [1] de la receta.')).toBeNull();
  });

  it('returns null when the heading exists but nothing under it parses', () => {
    expect(splitReportSources('## Fuentes\n\nNo consulté ninguna.')).toBeNull();
  });

  it('parses dashed entries and keeps the body above the heading', () => {
    const report = splitReportSources(REPORT)!;
    expect(report.heading).toBe('## Fuentes');
    expect(report.body).toContain('La eólica lidera');
    expect(report.body).not.toContain('dl.acm.org');
    expect(report.sources).toEqual([
      { n: 1, text: '*Un título* — ACM', url: 'https://dl.acm.org/doi/10.1145/x' },
      { n: 2, text: '*Otro* — Nature', url: 'https://www.nature.com/articles/y' },
    ]);
  });

  it('parses the pre-fix shape too: bare lines with no list marker', () => {
    // Every report written before the prompt template was corrected looks
    // like this, and those are exactly the ones worth rescuing.
    const old = '# T\n\nClaim [1].\n\n## Fuentes\n[1] Título — https://example.com/a\n[2] Otro — https://example.com/b\n';
    expect(splitReportSources(old)!.sources.map((s) => s.n)).toEqual([1, 2]);
  });

  it('handles an entry written as a markdown link', () => {
    const md = 'x [1]\n\n## Sources\n- [1] [Attention](https://arxiv.org/abs/1706.03762)\n';
    expect(splitReportSources(md)!.sources[0]).toEqual({
      n: 1,
      text: 'Attention',
      url: 'https://arxiv.org/abs/1706.03762',
    });
  });

  it('leaves the live progress canvas alone', () => {
    // researchSourcesMarkdown (app.svelte.ts) writes an ordinary numbered list
    // — "1. [Title](url)" — for the in-progress canvas. That is already a
    // list and already linked; treating it as a citation block would rewrite
    // a view that was never broken.
    const progress = '# Investigación en curso\n\n## Fuentes\n\n1. [Un título](https://e.com/a)\n2. [Otro](https://e.com/b)\n';
    expect(splitReportSources(progress)).toBeNull();
  });

  it('uses the LAST sources heading, not a passing mention', () => {
    const md = '## Fuentes\n\nHablo de ellas.\n\n## Fuentes\n- [1] T — https://e.com/x\n';
    expect(splitReportSources(md)!.sources).toHaveLength(1);
  });

  it('drops a duplicated number rather than emitting it twice', () => {
    const md = 'x\n\n## Fuentes\n- [1] A — https://a.com\n- [1] B — https://b.com\n';
    expect(splitReportSources(md)!.sources).toHaveLength(1);
  });
});

describe('faviconFor', () => {
  it('asks the cited site itself, never a favicon service', () => {
    expect(faviconFor('https://arxiv.org/abs/1706.03762')).toBe('https://arxiv.org/favicon.ico');
  });

  it('refuses anything that is not http(s)', () => {
    expect(faviconFor('file:///etc/passwd')).toBeNull();
    expect(faviconFor('javascript:alert(1)')).toBeNull();
    expect(faviconFor('not a url')).toBeNull();
  });

  it('strips www from the displayed host but not from the request', () => {
    expect(hostFor('https://www.nature.com/articles/y')).toBe('nature.com');
    expect(faviconFor('https://www.nature.com/articles/y')).toBe('https://www.nature.com/favicon.ico');
  });
});

describe('linkifyCitations', () => {
  const sources = [{ n: 1, text: 'Un título', url: 'https://e.com/a' }];

  it('turns a marker into a superscript link', () => {
    const html = linkifyCitations('<p>Claim [1].</p>', sources, escHtml);
    expect(html).toContain('<sup class="cite"><a href="https://e.com/a"');
    expect(html).toContain('>1</a></sup>');
  });

  it('leaves a number with no source alone', () => {
    expect(linkifyCitations('<p>arr[0] y [9]</p>', sources, escHtml)).toBe('<p>arr[0] y [9]</p>');
  });

  it('never rewrites inside code', () => {
    const html = linkifyCitations('<pre><code>arr[1]</code></pre>', sources, escHtml);
    expect(html).toBe('<pre><code>arr[1]</code></pre>');
  });

  it('never rewrites inside an existing link or an attribute', () => {
    const html = linkifyCitations('<a href="/x?q=[1]">texto [1]</a>', sources, escHtml);
    expect(html).toBe('<a href="/x?q=[1]">texto [1]</a>');
  });

  it('escapes the title it puts in the hover text', () => {
    const nasty = [{ n: 1, text: 'a" onmouseover="alert(1)', url: 'https://e.com/a' }];
    const html = linkifyCitations('<p>[1]</p>', nasty, escHtml);
    expect(html).not.toContain('onmouseover="alert');
    expect(html).toContain('&quot;');
  });
});

describe('renderMarkdown on a report', () => {
  it('links the markers and renders the sources with favicons', () => {
    const html = renderMarkdown(REPORT);
    expect(html).toContain('<sup class="cite"><a href="https://dl.acm.org/doi/10.1145/x"');
    expect(html).toContain('id="fuente-1"');
    expect(html).toContain('src="https://dl.acm.org/favicon.ico"');
    expect(html).toContain('>dl.acm.org<');
    // The sources list is a list, not the paragraph brick it used to be.
    expect(html).toContain('<ul class="report-sources">');
  });

  it('gives headings ids so citations and the index have anchors', () => {
    const html = renderMarkdown('## Evolución de Transformers\n\ntexto\n');
    expect(html).toContain('<h2 id="evolucion-de-transformers">');
  });

  it('leaves a plain message completely alone', () => {
    const plain = renderMarkdown('Mira el paso [1] y el [2].');
    expect(plain).not.toContain('<sup');
    expect(plain).toContain('[1]');
  });
});
