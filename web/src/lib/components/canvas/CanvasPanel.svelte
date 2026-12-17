<script lang="ts">
  import type { CanvasState, CanvasSnapshot } from '$lib/types';
  import { activeCanvas } from '$lib/types';
  import { downloadBaseName } from '$lib/downloadName';
  import { copyFor } from '$lib/i18n';
  import { copyText } from '$lib/clipboard';
  import { app } from '$lib/stores/app.svelte';
  import { exportMenuFor, requestDocx, type ExportFormat } from '$lib/canvasExport';
  import { tableOfContents } from '$lib/tableOfContents';
  import { conn, effectiveServerUrl, serverAuthHeaders } from '$lib/stores/connection.svelte';
  import CanvasHeader from './CanvasHeader.svelte';
  import CanvasEditor from './CanvasEditor.svelte';
  import CanvasPreview from './CanvasPreview.svelte';
  import ResearchPanel from '$lib/components/research/ResearchPanel.svelte';

  let { canvas, isStreaming = false, onToggleView, onClose, onSelectCanvas, onCanvasEdited }: {
    canvas: CanvasState;
    isStreaming?: boolean;
    onToggleView: () => void;
    onClose: () => void;
    onSelectCanvas: (id: string) => void;
    onCanvasEdited: (canvas: CanvasSnapshot, diff: string) => void;
  } = $props();

  const current: CanvasSnapshot | null = $derived(activeCanvas(canvas));

  function extensionFor(snapshot: CanvasSnapshot): string {
    const language = snapshot.language?.toLowerCase();
    if (snapshot.type === 'markdown') return 'md';
    if (snapshot.type === 'html' || snapshot.type === 'slides') return 'html';
    if (language?.includes('typescript')) return 'ts';
    if (language?.includes('javascript')) return 'js';
    if (language?.includes('python')) return 'py';
    if (language?.includes('css')) return 'css';
    if (language?.includes('json')) return 'json';
    return language?.replace(/[^a-z0-9]/g, '') || 'txt';
  }

  function mimeFor(snapshot: CanvasSnapshot): string {
    if (snapshot.type === 'markdown') return 'text/markdown;charset=utf-8';
    if (snapshot.type === 'html' || snapshot.type === 'slides') return 'text/html;charset=utf-8';
    if (snapshot.language?.toLowerCase().includes('json')) return 'application/json;charset=utf-8';
    return 'text/plain;charset=utf-8';
  }

  // Both preview components expose printPreview/scrollToSection: the PDF
  // export and the section index keep working on the report when the
  // document is a research run with its four views.
  let previewRef = $state<CanvasPreview | ResearchPanel | null>(null);
  let activeSection = $state<string | null>(null);

  /** The index is worth its width only for a document with real structure and
   *  only in the immersive view, where there is room for it beside the sheet.
   *  Docked, the panel is already narrow enough that the chat is squeezed. */
  const toc = $derived(
    canvas.expanded && current?.type === 'markdown' && canvas.viewMode === 'preview'
      ? tableOfContents(current.content ?? '')
      : []
  );
  const showToc = $derived(toc.length >= 3);

  function goToSection(id: string) {
    activeSection = id;
    previewRef?.scrollToSection(id);
  }

  /** The frame is the untrusted side, so a reported id is only honoured when
   *  the index this side built already contains it. */
  function noteSection(id: string) {
    if (toc.some((entry) => entry.id === id)) activeSection = id;
  }
  let exportState = $state<'idle' | 'working' | 'copied' | 'failed'>('idle');
  let exportError = $state<string | null>(null);

  const exportMenu = $derived(
    exportMenuFor({
      type: current?.type,
      viewMode: canvas.viewMode === 'code' ? 'code' : 'preview',
      docxAvailable: conn.caps?.docxExport === true,
    })
  );

  function saveBlob(blob: Blob, filename: string) {
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = filename;
    a.click();
    URL.revokeObjectURL(url);
  }

  function downloadSource() {
    if (!current) return;
    saveBlob(
      new Blob([current.content], { type: mimeFor(current) }),
      `${downloadBaseName(current.title)}.${extensionFor(current)}`
    );
  }

  /** Flash a transient state on the button and always return to idle, so a
   *  failure cannot leave the menu stuck saying "Preparando…". */
  function flash(next: 'copied' | 'failed', message?: string) {
    exportState = next;
    exportError = message ?? null;
    setTimeout(() => {
      exportState = 'idle';
      exportError = null;
    }, next === 'failed' ? 4000 : 1500);
  }

  async function runExport(format: ExportFormat) {
    if (!current) return;
    if (format === 'markdown') {
      downloadSource();
      return;
    }
    if (format === 'pdf') {
      previewRef?.printPreview();
      return;
    }
    if (format === 'copy') {
      if (await copyText(current.content)) flash('copied');
      else flash('failed', copyFor(app.locale).copyFailed);
      return;
    }
    // Word — the only format that needs the server.
    exportState = 'working';
    try {
      const blob = await requestDocx(
        current.content,
        current.title,
        effectiveServerUrl(),
        fetch,
        serverAuthHeaders()
      );
      saveBlob(blob, `${downloadBaseName(current.title, 'informe')}.docx`);
      exportState = 'idle';
    } catch (e) {
      flash('failed', (e as Error).message);
    }
  }
</script>

<div class="canvas-panel">
  <CanvasHeader
    {canvas}
    {onToggleView}
    {onClose}
    {onSelectCanvas}
    onDownload={downloadSource}
    {exportMenu}
    {exportState}
    {exportError}
    onExport={runExport}
    expanded={canvas.expanded === true}
    onToggleExpand={() => (canvas.expanded = !canvas.expanded)}
  />
  <div class="canvas-body" class:with-toc={showToc}>
    {#if showToc}
      <nav class="canvas-toc" aria-label="Tabla de contenidos">
        <div class="toc-label">Tabla de contenidos</div>
        <ul>
          {#each toc as entry (entry.id)}
            <li>
              <button
                class="toc-entry"
                class:lvl1={entry.level === 1}
                class:lvl3={entry.level === 3}
                class:active={activeSection === entry.id}
                onclick={() => goToSection(entry.id)}
              >{entry.text}</button>
            </li>
          {/each}
        </ul>
      </nav>
    {/if}
    {#if canvas.viewMode === 'preview'}
      {#if current?.research}
        <!-- A research document opens its four views (plan · reasoning ·
             sources · report) instead of a single markdown stream. -->
        <ResearchPanel
          bind:this={previewRef}
          snapshot={current}
          {isStreaming}
          onSectionChange={noteSection}
        />
      {:else}
        <CanvasPreview
          bind:this={previewRef}
          content={current?.content ?? ''}
          type={current?.type ?? 'html'}
          language={current?.language}
          {isStreaming}
          onSectionChange={noteSection}
        />
      {/if}
    {:else}
      <CanvasEditor snapshot={current} {isStreaming} onEdited={onCanvasEdited} />
    {/if}
  </div>
</div>

<style>
  .canvas-panel {
    display: flex;
    flex-direction: column;
    height: 100%;
    background: color-mix(in srgb, var(--bg, #0f0f1a) 86%, var(--surface, #1e1e2e) 14%);
    border: 1px solid color-mix(in srgb, var(--border, #2a2a3e) 70%, var(--accent, #9b87ff) 30%);
    border-radius: 14px;
    box-shadow:
      0 26px 80px rgba(0, 0, 0, 0.46),
      0 0 0 1px rgba(255, 255, 255, 0.025) inset,
      -22px 0 52px color-mix(in srgb, var(--accent) 7%, transparent);
    /* overflow: visible so the canvas selector dropdown can escape the panel boundary */
    overflow: visible;
    backdrop-filter: blur(14px);
    position: relative;
  }

  .canvas-body {
    flex: 1;
    min-height: 0;
    overflow: hidden;
    border-radius: 0 0 14px 14px;
  }
  /* The index sits BESIDE the sheet rather than over it. ChatGPT overlays a
     panel on hover because its reading column is centred in the viewport with
     room to spare; here the sheet is already the width of the panel, and an
     overlay would cover the text the reader is using it to find. */
  .canvas-body.with-toc {
    display: flex;
    align-items: stretch;
  }
  .canvas-toc {
    flex: 0 0 clamp(180px, 15vw, 260px);
    overflow-y: auto;
    padding: 18px 10px 18px 16px;
    border-right: 1px solid var(--border);
    background: color-mix(in srgb, var(--surface) 60%, transparent);
  }
  .canvas-toc ul { list-style: none; margin: 0; padding: 0; }
  .canvas-toc li { margin: 0; }
  .toc-label {
    font-size: 10px;
    letter-spacing: 0.08em;
    text-transform: uppercase;
    color: var(--text-3);
    margin-bottom: 10px;
  }
  .toc-entry {
    display: block;
    width: 100%;
    text-align: left;
    border: none;
    background: transparent;
    font-family: inherit;
    font-size: 12.5px;
    line-height: 1.4;
    color: var(--text-2);
    padding: 5px 8px 5px 10px;
    border-left: 2px solid transparent;
    border-radius: 0 5px 5px 0;
    cursor: pointer;
  }
  .toc-entry.lvl1 { font-weight: 600; color: var(--text); }
  .toc-entry.lvl3 { padding-left: 22px; font-size: 11.5px; color: var(--text-3); }
  .toc-entry:hover { background: var(--surface-2); color: var(--text); }
  .toc-entry.active { border-left-color: var(--accent); color: var(--accent); }

  .canvas-body.with-toc :global(.canvas-preview) { flex: 1; min-width: 0; }

  @media (max-width: 900px) {
    /* Below this the sheet itself needs the whole width. */
    .canvas-toc { display: none; }
  }

</style>
