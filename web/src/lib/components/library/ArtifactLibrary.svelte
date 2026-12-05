<script lang="ts">
  /**
   * The artifact library: two tabs, and inside each one the conversations that
   * hold something, folded and unfolded like the Fenix Deck's action selector
   * (the maintainer, 03-12): a filter that folds accents, groups you can close, and a
   * session header that stays stuck to the top while its files scroll under it.
   *
   * One component for both places it appears — the `@` picker above the
   * composer and the library page in Settings — because they are the same thing
   * asked twice. `mode` only decides whether rows are buttons to pick or rows
   * with their own actions.
   */
  import { untrack } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { formatSize } from '$lib/assetManager';
  import {
    buildLibrary,
    countItems,
    filterLibrary,
    type LibraryChat,
    type LibraryItem,
    type LibraryTabId,
  } from '$lib/artifactLibrary';

  interface Props {
    chats: LibraryChat[];
    mode?: 'picker' | 'page';
    onpick?: (item: LibraryItem, chat: LibraryChat) => void;
    ondownload?: (item: LibraryItem) => void;
    ondelete?: (item: LibraryItem, chat: LibraryChat) => void;
    /** Items already in the composer, drawn as taken so a second click shows. */
    takenIds?: string[];
    loading?: boolean;
    /** What the filter starts as: the text typed after the `@`, when there was one. */
    initialQuery?: string;
  }
  let {
    chats,
    mode = 'page',
    onpick,
    ondownload,
    ondelete,
    takenIds = [],
    loading = false,
    initialQuery = '',
  }: Props = $props();

  const copy = $derived(copyFor(app.locale));
  const TAB_IDS: LibraryTabId[] = ['user', 'agent'];
  let tab = $state<LibraryTabId>('user');
  // A starting value, read once on purpose: what the person typed after the
  // `@`, and never again when the prop changes.
  let query = $state(untrack(() => initialQuery));
  /** Which sessions the person closed. Kept per tab so folding one does not fold the other. */
  let closed = $state<Record<string, boolean>>({});

  const tabs = $derived(buildLibrary(chats, copy.assetUntitled));
  const chatsById = $derived(new Map((chats ?? []).map((chat) => [chat.sessionId, chat])));

  const shown = $derived(filterLibrary(tabs[tab], query));
  const counts = $derived({ user: countItems(tabs.user), agent: countItems(tabs.agent) });
  const searching = $derived(query.trim().length > 0);

  // Opening on an empty "Yours" while everything is on the agent's side would
  // read as an empty library. Switch once the data is there; an explicit click
  // on a tab is never overridden because this only runs when the totals move.
  $effect(() => {
    if (counts.user === 0 && counts.agent > 0) tab = 'agent';
  });

  const isClosed = (sessionId: string) => !searching && !!closed[`${tab}:${sessionId}`];

  function toggle(sessionId: string) {
    const key = `${tab}:${sessionId}`;
    closed = { ...closed, [key]: !closed[key] };
  }

  function kindIcon(item: LibraryItem): string {
    if (item.kind === 'image' || item.mimeType?.startsWith('image/')) return 'image';
    if (item.kind === 'pdf' || item.mimeType === 'application/pdf') return 'pdf';
    return 'file';
  }
</script>

<div class="library" class:picker={mode === 'picker'}>
  <div class="lib-head">
    <div class="lib-tabs" role="tablist" aria-label={copy.libraryPickerLabel}>
      {#each TAB_IDS as id (id)}
        <button
          class="lib-tab"
          class:on={tab === id}
          role="tab"
          aria-selected={tab === id}
          onclick={() => (tab = id)}
        >
          {id === 'user' ? copy.libraryTabUser : copy.libraryTabAgent}
          <span class="lib-count">{counts[id]}</span>
        </button>
      {/each}
    </div>
    <input
      class="lib-filter"
      type="text"
      placeholder={copy.libraryFilter}
      aria-label={copy.libraryFilter}
      bind:value={query}
    />
  </div>

  <div class="lib-body" role="tabpanel">
    {#if loading}
      <p class="lib-note">{copy.libraryLoading}</p>
    {:else if shown.length === 0}
      <p class="lib-note">
        {#if searching}
          {copy.libraryNoMatch.replace('{query}', query.trim())}
        {:else if counts[tab] === 0}
          {copy.libraryEmpty}
        {:else}
          {copy.libraryNoMatch.replace('{query}', query.trim())}
        {/if}
      </p>
    {:else}
      {#each shown as group (group.sessionId)}
        <section class="lib-group">
          <button
            class="lib-session"
            class:closed={isClosed(group.sessionId)}
            aria-expanded={!isClosed(group.sessionId)}
            onclick={() => toggle(group.sessionId)}
            title={group.title}
          >
            <span class="chev" aria-hidden="true">▸</span>
            <span class="lib-title">{group.title}</span>
            <span class="lib-n">{group.items.length}</span>
            {#if group.project}
              <span class="lib-project">{copy.libraryProject.replace('{name}', group.project)}</span>
            {/if}
          </button>
          {#if !isClosed(group.sessionId)}
            <ul class="lib-items">
              {#each group.items as item (item.id)}
                {@const chat = chatsById.get(item.sessionId)}
                {@const taken = takenIds.includes(item.id)}
                <li class="lib-item">
                  {#if mode === 'picker'}
                    <button
                      class="lib-pick"
                      class:taken
                      disabled={taken}
                      onclick={() => chat && onpick?.(item, chat)}
                      title={taken ? copy.libraryAlreadyAttached : copy.libraryAttach}
                    >
                      <span class="lib-icon" data-kind={kindIcon(item)} aria-hidden="true"></span>
                      <span class="lib-name">{item.name}</span>
                      <span class="lib-meta">{formatSize(item.sizeBytes)}</span>
                      <span class="lib-add">{taken ? copy.libraryAlreadyAttached : copy.libraryAttach}</span>
                    </button>
                  {:else}
                    <span class="lib-icon" data-kind={kindIcon(item)} aria-hidden="true"></span>
                    <span class="lib-name">{item.name}</span>
                    <span class="lib-meta">{formatSize(item.sizeBytes)}</span>
                    <span class="lib-actions">
                      {#if ondownload}
                        <button onclick={() => ondownload(item)} title={copy.assetDownload}>
                          {copy.assetDownload}
                        </button>
                      {/if}
                      {#if ondelete && chat}
                        <button class="danger" onclick={() => ondelete(item, chat)}>
                          {copy.libraryDelete}
                        </button>
                      {/if}
                    </span>
                  {/if}
                </li>
              {/each}
            </ul>
          {/if}
        </section>
      {/each}
    {/if}
  </div>
</div>

<style>
  .library {
    display: flex;
    flex-direction: column;
    min-height: 0;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--r);
    overflow: hidden;
  }

  .lib-head {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
    padding: 8px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
  }

  .lib-tabs {
    display: flex;
    gap: 4px;
  }

  .lib-tab {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 5px 10px;
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    background: transparent;
    color: var(--text-2);
    font-size: 12px;
    cursor: pointer;
  }

  .lib-tab.on {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--bg);
  }

  .lib-count {
    font-size: 11px;
    opacity: 0.75;
  }

  .lib-filter {
    flex: 1 1 160px;
    min-width: 120px;
    padding: 5px 8px;
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    background: var(--surface-2);
    color: var(--text);
    font-size: 12px;
  }

  /* The scroll container. Each session header is sticky inside it, so the
     header stays at the top while its files pass under it, and the next
     group's header pushes it away — the Deck's behaviour, done by CSS. */
  .lib-body {
    overflow-y: auto;
    overscroll-behavior: contain;
    min-height: 0;
    max-height: 360px;
  }

  .library.picker .lib-body {
    max-height: 300px;
  }

  .lib-group {
    position: relative;
  }

  .lib-session {
    position: sticky;
    top: 0;
    z-index: 2;
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 6px 10px;
    border: 0;
    border-bottom: 1px solid var(--border);
    background: var(--surface-2);
    color: var(--text);
    font-size: 12px;
    font-weight: 600;
    text-align: left;
    cursor: pointer;
  }

  .lib-session .chev {
    display: inline-block;
    color: var(--text-3);
    transition: transform 0.12s ease;
  }

  .lib-session.closed .chev {
    transform: rotate(0deg);
  }

  .lib-session:not(.closed) .chev {
    transform: rotate(90deg);
  }

  .lib-title {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    flex: 1;
  }

  .lib-n {
    color: var(--text-3);
    font-weight: 500;
  }

  .lib-project {
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--surface);
    border: 1px solid var(--border);
    color: var(--text-3);
    font-size: 10px;
    font-weight: 500;
  }

  .lib-items {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .lib-item {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 5px 10px 5px 24px;
    font-size: 12px;
    color: var(--text);
  }

  .lib-item:hover {
    background: var(--surface-2);
  }

  .lib-pick {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 0;
    border: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: left;
    cursor: pointer;
  }

  .lib-pick.taken {
    opacity: 0.5;
    cursor: default;
  }

  .lib-icon {
    width: 8px;
    height: 8px;
    flex: 0 0 auto;
    border-radius: 2px;
    background: var(--text-3);
  }

  .lib-icon[data-kind='image'] {
    background: var(--blue);
  }

  .lib-icon[data-kind='pdf'] {
    background: var(--red);
  }

  .lib-name {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .lib-meta {
    color: var(--text-3);
    font-size: 11px;
    white-space: nowrap;
  }

  .lib-add {
    color: var(--accent);
    font-size: 11px;
    white-space: nowrap;
  }

  .lib-actions {
    display: flex;
    gap: 6px;
  }

  .lib-actions button {
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    background: transparent;
    color: var(--text-2);
    font-size: 11px;
    padding: 2px 6px;
    cursor: pointer;
  }

  .lib-actions button.danger {
    color: var(--red);
  }

  .lib-note {
    margin: 0;
    padding: 14px 12px;
    color: var(--text-3);
    font-size: 12px;
  }
</style>
