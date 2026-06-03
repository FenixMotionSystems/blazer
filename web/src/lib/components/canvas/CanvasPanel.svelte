<script lang="ts">
  import type { CanvasState, CanvasSnapshot } from '$lib/types';
  import { activeCanvas } from '$lib/types';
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

  function downloadSource() {
    if (!current) return;
    const baseName = (current.title || 'canvas')
      .toLowerCase()
      .replace(/[^a-z0-9._-]+/g, '-')
      .replace(/^-+|-+$/g, '') || 'canvas';
    const blob = new Blob([current.content], { type: mimeFor(current) });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `${baseName}.${extensionFor(current)}`;
    a.click();
    URL.revokeObjectURL(url);
  }
</script>

<div class="canvas-panel">
  <CanvasHeader {canvas} {onToggleView} {onClose} {onSelectCanvas} onDownload={downloadSource} />
  <div class="canvas-body">
    {#if canvas.viewMode === 'preview'}
      <CanvasPreview content={current?.content ?? ''} type={current?.type ?? 'html'} language={current?.language} {isStreaming} />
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
