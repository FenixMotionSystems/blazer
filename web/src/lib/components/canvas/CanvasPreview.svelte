<script lang="ts">
  import type { CanvasType } from '$lib/types';

  let {
    content,
    type,
    language,
    isStreaming = false,
  }: {
    content: string;
    type: CanvasType;
    language?: string;
    isStreaming?: boolean;
  } = $props();

  let iframeEl = $state<HTMLIFrameElement | null>(null);
  let error = $state<string | null>(null);

  // Debounced srcdoc update
  let _timer: ReturnType<typeof setTimeout> | null = null;
  let _htmlContent = $state('');

  $effect(() => {
    const c = content;
    const t = type;
    if (_timer) clearTimeout(_timer);
    _timer = setTimeout(() => {
      if (t === 'html') {
        _htmlContent = c;
      } else if (t === 'markdown') {
        _htmlContent = buildMarkdownHtml(c);
      } else {
        _htmlContent = buildCodeHtml(c, language);
      }
      updateIframe();
      error = null;
    }, 200);
  });

  function updateIframe() {
    if (!iframeEl) return;
    try {
      const doc = iframeEl.contentDocument;
      if (doc) {
        doc.open();
        doc.write(_htmlContent);
        doc.close();
      }
    } catch {
      // Fallback to srcdoc if direct write fails
      iframeEl.srcdoc = _htmlContent;
    }
  }

  function buildMarkdownHtml(md: string): string {
    const escaped = escapeHtml(md);
    const html = escaped
      .replace(/^### (.+)$/gm, '<h3>$1</h3>')
      .replace(/^## (.+)$/gm, '<h2>$1</h2>')
      .replace(/^# (.+)$/gm, '<h1>$1</h1>')
      .replace(/\*\*(.+?)\*\*/g, '<strong>$1</strong>')
      .replace(/\*(.+?)\*/g, '<em>$1</em>')
      .replace(/`([^`]+)`/g, '<code>$1</code>')
      .replace(/^- (.+)$/gm, '<li>$1</li>')
      .replace(/\n{2,}/g, '</p><p>')
      .replace(/\n/g, '<br>');
    return `<!DOCTYPE html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>body{margin:0;background:#e7e5e4;color:#292524;font-family:Inter,ui-sans-serif,system-ui,sans-serif}.page{box-sizing:border-box;width:min(820px,calc(100vw - 32px));min-height:calc(100vh - 32px);margin:16px auto;padding:48px 56px;background:#fff;border:1px solid #d6d3d1;box-shadow:0 18px 45px rgba(41,37,36,.16);line-height:1.68}h1,h2,h3{color:#111827;margin:1.3em 0 .45em;line-height:1.15}h1{font-size:34px}h2{font-size:24px}h3{font-size:18px}code{background:#f1f5f9;color:#0f172a;padding:2px 5px;border-radius:4px;font-size:.92em}pre{background:#0f172a;color:#e2e8f0;padding:16px;border-radius:6px;overflow:auto}li{margin:4px 0}a{color:#2563eb}@media(max-width:640px){.page{width:100%;min-height:100vh;margin:0;border:0;padding:28px}}</style></head><body><main class="page"><p>${html}</p></main></body></html>`;
  }

  function buildCodeHtml(code: string, lang?: string): string {
    const escaped = escapeHtml(code);
    return `<!DOCTYPE html><html><head><meta charset="utf-8"><style>body{font-family:'JetBrains Mono',ui-monospace,monospace;color:#d4d4d8;background:#111827;padding:24px;margin:0;font-size:14px;line-height:1.6;white-space:pre-wrap;word-break:break-word}.lang{color:#67e8f9;font-size:12px;margin-bottom:12px;text-transform:uppercase;letter-spacing:.08em}</style></head><body>${lang ? `<div class="lang">${escapeHtml(lang)}</div>` : ''}${escaped}</body></html>`;
  }

  function escapeHtml(value: string): string {
    return value
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#039;');
  }

  function onIframeLoad() {
    // If we have content, inject it now that iframe is ready
    if (_htmlContent) updateIframe();
    try {
      const doc = iframeEl?.contentDocument;
      if (doc?.body?.textContent?.includes('Se ha producido un error')) {
        error = 'Render error';
      }
    } catch {
      // Cross-origin — ignore
    }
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
      <div class="empty-title">Canvas</div>
      <div class="empty-sub">El contenido renderizable aparecerá aquí</div>
      <div class="empty-hint">
        <span class="pulse-dot"></span>
        {isStreaming ? 'El agente está preparando el lienzo...' : 'Esperando contenido del modelo...'}
      </div>
    </div>
  {:else}
    <iframe
      bind:this={iframeEl}
      class="canvas-iframe"
      sandbox="allow-scripts allow-same-origin"
      title="Canvas Preview"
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

  .work-orbit span:nth-child(2) { animation-delay: -0.6s; background: #a78bfa; }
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
