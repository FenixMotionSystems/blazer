<script lang="ts">
  import type { CanvasState } from '$lib/types';
  import { activeCanvas } from '$lib/types';
  import { app } from '$lib/stores/app.svelte';

  let { canvas, onToggleView, onClose, onSelectCanvas, onDownload }: {
    canvas: CanvasState;
    onToggleView: () => void;
    onClose: () => void;
    onSelectCanvas: (id: string) => void;
    onDownload: () => void;
  } = $props();

  const current = $derived(activeCanvas(canvas));
  let menuOpen = $state(false);
  const languageLabel = $derived((current?.language || current?.type || 'html').toUpperCase());
</script>

<div class="canvas-header">
  <div class="ch-left">
    <div class="ch-icon">
      <svg viewBox="0 0 16 16" fill="currentColor">
        <rect x="2" y="2" width="5" height="5" rx="1" />
        <rect x="9" y="2" width="5" height="5" rx="1" />
        <rect x="2" y="9" width="5" height="5" rx="1" />
        <rect x="9" y="9" width="5" height="5" rx="1" />
      </svg>
    </div>
    <span class="ch-brand">Canvas</span>
    <span class="ch-type">{languageLabel}</span>
    <span class="ch-title">{current?.title || 'Sin título'}</span>

    {#if canvas.canvases.length > 1}
      <div class="ch-selector">
        <button class="ch-sel-btn" onclick={() => menuOpen = !menuOpen}>
          {canvas.canvases.length} canvases
          <svg viewBox="0 0 16 16" fill="currentColor" class="ch-chevron"><path d="M1.646 4.646a.5.5 0 0 1 .708 0L8 10.293l5.646-5.647a.5.5 0 0 1 .708.708l-6 6a.5.5 0 0 1-.708 0l-6-6a.5.5 0 0 1 0-.708z"/></svg>
        </button>
        {#if menuOpen}
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          <div class="ch-dropdown" onclick={() => menuOpen = false}>
            {#each canvas.canvases as c}
              <button
                class="ch-opt"
                class:active={c.id === canvas.activeCanvasId}
                onclick={() => onSelectCanvas(c.id)}
              >
                <span class="ch-opt-type">{c.type}</span>
                <span class="ch-opt-title">{c.title}</span>
              </button>
            {/each}
          </div>
        {/if}
      </div>
    {/if}
  </div>
  <div class="ch-right">
    <button class="ch-tab mobile-chat-toggle" onclick={() => app.mobileCanvasView = 'chat'}>
      Ver Chat
    </button>
    <div class="ch-toggle">
      <button
        class="ch-tab"
        class:active={canvas.viewMode === 'code'}
        onclick={() => canvas.viewMode !== 'code' && onToggleView()}
      >Código</button>
      <button
        class="ch-tab"
        class:active={canvas.viewMode === 'preview'}
        onclick={() => canvas.viewMode !== 'preview' && onToggleView()}
      >Vista previa</button>
    </div>
    <button class="ch-icon-btn" onclick={onDownload} title="Descargar fuente" disabled={!current?.content}>
      <svg viewBox="0 0 16 16" fill="currentColor">
        <path d="M.5 9.9a.5.5 0 0 1 .5.5v2.5a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-2.5a.5.5 0 0 1 1 0v2.5a2 2 0 0 1-2 2H2a2 2 0 0 1-2-2v-2.5a.5.5 0 0 1 .5-.5z"/>
        <path d="M7.646 11.854a.5.5 0 0 0 .708 0l3-3a.5.5 0 0 0-.708-.708L8.5 10.293V1.5a.5.5 0 0 0-1 0v8.793L5.354 8.146a.5.5 0 1 0-.708.708l3 3z"/>
      </svg>
    </button>
    <button class="ch-icon-btn" onclick={onClose} title="Cerrar Canvas">
      <svg viewBox="0 0 16 16" fill="currentColor">
        <path d="M4.646 4.646a.5.5 0 0 1 .708 0L8 7.293l2.646-2.647a.5.5 0 0 1 .708.708L8.707 8l2.647 2.646a.5.5 0 0 1-.708.708L8 8.707l-2.646 2.647a.5.5 0 0 1-.708-.708L7.293 8 4.646 5.354a.5.5 0 0 1 0-.708z"/>
      </svg>
    </button>
  </div>
</div>

<style>
  .canvas-header {
    display: flex; align-items: center; justify-content: space-between;
    padding: 7px 12px; background: color-mix(in srgb, var(--surface, #1e1e2e) 82%, transparent);
    border-bottom: 1px solid color-mix(in srgb, var(--border, #2a2a3e) 55%, transparent);
    min-height: 40px; flex-shrink: 0;
    backdrop-filter: blur(16px);
    border-radius: 14px 14px 0 0;
    position: relative;
    z-index: 10;
  }
  .ch-left { display: flex; align-items: center; gap: 8px; min-width: 0; }
  .ch-icon { width: 18px; height: 18px; color: var(--accent, #9b87ff); flex-shrink: 0; }
  .ch-icon svg { width: 100%; height: 100%; }
  .ch-brand { font-size: 13px; font-weight: 700; color: var(--text, #e0e0e0); white-space: nowrap; }
  .ch-title { font-size: 12px; font-weight: 500; color: var(--text-2, #a1a1aa); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 220px; }
  .ch-type { font-size: 11px; color: var(--text-3, #666); background: color-mix(in srgb, var(--surface-2, #252538) 80%, transparent); padding: 2px 6px; border-radius: var(--r-xs, 5px); letter-spacing: 0; flex-shrink: 0; }

  .ch-selector { position: relative; flex-shrink: 0; }
  .ch-sel-btn {
    display: flex; align-items: center; gap: 4px;
    padding: 3px 8px; border-radius: 5px; background: var(--surface-2);
    border: 1px solid var(--border-2); color: var(--text-2);
    font-size: 11px; cursor: pointer; font-family: inherit;
  }
  .ch-chevron { width: 10px; height: 10px; }
  .ch-dropdown {
    position: absolute; top: 100%; left: 0; margin-top: 4px;
    background: var(--surface, #1e1e2e); border: 1px solid var(--border-2);
    border-radius: var(--r-sm, 7px); padding: 4px; z-index: 9999;
    min-width: 180px; box-shadow: 0 8px 24px rgba(0,0,0,0.4);
  }
  .ch-opt {
    display: flex; align-items: center; gap: 8px;
    width: 100%; padding: 6px 8px; border: none; border-radius: 5px;
    background: transparent; color: var(--text-2); font-size: 12px;
    cursor: pointer; font-family: inherit; text-align: left;
  }
  .ch-opt:hover { background: var(--surface-2); }
  .ch-opt.active { background: rgba(155,135,255,0.12); color: var(--accent); }
  .ch-opt-type { font-size: 10px; color: var(--text-3); text-transform: uppercase; width: 40px; flex-shrink: 0; }
  .ch-opt-title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

  .ch-right { display: flex; align-items: center; gap: 8px; flex-shrink: 0; }
  .ch-toggle { display: flex; background: color-mix(in srgb, var(--surface-2) 78%, transparent); border-radius: var(--r-sm, 7px); padding: 2px; gap: 2px; }
  .ch-tab {
    padding: 4px 10px; border: none; border-radius: 5px; background: transparent;
    color: var(--text-3, #666); font-size: 12px; font-family: inherit; cursor: pointer; transition: all 0.15s; white-space: nowrap;
  }
  .ch-tab.active { background: var(--accent, #9b87ff); color: #fff; }
  .ch-tab:not(.active):hover { color: var(--text-2); background: var(--surface-3); }
  .ch-icon-btn {
    width: 28px; height: 28px; display: flex; align-items: center; justify-content: center;
    border: none; border-radius: var(--r-sm, 7px); background: transparent;
    color: var(--text-3, #666); cursor: pointer; transition: all 0.15s; flex-shrink: 0;
  }
  .ch-icon-btn:hover:not(:disabled) { background: var(--surface-2); color: var(--text); }
  .ch-icon-btn:disabled { opacity: 0.35; cursor: default; }
  .ch-icon-btn svg { width: 14px; height: 14px; }

  .mobile-chat-toggle {
    display: none;
  }
  @media (max-width: 768px) {
    .mobile-chat-toggle {
      display: inline-block;
      background: var(--accent);
      color: #fff;
      border-radius: var(--r-sm, 7px);
      font-weight: 600;
      padding: 5px 10px;
    }
  }
</style>
