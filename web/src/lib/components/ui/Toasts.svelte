<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import { copyFor } from '$lib/i18n';
  import { dismissToast, toasts } from '$lib/stores/toasts.svelte';

  const copy = $derived(copyFor(app.locale));
</script>

{#if toasts.items.length}
  <div class="toasts" role="status" aria-live="polite">
    {#each toasts.items as toast (toast.id)}
      <div class="toast toast-{toast.kind}">
        <div class="toast-text">
          <div class="toast-title">{toast.title}</div>
          <div class="toast-body">{toast.body}</div>
        </div>
        <button class="toast-close" aria-label={copy.dismiss} onclick={() => dismissToast(toast.id)}>✕</button>
      </div>
    {/each}
  </div>
{/if}

<style>
  .toasts {
    position: fixed;
    top: 16px;
    right: 16px;
    /* Below the veil of an open modal (`.overlay`, z-index 200 in
       Modal.svelte). A toast is a message that goes by; the form being filled
       in is not. It used to sit above everything and on a phone it covered the
       header of the modal (lot 172). */
    z-index: 150;
    display: flex;
    flex-direction: column;
    gap: 8px;
    width: min(360px, calc(100vw - 32px));
  }
  .toast {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 10px 12px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-left: 3px solid var(--toast-accent);
    border-radius: var(--r-sm);
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.25);
    font-size: 13px;
  }
  .toast-info { --toast-accent: var(--accent); }
  .toast-success { --toast-accent: var(--green); }
  .toast-warning { --toast-accent: var(--yellow); }
  .toast-error { --toast-accent: var(--red); }
  .toast-text { flex: 1; min-width: 0; }
  .toast-title { font-weight: 600; color: var(--toast-accent); overflow-wrap: anywhere; }
  .toast-body { margin-top: 2px; color: var(--text-2); white-space: pre-line; overflow-wrap: anywhere; }
  .toast-close {
    flex-shrink: 0;
    padding: 0 2px;
    background: none;
    border: none;
    color: var(--text-3);
    cursor: pointer;
    font-size: 12px;
  }
  .toast-close:hover { color: var(--text-2); }
</style>
