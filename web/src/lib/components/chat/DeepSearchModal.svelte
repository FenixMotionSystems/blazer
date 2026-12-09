<script lang="ts">
  // «Buscar a fondo» — the words inside the conversations.
  //
  // Opened from the sidebar when its title search found nothing: the query
  // travels in `app.modal`, the server does the matching and hands back the
  // fragments already cut around the match. Grouped by conversation, each group
  // foldable by its title, each fragment a way into the message it came from
  // (09-12).
  import { app } from '$lib/stores/app.svelte';
  import { copyFor } from '$lib/i18n';
  import { effectiveServerUrl } from '$lib/stores/connection.svelte';
  import {
    MIN_DEEP_SEARCH_CHARS,
    searchConversations,
    type DeepSearchGroup,
    type DeepSearchResult,
  } from '$lib/chat/deepSearch';
  import { openConversation } from '$lib/navigate';

  const copy = $derived(copyFor(app.locale));
  const query = $derived(app.modal?.type === 'deepSearch' ? app.modal.query.trim() : '');

  let result = $state<DeepSearchResult | null>(null);
  let loading = $state(false);
  let failed = $state(false);
  /** Sessions the reader has folded. The first group always starts open. */
  let folded = $state(new Set<string>());

  $effect(() => {
    const asked = query;
    result = null;
    failed = false;
    folded = new Set<string>();
    if (asked.length < MIN_DEEP_SEARCH_CHARS) {
      loading = false;
      return;
    }
    loading = true;
    let cancelled = false;
    searchConversations(effectiveServerUrl(), asked)
      .then((answer) => {
        if (!cancelled) result = answer;
      })
      .catch(() => {
        if (!cancelled) failed = true;
      })
      .finally(() => {
        if (!cancelled) loading = false;
      });
    return () => {
      cancelled = true;
    };
  });

  function toggle(sessionId: string) {
    const next = new Set(folded);
    if (!next.delete(sessionId)) next.add(sessionId);
    folded = next;
  }

  /** Into the conversation, at the message the fragment came from. */
  function openHit(group: DeepSearchGroup, index: number) {
    app.focusMessage = { sessionId: group.session_id, index };
    openConversation(group.session_id);
    app.modal = null;
  }

  const tooShort = $derived(query.length > 0 && query.length < MIN_DEEP_SEARCH_CHARS);
</script>

<div class="deep-search">
  <p class="deep-search-query">«{query}»</p>

  {#if tooShort}
    <p class="deep-search-note">{copy.deepSearchTooShort}</p>
  {:else if loading}
    <p class="deep-search-note">{copy.deepSearchSearching}</p>
  {:else if failed}
    <p class="deep-search-note error">{copy.deepSearchFailed}</p>
  {:else if result && result.results.length === 0}
    <p class="deep-search-note">{copy.deepSearchEmpty}</p>
  {:else if result}
    <ul class="deep-search-groups">
      {#each result.results as group (group.session_id)}
        {@const open = !folded.has(group.session_id)}
        <li class="deep-search-group">
          <button
            class="group-title"
            aria-expanded={open}
            title={open ? copy.deepSearchFold : copy.deepSearchUnfold}
            onclick={() => toggle(group.session_id)}
          >
            <span class="caret" aria-hidden="true">{open ? '▾' : '▸'}</span>
            <span class="group-name">{group.title || group.session_id}</span>
            <span class="group-count">{group.fragments.length}</span>
          </button>
          {#if open}
            <ul class="group-fragments">
              {#each group.fragments as fragment, at (at)}
                <li>
                  <button class="fragment" onclick={() => openHit(group, fragment.message_index)}>
                    <span class="fragment-role">
                      {fragment.role === 'user' ? copy.you : 'Blazer'}
                    </span>
                    <span class="fragment-text">
                      {fragment.before}<mark>{fragment.matched}</mark>{fragment.after}
                    </span>
                  </button>
                </li>
              {/each}
            </ul>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .deep-search {
    padding: 14px 16px 18px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .deep-search-query {
    margin: 0;
    font-size: 13px;
    color: var(--text-2);
    overflow-wrap: anywhere;
  }

  .deep-search-note {
    margin: 0;
    font-size: 13px;
    color: var(--text-3);
  }
  .deep-search-note.error { color: var(--danger, #f87171); }

  .deep-search-groups {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .deep-search-group {
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    background: var(--surface-2);
    overflow: hidden;
  }

  .group-title {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 9px 10px;
    background: transparent;
    border: none;
    color: var(--text);
    font-family: inherit;
    font-size: 13px;
    font-weight: 500;
    text-align: left;
    cursor: pointer;
  }
  .group-title:hover { background: var(--surface-3); }
  .caret { color: var(--text-3); flex-shrink: 0; }
  /* A long title must not push the count off a phone's screen. */
  .group-name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .group-count {
    flex-shrink: 0;
    font-size: 11px;
    color: var(--text-3);
    font-family: var(--font-mono);
  }

  .group-fragments {
    list-style: none;
    margin: 0;
    padding: 0 8px 8px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .fragment {
    display: flex;
    gap: 8px;
    width: 100%;
    padding: 7px 8px;
    background: var(--surface);
    border: 1px solid transparent;
    border-radius: var(--r-sm);
    color: var(--text-2);
    font-family: inherit;
    font-size: 12.5px;
    line-height: 1.5;
    text-align: left;
    cursor: pointer;
  }
  .fragment:hover { border-color: var(--border-2); color: var(--text); }

  .fragment-role {
    flex-shrink: 0;
    font-size: 10.5px;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    color: var(--text-3);
    padding-top: 2px;
  }
  .fragment-text { flex: 1; min-width: 0; overflow-wrap: anywhere; }
  .fragment-text :global(mark) {
    background: rgba(250, 204, 21, 0.28);
    color: var(--text);
    border-radius: 3px;
    padding: 0 1px;
  }
</style>
