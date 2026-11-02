<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import { codeRunner } from '$lib/codeRunner.svelte';

  // Escape closes the panel but does NOT kill the envs: hot by design.
  function onKey(e: KeyboardEvent) {
    if (e.key === 'Escape' && codeRunner.open) codeRunner.close();
  }

  let transcriptEl = $state<HTMLElement | null>(null);
  let stdinText = $state('');

  // Follow the transcript as lines arrive.
  $effect(() => {
    void codeRunner.lines.length;
    if (transcriptEl) transcriptEl.scrollTop = transcriptEl.scrollHeight;
  });

  function onOverlay(e: MouseEvent) {
    if (e.target === e.currentTarget) codeRunner.close();
  }

  const engineLabel = $derived(
    codeRunner.lastBlock?.engine === 'python' ? 'Python (Pyodide)' : 'JavaScript',
  );
</script>

<svelte:document onkeydown={onKey} />

{#if codeRunner.open}
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <div class="run-overlay" role="presentation" onclick={onOverlay}>
    <div class="run-modal" role="dialog" aria-label="Consola de ejecución">
      <div class="run-head">
        <span class="run-title">▶ Consola</span>
        <span class="run-engine">{engineLabel}</span>
        {#if codeRunner.status !== 'idle'}
          <span class="run-live"><span class="run-dot"></span>ejecutando</span>
        {/if}
        <button class="run-close" onclick={() => codeRunner.close()} aria-label="Cerrar">×</button>
      </div>

      <div class="run-transcript" bind:this={transcriptEl}>
        {#if codeRunner.lines.length === 0}
          <div class="run-empty">
            Pulsa ▶ Ejecutar en cualquier bloque Python o JavaScript del chat. El entorno es
            persistente: las variables sobreviven entre ejecuciones, como en un notebook.
          </div>
        {:else}
          {#each codeRunner.lines as line}
            <div class="run-line run-{line.kind}">
              {#if line.kind === 'in'}
                <span class="run-prompt">› {line.engine === 'python' ? 'py' : 'js'}</span>
                <pre>{line.text.length > 400 ? line.text.slice(0, 400) + '…' : line.text}</pre>
              {:else}
                <span>{line.text}</span>
              {/if}
            </div>
          {/each}
        {/if}
      </div>

      {#if codeRunner.acceptsStdin}
        <!-- Only for runner runs: a browser engine has no stdin to write to,
             and `input()` raises there. Showing the field when nothing can read
             it would invite typing into a void. -->
        <form
          class="run-stdin"
          onsubmit={(e) => {
            e.preventDefault();
            if (!stdinText.trim()) return;
            codeRunner.sendStdin(stdinText);
            stdinText = '';
          }}
        >
          <input
            class="stdin-input"
            bind:value={stdinText}
            placeholder="Escribe y pulsa Enter para responder al programa…"
            autocomplete="off"
          />
          <button class="run-btn" type="submit" disabled={!stdinText.trim()}>Enviar</button>
        </form>
      {/if}

      <div class="run-actions">
        <button
          class="run-btn primary"
          disabled={codeRunner.status !== 'idle' || !codeRunner.lastBlock}
          onclick={() => codeRunner.rerun()}
        >▶ Ejecutar</button>
        <button
          class="run-btn"
          disabled={codeRunner.status === 'idle'}
          onclick={() => codeRunner.stop()}
        ><Icon name="stop" size={14} /> Detener</button>
        <button
          class="run-btn"
          disabled={!codeRunner.lastBlock}
          onclick={() => codeRunner.lastBlock && codeRunner.resetEnv(codeRunner.lastBlock.engine)}
          title="Reinicia el entorno del lenguaje actual: las variables se pierden"
        >↺ Reiniciar entorno</button>
        <button class="run-btn" onclick={() => codeRunner.clearTranscript()}><Icon name="eraser" size={14} /> Limpiar</button>
        <label class="run-auto" title="Ejecuta automáticamente el último bloque runnable cuando el agente termina un mensaje">
          <input
            type="checkbox"
            checked={codeRunner.autoRun}
            onchange={() => codeRunner.toggleAutoRun()}
          />
          Auto-ejecutar
        </label>
      </div>
    </div>
  </div>
{/if}

<style>
  .run-overlay {
    position: fixed; inset: 0;
    background: rgba(0, 0, 0, 0.7);
    backdrop-filter: blur(8px);
    z-index: 200;
    display: flex; align-items: center; justify-content: center;
    padding: 32px;
  }
  .run-modal {
    background: var(--surface);
    border: 1px solid var(--border-2);
    border-radius: 14px;
    max-width: 760px; width: 100%;
    max-height: 80vh;
    display: flex; flex-direction: column;
    overflow: hidden;
    box-shadow: 0 24px 64px rgba(0, 0, 0, 0.6);
  }
  .run-head > * { min-width: 0; }
  .run-title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .run-head {
    display: flex; align-items: center; gap: 10px; flex-wrap: wrap;
    padding: 13px 16px; border-bottom: 1px solid var(--border); flex-shrink: 0;
  }
  .run-title { font-size: 13.5px; font-weight: 600; }
  .run-engine {
    font-size: 10.5px; font-family: var(--font-mono);
    color: var(--text-3); border: 1px solid var(--border);
    padding: 2px 8px; border-radius: 99px;
    text-transform: uppercase; letter-spacing: 0.05em;
  }
  .run-live {
    display: inline-flex; align-items: center; gap: 6px;
    font-size: 11px; color: var(--accent);
  }
  .run-dot {
    width: 7px; height: 7px; border-radius: 50%;
    background: var(--accent);
    animation: runpulse 1.2s ease-in-out infinite;
  }
  @keyframes runpulse { 0%, 100% { opacity: 0.4; } 50% { opacity: 1; } }
  .run-close {
    margin-left: auto;
    background: transparent; border: none; color: var(--text-3);
    cursor: pointer; width: 26px; height: 26px; border-radius: 6px;
    font-size: 18px; line-height: 1;
  }
  .run-close:hover { background: var(--surface-2); color: var(--text); }

  .run-stdin {
    display: flex; gap: 6px; padding: 6px 0 0;
  }
  .stdin-input {
    flex: 1; min-width: 0;
    background: var(--bg); border: 1px solid var(--border);
    border-radius: var(--r-sm); padding: 6px 10px;
    color: var(--text); font-size: 12px; font-family: var(--font-mono);
  }
  .stdin-input:focus { outline: none; border-color: var(--border-2); }

  .run-transcript {
    flex: 1; overflow-y: auto;
    padding: 14px 16px;
    font-family: var(--font-mono); font-size: 12.5px; line-height: 1.55;
    background: var(--bg);
    min-height: 220px;
  }
  .run-empty { color: var(--text-3); font-family: inherit; font-size: 12.5px; line-height: 1.7; }
  .run-line { white-space: pre-wrap; word-break: break-word; }
  .run-line + .run-line { margin-top: 2px; }
  .run-in {
    color: var(--text-3);
    border-left: 2px solid var(--border-2);
    padding-left: 8px;
    margin: 10px 0 4px;
  }
  .run-in pre { margin: 2px 0 0; font: inherit; white-space: pre-wrap; }
  .run-prompt { color: var(--accent); font-weight: 600; }
  .run-stdout { color: var(--text); }
  .run-stderr { color: #fbbf24; }
  .run-error { color: var(--red, #f87171); }
  .run-status { color: var(--text-3); font-style: italic; }

  .run-actions {
    display: flex; align-items: center; gap: 8px; flex-wrap: wrap;
    padding: 10px 14px; border-top: 1px solid var(--border); flex-shrink: 0;
  }
  .run-btn {
    padding: 6px 12px; border-radius: var(--r-sm); font-size: 12px; font-weight: 500;
    cursor: pointer; font-family: inherit;
    border: 1px solid var(--border);
    background: var(--surface-2); color: var(--text);
  }
  .run-btn:hover:not(:disabled) { border-color: var(--border-2); }
  .run-btn:disabled { opacity: 0.45; cursor: default; }
  .run-btn.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
  .run-btn.primary:hover:not(:disabled) { filter: brightness(1.1); }
  .run-auto {
    margin-left: auto;
    display: inline-flex; align-items: center; gap: 6px;
    font-size: 12px; color: var(--text-2); cursor: pointer;
  }
</style>
