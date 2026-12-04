<script lang="ts">
  /**
   * The `@` selector: the artifact library, in a dialog above the composer.
   *
   * It is a dialog and not a dropdown because it is the same component the
   * library page shows — two tabs, sessions that fold, a sticky header — and
   * that does not fit in a list beside the cursor. `@` opens it, picking closes
   * it, Escape or the backdrop closes it without attaching anything.
   *
   * The filter takes the focus when it opens, so the letters typed after the
   * `@` land in it rather than in the composer underneath.
   */
  import { onMount, tick } from 'svelte';
  import { portal } from '$lib/actions/portal';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { fetchLibrary, library } from '$lib/stores/library.svelte';
  import ArtifactLibrary from '$lib/components/library/ArtifactLibrary.svelte';
  import type { LibraryChat, LibraryItem } from '$lib/artifactLibrary';

  interface Props {
    /** Text typed after the `@`, when there was one: the filter starts there. */
    filter?: string;
    /** The project this conversation is in: its library is what is offered.
     *  `''` is a chat with no project. */
    project?: string;
    takenIds?: string[];
    onpick: (item: LibraryItem, chat: LibraryChat) => void;
    onclose: () => void;
  }
  let { filter = '', project = '', takenIds = [], onpick, onclose }: Props = $props();

  const copy = $derived(copyFor(app.locale));

  let dialogEl: HTMLDivElement | null = $state(null);

  onMount(() => {
    void fetchLibrary(project);
    void tick().then(() => {
      dialogEl?.querySelector<HTMLInputElement>('.lib-filter')?.focus();
    });
  });

  function onBackdrop(event: MouseEvent) {
    if (event.target === event.currentTarget) onclose();
  }

  function onKeydown(event: KeyboardEvent) {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      onclose();
    }
  }
</script>

<svelte:window onkeydown={onKeydown} />

<div class="picker-backdrop" role="presentation" onclick={onBackdrop} use:portal>
  <div
    class="picker"
    role="dialog"
    aria-modal="true"
    aria-label={copy.libraryPickerLabel}
    bind:this={dialogEl}
  >
    <header class="picker-head">
      <span class="picker-title">{copy.libraryPickerLabel}</span>
      <button class="picker-close" type="button" onclick={onclose} aria-label={copy.libraryClose}>
        ×
      </button>
    </header>
    {#if library.error}
      <p class="picker-error">{library.error}</p>
    {/if}
    <ArtifactLibrary
      chats={library.chats}
      mode="picker"
      {takenIds}
      initialQuery={filter}
      loading={library.loading && library.chats.length === 0}
      onpick={onpick}
    />
  </div>
</div>

<style>
  .picker-backdrop {
    position: fixed;
    inset: 0;
    z-index: 60;
    display: flex;
    align-items: flex-end;
    justify-content: center;
    padding: 12px;
    background: rgba(0, 0, 0, 0.45);
  }

  .picker {
    width: min(560px, 100%);
    max-height: 80vh;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--r-lg);
    box-shadow: 0 18px 48px rgba(0, 0, 0, 0.45);
  }

  .picker-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .picker-title {
    font-size: 13px;
    font-weight: 600;
    color: var(--text);
  }

  .picker-close {
    border: 0;
    background: transparent;
    color: var(--text-2);
    font-size: 18px;
    line-height: 1;
    cursor: pointer;
  }

  .picker-error {
    margin: 0;
    color: var(--red);
    font-size: 12px;
  }

  @media (min-width: 769px) {
    .picker-backdrop {
      align-items: center;
    }
  }
</style>
