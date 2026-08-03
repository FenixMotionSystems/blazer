<script lang="ts">
  /**
   * The sources behind a turn, listed under it.
   *
   * Shown automatically whenever the agent used a web tool: a claim the reader
   * cannot trace is a claim they have to take on faith, and the whole point of
   * letting the agent search is that its answers become checkable.
   *
   * Everything here is attacker-controlled text — titles come from pages the
   * agent fetched. Svelte escapes the text nodes, `extractCitations` has
   * already rejected any scheme that is not http/https, and `rel` stops the
   * opened tab from reaching back through `window.opener`.
   */
  import type { Citation } from '$lib/citations';

  interface Props {
    citations: Citation[];
    /** How many to show before collapsing the tail behind a toggle. */
    visible?: number;
  }

  let { citations, visible = 4 }: Props = $props();

  let expanded = $state(false);
  const shown = $derived(expanded ? citations : citations.slice(0, visible));
  const hidden = $derived(Math.max(0, citations.length - visible));
</script>

{#if citations.length}
  <section class="sources" aria-label="Fuentes consultadas">
    <div class="sources-head">
      <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
        <circle cx="8" cy="8" r="6.2" />
        <path d="M1.8 8h12.4M8 1.8c1.7 1.9 2.5 4 2.5 6.2S9.7 12.3 8 14.2C6.3 12.3 5.5 10.2 5.5 8S6.3 3.7 8 1.8z" />
      </svg>
      <span>Fuentes · {citations.length}</span>
    </div>

    <ol class="sources-list">
      {#each shown as cite, i (cite.url)}
        <li>
          <a href={cite.url} target="_blank" rel="noopener noreferrer nofollow">
            <span class="idx">{i + 1}</span>
            <span class="body">
              <span class="title">{cite.title}</span>
              <span class="meta">
                {cite.domain}{#if cite.published} · {cite.published}{/if}
              </span>
            </span>
          </a>
        </li>
      {/each}
    </ol>

    {#if hidden > 0}
      <button class="more" onclick={() => (expanded = !expanded)}>
        {expanded ? 'Ver menos' : `Ver ${hidden} más`}
      </button>
    {/if}
  </section>
{/if}

<style>
  .sources {
    margin-top: 10px;
    max-width: min(640px, 100%);
    border-top: 1px solid var(--border);
    padding-top: 8px;
  }

  .sources-head {
    display: flex; align-items: center; gap: 6px;
    font-size: 11px; font-weight: 600;
    color: var(--text-3);
    text-transform: uppercase; letter-spacing: 0.04em;
    margin-bottom: 6px;
  }
  .sources-head svg { width: 12px; height: 12px; flex-shrink: 0; }

  .sources-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 2px; }

  .sources-list a {
    display: flex; align-items: baseline; gap: 8px;
    padding: 5px 8px;
    border-radius: var(--r-sm);
    text-decoration: none;
    color: inherit;
    transition: background 0.15s ease;
  }
  .sources-list a:hover { background: var(--surface); }
  .sources-list a:hover .title { text-decoration: underline; }

  .idx {
    flex-shrink: 0;
    min-width: 16px; height: 16px;
    display: inline-flex; align-items: center; justify-content: center;
    border-radius: 4px;
    background: var(--surface-2);
    color: var(--text-3);
    font-size: 10px; font-family: var(--font-mono);
  }

  .body { display: flex; flex-direction: column; gap: 1px; min-width: 0; }
  .title {
    font-size: 13px; color: var(--text);
    overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  }
  .meta { font-size: 11px; color: var(--text-3); }

  .more {
    margin-top: 4px;
    background: none; border: none;
    padding: 3px 8px;
    font-size: 11px; color: var(--text-3);
    cursor: pointer;
    border-radius: var(--r-sm);
  }
  .more:hover { color: var(--text-2); background: var(--surface); }
</style>
