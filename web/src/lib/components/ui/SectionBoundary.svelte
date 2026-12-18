<script lang="ts">
  /**
   * Una pantalla que falla se queda en su sitio.
   *
   * Cuando un `{#each}` con clave recibe dos claves iguales, Svelte lanza
   * `each_key_duplicate` y el error sube hasta la raíz: SvelteKit pinta su
   * página «500 Internal Error» y la app entera desaparece por una lista mal
   * formada en una sección (07-12). Esta barrera corta esa subida: el fallo se
   * pinta donde ocurrió, con «Reintentar», y el resto de la pantalla sigue
   * vivo. Se registra en consola para que el fallo no sea silencioso.
   *
   * `label` solo nombra la sección en consola; el texto de la persona es el
   * mismo para todas.
   */
  import type { Snippet } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';

  let { label, children }: { label: string; children: Snippet } = $props();

  const copy = $derived(copyFor(app.locale));

  function report(error: unknown): void {
    console.error(`[blazer] la sección «${label}» falló; se queda en su sitio`, error);
  }

  /** The message, not the error class: «Algo ha fallado» alone gives the person
   *  nothing to act on, and a retry that changes nothing reads as a lie. */
  function describeError(error: unknown): string {
    if (error instanceof Error) return error.message || String(error);
    return String(error);
  }
</script>

<svelte:boundary onerror={report}>
  {@render children()}

  {#snippet failed(error, reset)}
    <div class="section-failed" role="alert" data-section-failed={label}>
      <span class="section-failed-text">{copy.sectionFailed}</span>
      <details class="section-failed-detail">
        <summary>{copy.sectionFailedDetail}</summary>
        <pre class="section-failed-message">{describeError(error)}</pre>
      </details>
      <button class="section-failed-retry" type="button" onclick={reset}>
        {copy.sectionRetry}
      </button>
    </div>
  {/snippet}
</svelte:boundary>

<style>
  .section-failed {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
    margin: 8px 0;
    padding: 10px 12px;
    border: 1px solid color-mix(in srgb, var(--red) 35%, transparent);
    border-radius: var(--r-sm);
    background: color-mix(in srgb, var(--red) 8%, transparent);
    color: var(--text-2);
    font-size: 12.5px;
  }
  .section-failed-text {
    flex: 1;
    min-width: 0;
  }
  .section-failed-detail {
    flex: 1 1 100%;
    min-width: 0;
    font-size: 12px;
    color: var(--text-3);
  }
  .section-failed-detail summary {
    cursor: pointer;
    width: fit-content;
  }
  .section-failed-message {
    margin: 6px 0 0;
    padding: 6px 8px;
    max-height: 160px;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-family: var(--font-mono, ui-monospace, monospace);
    font-size: 11.5px;
    background: var(--surface-2);
    border-radius: var(--r-sm);
    color: var(--text-2);
  }
  .section-failed-retry {
    padding: 4px 10px;
    border: 1px solid var(--border-2);
    border-radius: var(--r-sm);
    background: var(--surface-2);
    color: var(--text);
    font-size: 12px;
    cursor: pointer;
  }
  .section-failed-retry:hover {
    background: var(--surface-3);
  }
</style>
