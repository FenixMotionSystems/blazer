<script lang="ts">
  import type { CanvasState, CanvasSnapshot } from '$lib/types';
  import { activeCanvas } from '$lib/types';
  import { downloadBaseName } from '$lib/downloadName';
  import { exportMenuFor, requestDocx, type ExportFormat } from '$lib/canvasExport';
  import { conn, effectiveServerUrl, serverAuthHeaders } from '$lib/stores/connection.svelte';
  import CanvasHeader from './CanvasHeader.svelte';
  import CanvasEditor from './CanvasEditor.svelte';
  import CanvasPreview from './CanvasPreview.svelte';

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

  let previewRef = $state<CanvasPreview | null>(null);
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
      try {
        await navigator.clipboard.writeText(current.content);
        flash('copied');
      } catch (e) {
        flash('failed', (e as Error).message);
      }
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
  />
  <div class="canvas-body">
    {#if canvas.viewMode === 'preview'}
      <CanvasPreview bind:this={previewRef} content={current?.content ?? ''} type={current?.type ?? 'html'} language={current?.language} {isStreaming} />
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
      -22px 0 52px rgba(155, 135, 255, 0.07);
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

</style>
