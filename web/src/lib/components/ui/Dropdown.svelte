<script lang="ts">
  /**
   * A field that opens a list — `<-` / `->` cycling stops being usable the
   * moment the list is a catalogue.
   *
   * `searchable` adds a box at the top of the list and narrows it with the same
   * rules as the settings screen (`$lib/dropdownFilter`, which is
   * `providerSearch`): every word has to match, accents are folded off a plain
   * word, and a half-typed regex is reported instead of thrown. It is opt-in
   * because a three-option choice (a switch, a permission mode) is faster
   * without a box; a model field, with hundreds of entries and a provider label
   * at the end of each, is not.
   */
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { filterDropdownOptions, type DropdownFilterOption } from '$lib/dropdownFilter';
  import { uniqueBy } from '$lib/unique';

  let {
    options,
    value,
    onchange,
    placeholder = '',
    searchable = false,
  }: {
    options: DropdownFilterOption[];
    value: string;
    onchange: (value: string) => void;
    placeholder?: string;
    /** Long lists open with a text box that filters them. */
    searchable?: boolean;
  } = $props();

  const copy = $derived(copyFor(app.locale));

  let open = $state(false);
  let rootEl: HTMLDivElement | undefined = $state();
  let popEl: HTMLDivElement | undefined = $state();
  let filterEl: HTMLInputElement | undefined = $state();
  let filter = $state('');

  // One row per value: the list is drawn with the value as the key, and a
  // caller that feeds it a server list (a provider's models, a catalogue) can
  // hold the same one twice. The first one wins.
  const visible = $derived.by(() => {
    const listed = searchable ? filterDropdownOptions(options, filter) : { matches: options, error: null };
    return { ...listed, matches: uniqueBy(listed.matches, (option) => option.value) };
  });

  const selectedLabel = $derived(
    options.find((o) => o.value === value)?.label ?? placeholder
  );

  function toggle() {
    open = !open;
    filter = '';
  }

  function choose(optionValue: string) {
    onchange(optionValue);
    open = false;
    filter = '';
  }

  function handleWindowClick(e: MouseEvent) {
    if (open && rootEl && !rootEl.contains(e.target as Node)) {
      open = false;
    }
  }

  function handleKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      open = false;
    }
  }

  // Typing is the point of opening a searchable list, so the caret is already
  // there: no second click to start filtering.
  $effect(() => {
    if (open && searchable) filterEl?.focus();
  });

  // The list opens inside the form's own scroll box, and a field near the
  // bottom of it used to leave the rows cut off by the edge — with a box on top
  // there is even less room. `nearest` scrolls only when it has to, and only
  // as far as the panel needs.
  $effect(() => {
    if (open) popEl?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  });
</script>

<svelte:window onclick={handleWindowClick} onkeydown={handleKeydown} />

<div class="dropdown-root" bind:this={rootEl}>
  <button
    type="button"
    class="dropdown-trigger"
    class:open
    onclick={toggle}
    aria-haspopup="listbox"
    aria-expanded={open}
  >
    <span class="dropdown-value">{selectedLabel}</span>
    <svg class="chevron" viewBox="0 0 16 16" fill="currentColor">
      <path d="M8 11 3 6h10z" />
    </svg>
  </button>
  {#if open}
    <div class="dropdown-pop" bind:this={popEl}>
      {#if searchable}
        <input
          class="dropdown-filter"
          type="text"
          bind:this={filterEl}
          bind:value={filter}
          placeholder={copy.dropdownFilterPlaceholder}
          aria-label={copy.dropdownFilterPlaceholder}
          spellcheck="false"
          autocomplete="off"
        />
      {/if}
      {#if visible.error}
        <div class="dropdown-note">{copy.dropdownBadFilter.replace('{error}', visible.error)}</div>
      {:else if visible.matches.length === 0}
        <div class="dropdown-note">{copy.dropdownNoMatches}</div>
      {:else}
        <ul class="dropdown-list" role="listbox">
          {#each visible.matches as option (option.value)}
            <li>
              <button
                type="button"
                class="dropdown-option"
                class:active={option.value === value}
                role="option"
                aria-selected={option.value === value}
                onclick={() => choose(option.value)}
              >
                {option.label}
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  {/if}
</div>

<style>
  .dropdown-root {
    position: relative;
    display: inline-block;
    min-width: 160px;
  }

  .dropdown-trigger {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    width: 100%;
    /* A field, so it is drawn like the text inputs it sits among: same
       height, fill, border and corner (see "Controls" in app.css). */
    min-height: var(--ctl-h);
    padding: 0 12px;
    background: var(--bg);
    border: 1px solid var(--border-2);
    border-radius: var(--r-sm);
    color: var(--text);
    font-size: 13px;
    font-family: inherit;
    cursor: pointer;
    transition: border-color 0.15s ease, box-shadow 0.15s ease;
  }

  .dropdown-trigger:hover {
    border-color: color-mix(in srgb, var(--accent) 45%, var(--border-2));
  }
  .dropdown-trigger.open,
  .dropdown-trigger:focus-visible {
    outline: none;
    border-color: color-mix(in srgb, var(--accent) 50%, transparent);
    box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 6%, transparent);
  }

  .dropdown-value {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .chevron {
    width: 10px;
    height: 10px;
    flex-shrink: 0;
    opacity: 0.7;
    transition: transform 0.15s ease;
  }

  .dropdown-trigger.open .chevron {
    transform: rotate(180deg);
  }

  /* The box and the list travel together: one panel, so the filter cannot be
     left behind while the rows scroll. */
  .dropdown-pop {
    position: absolute;
    z-index: 20;
    top: calc(100% + 4px);
    left: 0;
    right: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 4px;
    background: var(--surface-2);
    border: 1px solid var(--border-2);
    border-radius: var(--r-sm);
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.25);
  }

  .dropdown-filter {
    min-height: var(--ctl-h);
    padding: 0 10px;
    background: var(--bg);
    border: 1px solid var(--border-2);
    border-radius: var(--r-xs);
    color: var(--text);
    font-size: 13px;
    font-family: inherit;
  }
  .dropdown-filter:focus-visible {
    outline: none;
    border-color: color-mix(in srgb, var(--accent) 50%, transparent);
    box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 6%, transparent);
  }

  .dropdown-list {
    margin: 0;
    padding: 0;
    list-style: none;
    max-height: 220px;
    overflow-y: auto;
  }

  .dropdown-note {
    padding: 8px 10px;
    color: var(--text-2);
    font-size: 12px;
  }

  .dropdown-option {
    display: block;
    width: 100%;
    padding: 8px 10px;
    background: none;
    border: none;
    border-radius: var(--r-xs);
    color: var(--text);
    font-size: 13px;
    font-family: inherit;
    text-align: left;
    cursor: pointer;
  }

  .dropdown-option:hover {
    background: var(--surface-3);
  }

  /* The chosen one is marked, not shouted: a solid accent bar with white
     text was the loudest thing in any form it opened in. */
  .dropdown-option.active {
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 500;
  }
</style>
