<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { onMount } from 'svelte';
  import type { CanvasType } from '$lib/types';
  import { renderMarkdown } from '$lib/markdown';
  import {
    CANVAS_PRINT_MESSAGE,
    CANVAS_SCROLL_MESSAGE,
    parseCanvasSectionReport,
    injectErrorReporter,
    parseCanvasErrorReport,
  } from '$lib/canvasErrorReporter';
  const copy = $derived(copyFor(app.locale));

  let {
    content,
    type,
    language,
    isStreaming = false,
    onSectionChange,
  }: {
    content: string;
    type: CanvasType;
    language?: string;
    isStreaming?: boolean;
    /** Fired as the reader scrolls past a heading, so the section index can
     *  show where they are rather than where they last clicked. */
    onSectionChange?: (id: string) => void;
  } = $props();

  let iframeEl = $state<HTMLIFrameElement | null>(null);
  let error = $state<string | null>(null);

  // Debounced srcdoc update
  let _timer: ReturnType<typeof setTimeout> | null = null;
  let _htmlContent = $state('');

  $effect(() => {
    const c = content;
    const t = type;
    // Read the theme here, inside the effect, so toggling light/dark re-renders
    // the frame. The frame is sandboxed without allow-same-origin: the parent's
    // CSS variables never reach it, so the palette has to be baked into the
    // srcdoc string on every theme change.
    const theme = app.theme === 'light' ? 'light' : 'dark';
    if (_timer) clearTimeout(_timer);
    _timer = setTimeout(() => {
      if (t === 'html') {
        _htmlContent = c;
      } else if (t === 'markdown') {
        _htmlContent = buildMarkdownHtml(c, theme);
      } else {
        _htmlContent = buildCodeHtml(c, language, theme);
      }
      updateIframe();
      error = null;
    }, 200);
  });

  /** Ask the frame to print itself — the PDF export path.
   *
   *  The parent cannot reach into a null-origin frame, so it posts and the
   *  injected bridge calls `print()` there (see canvasErrorReporter.ts). The
   *  panel above calls this through `bind:this`. */
  export function printPreview(): void {
    iframeEl?.contentWindow?.postMessage({ type: CANVAS_PRINT_MESSAGE }, '*');
  }

  /** Scroll the frame to a section anchor — the index's click target. */
  export function scrollToSection(id: string): void {
    iframeEl?.contentWindow?.postMessage({ type: CANVAS_SCROLL_MESSAGE, id }, '*');
  }

  function updateIframe() {
    if (!iframeEl) return;
    // The frame is sandboxed WITHOUT allow-same-origin, so the parent can't write
    // into its document. Render via srcdoc: the LLM-generated HTML then runs in an
    // isolated null origin and cannot reach this page (no session/JWT theft even if
    // a prompt-injection slips malicious script into the canvas). Guard the
    // same-value set so the onload→update path doesn't trigger a reload loop.
    // The preamble rides along: an in-memory storage shim so a script that saves
    // a high score doesn't die on line one, and the error reporter so a script
    // that still throws says so instead of leaving a dead panel and a trip to
    // DevTools. See canvasErrorReporter.ts.
    const withReporter = injectErrorReporter(_htmlContent);
    if (iframeEl.srcdoc !== withReporter) {
      iframeEl.srcdoc = withReporter;
    }
  }

  // The preview sheet follows Blazer's theme. It used to be a hardcoded white
  // page on a warm grey mat, which meant a dark UI opened a floodlight in the
  // middle of the screen. Both palettes are declared here in full rather than
  // one overriding the other: the frame gets a single flat stylesheet, so
  // there is no cascade to lean on.
  type PreviewTheme = 'light' | 'dark';

  const PREVIEW_PALETTES: Record<PreviewTheme, Record<string, string>> = {
    dark: {
      mat: '#0c0c0f',
      page: '#141418',
      pageBorder: '#26262f',
      shadow: '0 18px 45px rgba(0,0,0,.5)',
      text: '#e4e4ed',
      heading: '#f2f2f8',
      muted: '#9898ac',
      rule: '#2a2a33',
      codeBg: '#222229',
      codeText: '#d7d7e6',
      preBg: '#1c1c22',
      preText: '#e4e4ed',
      preBar: '#222229',
      preBarText: '#9898ac',
      preBorder: '#2a2a33',
      thBg: '#1c1c22',
      thText: '#c8c8d8',
      zebra: '#17171c',
      link: '#8ab4ff',
      quoteRule: 'var(--accent)',
      cite: '#a99bff',
      citeBg: 'color-mix(in srgb, var(--accent) 16%, transparent)',
      chip: '#8a8a9e',
    },
    light: {
      mat: '#f4f5fa',
      page: '#ffffff',
      pageBorder: '#e2e3ee',
      shadow: '0 18px 45px rgba(41,37,36,.16)',
      text: '#292524',
      heading: '#111827',
      muted: '#78716c',
      rule: '#d6d3d1',
      codeBg: '#f1f5f9',
      codeText: '#0f172a',
      preBg: '#0f172a',
      preText: '#e2e8f0',
      preBar: '#1e293b',
      preBarText: '#94a3b8',
      preBorder: '#334155',
      thBg: '#f5f5f4',
      thText: '#44403c',
      zebra: '#fafaf9',
      link: '#2563eb',
      quoteRule: 'var(--accent)',
      cite: '#5b46d6',
      citeBg: 'color-mix(in srgb, var(--accent) 12%, transparent)',
      chip: '#78716c',
    },
  };

  // The frame is its own document: the page's CSS variables do not reach it,
  // so the accent the person chose is read here and declared inside it.
  function frameAccentRule(): string {
    const accent =
      typeof document === 'undefined'
        ? ''
        : getComputedStyle(document.documentElement).getPropertyValue('--accent').trim();
    return `:root{--accent:${accent || '#9b87ff'}}`;
  }

  function buildMarkdownHtml(md: string, theme: PreviewTheme = 'dark'): string {
    const body = renderMarkdown(md);
    const c = PREVIEW_PALETTES[theme];
    return `<!DOCTYPE html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>
${frameAccentRule()}
body{margin:0;background:${c.mat};color:${c.text};font-family:Inter,ui-sans-serif,system-ui,sans-serif}
.page{box-sizing:border-box;width:min(820px,calc(100vw - 32px));min-height:calc(100vh - 32px);margin:16px auto;padding:48px 56px;background:${c.page};border:1px solid ${c.pageBorder};box-shadow:${c.shadow};line-height:1.68}
h1,h2,h3{color:${c.heading};margin:1.3em 0 .45em;line-height:1.15}
h1{font-size:34px}h2{font-size:24px}h3{font-size:18px}
/* inline code */
code{background:${c.codeBg};color:${c.codeText};padding:2px 5px;border-radius:4px;font-size:.92em;font-family:ui-monospace,monospace}
pre code{background:transparent;color:${c.preText};padding:0;border-radius:0;font-size:1em}
/* fenced code blocks */
.pre-lang{background:${c.preBar};color:${c.preBarText};padding:4px 12px;border-radius:6px 6px 0 0;font-size:11px;font-family:ui-monospace,monospace;text-transform:uppercase;font-weight:600;letter-spacing:.05em;display:flex;align-items:center;justify-content:space-between;border:1px solid ${c.preBorder};border-bottom:none}
.code-copy{display:inline-flex;align-items:center;gap:5px;background:transparent;border:1px solid ${c.preBorder};border-radius:4px;padding:2px 8px;color:${c.preBarText};font-family:ui-monospace,monospace;font-size:10px;cursor:pointer}
pre{background:${c.preBg};color:${c.preText};padding:16px;border-radius:0 0 6px 6px;overflow:auto;margin:0 0 8px;border:1px solid ${c.preBorder};border-top:none;font-family:ui-monospace,monospace;font-size:13px;line-height:1.6}
/* tables */
.table-wrap{overflow-x:auto;margin:8px 0;border-radius:6px;border:1px solid ${c.rule}}
table{width:100%;border-collapse:collapse;font-size:14px}
th,td{padding:8px 12px;border:1px solid ${c.rule};text-align:left}
th{background:${c.thBg};font-weight:600;color:${c.thText}}
tr:nth-child(even){background:${c.zebra}}
/* blockquotes */
blockquote{border-left:3px solid ${c.quoteRule};padding-left:12px;margin:6px 0;color:${c.muted};font-style:italic}
/* hr */
.md-hr{border:none;border-top:1px solid ${c.rule};margin:16px 0}
/* links */
a{color:${c.link};text-decoration:none}
a:hover{text-decoration:underline}
/* lists */
ul,ol{padding-left:24px;margin:4px 0}
li{margin:4px 0;line-height:1.6}
/* citations */
sup.cite{line-height:0;font-size:.7em;margin-left:1px}
sup.cite a{color:${c.cite};background:${c.citeBg};text-decoration:none;padding:1px 3px;border-radius:3px}
sup.cite a:hover{background:${c.cite};color:${c.page}}
/* the source list a report ends with — flex, so a favicon that fails to load
   and removes itself does not leave a hole where it would have been */
ul.report-sources{list-style:none;padding-left:0;margin:10px 0;display:flex;flex-direction:column;gap:8px}
li.report-source{display:flex;flex-wrap:wrap;align-items:baseline;gap:2px 7px;margin:0}
li.report-source .src-n{color:${c.chip};font-size:.85em;min-width:1.6em;text-align:right;font-variant-numeric:tabular-nums}
li.report-source .src-favicon{width:15px;height:15px;border-radius:3px;align-self:center}
li.report-source .src-text{flex:1 1 14ch;min-width:0}
li.report-source .src-url{flex:1 0 100%;margin-left:calc(1.6em + 7px);color:${c.chip};font-size:.85em;text-decoration:none;overflow-wrap:anywhere}
li.report-source .src-url:hover{color:${c.link};text-decoration:underline}
@media(max-width:640px){.page{width:100%;min-height:100vh;margin:0;border:0;padding:28px}}
/* Print — this is what "Exportar a PDF" produces.
   Browsers drop background colours when printing but keep text colour, so the
   dark palette would send #e4e4ed text onto white paper: a blank-looking page.
   Print always goes to ink on paper, whatever the screen is showing. */
@media print{
  body{background:#fff;color:#111}
  .page{width:auto;min-height:0;margin:0;padding:0;border:0;box-shadow:none;background:#fff}
  h1,h2,h3{color:#000}
  h1,h2,h3,table,pre,blockquote{break-inside:avoid;page-break-inside:avoid}
  h1,h2,h3{break-after:avoid;page-break-after:avoid}
  a{color:#1a0dab}
  code{background:#f1f5f9;color:#0f172a}
  pre,pre code{background:#f8fafc;color:#0f172a}
  pre{border-color:#cbd5e1}
  .pre-lang{background:#e2e8f0;color:#475569;border-color:#cbd5e1}
  .code-copy{display:none}
  sup.cite a{background:none;color:#1a0dab}
  li.report-source .src-n,li.report-source .src-url{color:#475569}
  .table-wrap{border-color:#94a3b8;overflow:visible}
  th{background:#f1f5f9;color:#111}
  th,td{border-color:#94a3b8}
  tr:nth-child(even){background:#fff}
  blockquote{color:#334155}
  .md-hr{border-top-color:#cbd5e1}
}
</style></head><body><main class="page">${body}</main></body></html>`;
  }

  function buildCodeHtml(code: string, lang?: string, theme: PreviewTheme = 'dark'): string {
    const escaped = escapeHtml(code);
    const c = PREVIEW_PALETTES[theme];
    return `<!DOCTYPE html><html><head><meta charset="utf-8"><style>body{font-family:'JetBrains Mono',ui-monospace,monospace;color:${c.preText};background:${c.preBg};padding:24px;margin:0;font-size:14px;line-height:1.6;white-space:pre-wrap;word-break:break-word}.lang{color:${c.link};font-size:12px;margin-bottom:12px;text-transform:uppercase;letter-spacing:.08em}</style></head><body>${lang ? `<div class="lang">${escapeHtml(lang)}</div>` : ''}${escaped}</body></html>`;
  }

  function escapeHtml(value: string): string {
    return value
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#039;');
  }

  // The frame is a null origin, so the parent cannot read into it: anything it
  // wants understood, it has to post. Treated strictly as text — this is the
  // thing being contained.
  onMount(() => {
    const onMessage = (event: MessageEvent) => {
      if (iframeEl && event.source !== iframeEl.contentWindow) return;
      const reported = parseCanvasErrorReport(event.data);
      if (reported) {
        error = reported;
        return;
      }
      const section = parseCanvasSectionReport(event.data);
      if (section) onSectionChange?.(section);
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  });

  function onIframeLoad() {
    // If we have content, inject it now that iframe is ready
    if (_htmlContent) updateIframe();
    // What used to live here: a read of `iframeEl.contentDocument` looking for
    // the phrase "Se ha producido un error". It could never fire — the frame is
    // sandboxed without `allow-same-origin`, so its document is unreachable
    // from here and the surrounding catch swallowed the attempt in silence. It
    // also only recognised the message in one language. The listener above is
    // not a backup for it; it is the only path, and it works because the
    // injected reporter posts to us instead of us reading into the frame.
  }
</script>

<div class="canvas-preview">
  {#if !content}
    <div class="empty-state">
      <div class="work-orbit">
        <span></span>
        <span></span>
        <span></span>
      </div>
      <div class="empty-title">{copy.canvasEmptyTitle}</div>
      <div class="empty-sub">{copy.canvasEmptySub}</div>
      <div class="empty-hint">
        <span class="pulse-dot"></span>
        {isStreaming ? copy.canvasPreparing : copy.canvasWaitingModel}
      </div>
    </div>
  {:else}
    <!-- allow-popups: every link in the preview (a report's citations, its
         sources) opens with target="_blank", and without it the browser
         dropped the click in silence. -to-escape-sandbox so the cited page
         opens as a normal page. Neither grants allow-same-origin: the frame
         still cannot reach this page, and the links carry noopener. -->
    <iframe
      bind:this={iframeEl}
      class="canvas-iframe"
      sandbox="allow-scripts allow-modals allow-popups allow-popups-to-escape-sandbox"
      title={copy.canvasPreviewFrame}
      onload={onIframeLoad}
    ></iframe>
    {#if error}
      <div class="error-overlay">
        <span>{error}</span>
      </div>
    {/if}
    {#if isStreaming}
      <div class="working-overlay" aria-live="polite">
        <div class="scanline"></div>
        <div class="working-chip">
          <span></span>
          Render actualizándose
        </div>
      </div>
    {/if}
  {/if}
</div>

<style>
  .canvas-preview {
    width: 100%;
    height: 100%;
    position: relative;
    background: var(--bg, #0f0f1a);
    border-radius: 0 0 var(--r, 10px) 0;
    overflow: hidden;
  }

  .canvas-iframe {
    width: 100%;
    height: 100%;
    border: none;
    background: #1a1a2e;
  }

  .empty-state {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    height: 100%;
    gap: 8px;
    color: var(--text-3, #666);
  }

  .work-orbit {
    position: relative;
    width: 54px;
    height: 54px;
    border-radius: 50%;
    border: 1px solid rgba(125, 211, 252, 0.24);
  }

  .work-orbit span {
    position: absolute;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: #38bdf8;
    animation: orbit 1.8s linear infinite;
    top: 25px;
    left: 25px;
    transform-origin: 2px -20px;
  }

  .work-orbit span:nth-child(2) { animation-delay: -0.6s; background: var(--accent-light); }
  .work-orbit span:nth-child(3) { animation-delay: -1.2s; background: #34d399; }

  @keyframes orbit {
    to { transform: rotate(360deg); }
  }

  .empty-title {
    font-size: 16px;
    font-weight: 600;
    color: var(--text-2, #999);
  }

  .empty-sub {
    font-size: 13px;
  }

  .empty-hint {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    margin-top: 8px;
    color: var(--accent, #9b87ff);
    opacity: 0.7;
  }

  .pulse-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--accent, #9b87ff);
    animation: pulse 1.5s ease-in-out infinite;
  }

  @keyframes pulse {
    0%, 100% { opacity: 0.4; transform: scale(0.8); }
    50% { opacity: 1; transform: scale(1.2); }
  }

  .error-overlay {
    position: absolute;
    bottom: 12px;
    left: 12px;
    right: 12px;
    background: rgba(248, 113, 113, 0.15);
    border: 1px solid rgba(248, 113, 113, 0.3);
    color: var(--red, #f87171);
    padding: 8px 12px;
    border-radius: var(--r-sm, 7px);
    font-size: 12px;
    backdrop-filter: blur(8px);
  }

  .working-overlay {
    pointer-events: none;
    position: absolute;
    inset: 0;
  }

  .scanline {
    position: absolute;
    left: 0;
    right: 0;
    height: 42px;
    background: linear-gradient(to bottom, transparent, rgba(125, 211, 252, 0.12), transparent);
    animation: scan 2.4s ease-in-out infinite;
  }

  @keyframes scan {
    0% { top: -48px; opacity: 0; }
    18% { opacity: 1; }
    82% { opacity: 1; }
    100% { top: 100%; opacity: 0; }
  }

  .working-chip {
    position: absolute;
    right: 14px;
    top: 14px;
    display: inline-flex;
    align-items: center;
    gap: 7px;
    padding: 7px 10px;
    border: 1px solid rgba(125, 211, 252, 0.25);
    border-radius: 7px;
    background: rgba(15, 23, 42, 0.72);
    color: #cffafe;
    font-size: 12px;
    backdrop-filter: blur(8px);
  }

  .working-chip span {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: #22d3ee;
    animation: pulse 1.2s ease-in-out infinite;
  }
</style>
