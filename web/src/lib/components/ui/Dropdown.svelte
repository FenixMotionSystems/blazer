<script module lang="ts">
  // One list id per mounted dropdown, so `aria-controls` and
  // `aria-activedescendant` point at THIS list and not at a neighbour's.
  let seq = 0;
</script>

<script lang="ts">
  /**
   * A field that opens a list — `<-` / `->` cycling stops being usable the
   * moment the list is a catalogue.
   *
   * A list longer than `DROPDOWN_FILTER_THRESHOLD` opens with a box at the top
   * and the caret already in it: the Coder's repository field has dozens of
   * repos and no way to reach one but scroll. A list of eight or fewer stays as
   * it was, because a box over a three-option choice (a switch, a permission
   * mode) is one more click before the click.
   *
   * Keyboard: the arrows move the highlighted row, Enter takes it, Escape
   * closes and hands the focus back to the button that opened the list. The
   * highlight is announced (`role="listbox"` + `aria-activedescendant`), so a
   * screen reader reads the row the arrows are on.
   */
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import {
    dropdownNeedsFilter,
    filterDropdownOptions,
    type DropdownFilterOption,
  } from '$lib/dropdownFilter';
  import { uniqueBy } from '$lib/unique';

  let {
    options,
    value,
    onchange,
    placeholder = '',
    disabled = false,
  }: {
    options: DropdownFilterOption[];
    value: string;
    onchange: (value: string) => void;
    placeholder?: string;
    /** Nothing to choose yet (a session that is not connected): the field is
     *  drawn off and the list does not open, instead of taking a click that
     *  cannot go anywhere. */
    disabled?: boolean;
  } = $props();

  const copy = $derived(copyFor(app.locale));

  const uid = `dropdown-${++seq}`;
  const listId = `${uid}-list`;
  const optionId = (index: number) => `${uid}-option-${index}`;

  const filterable = $derived(dropdownNeedsFilter(options.length));

  let open = $state(false);
  let filter = $state('');
  // Index into the rows on screen, which is what the arrows move.
  let active = $state(0);

  let rootEl: HTMLDivElement | undefined = $state();
  let popEl: HTMLDivElement | undefined = $state();
  let triggerEl: HTMLButtonElement | undefined = $state();
  let filterEl: HTMLInputElement | undefined = $state();
  let listEl: HTMLUListElement | undefined = $state();

  // One row per value: the list is drawn with the value as the key, and a
  // caller that feeds it a server list (a provider's models, a catalogue) can
  // hold the same one twice. The first one wins.
  const visible = $derived.by(() => {
    const listed = filterable ? filterDropdownOptions(options, filter) : options;
    return uniqueBy(listed, (option) => option.value);
  });

  const activeOption = $derived(
    visible.length > 0 && active >= 0 && active < visible.length ? optionId(active) : undefined,
  );

  const selectedLabel = $derived(
    options.find((o) => o.value === value)?.label ?? placeholder
  );

  function openList() {
    if (disabled) return;
    open = true;
    filter = '';
    // The list opens on the row the field already holds, so Enter on it keeps
    // the value instead of jumping to the first repo of the alphabet.
    active = Math.max(0, visible.findIndex((option) => option.value === value));
  }

  function closeList(refocus = false) {
    open = false;
    filter = '';
    if (refocus) triggerEl?.focus({ preventScroll: true });
  }

  function toggle() {
    if (open) closeList();
    else openList();
  }

  function choose(optionValue: string) {
    onchange(optionValue);
    // The rows disappear with the panel, so the focus has to land somewhere
    // that is still on screen.
    closeList(true);
  }

  function chooseActive() {
    const option = visible[active];
    if (option) choose(option.value);
  }

  function moveActive(step: number) {
    const count = visible.length;
    if (!count) return;
    const from = active >= 0 && active < count ? active : 0;
    active = (from + step + count) % count;
  }

  function handleFilterInput(event: Event) {
    filter = (event.currentTarget as HTMLInputElement).value;
    // The row that was highlighted belonged to the previous list.
    active = 0;
  }

  function handleKeydown(event: KeyboardEvent) {
    if (event.key === 'Escape') {
      if (!open) return;
      // Handled here, so an Escape does not also close the modal or the sheet
      // this dropdown was opened from.
      event.preventDefault();
      event.stopPropagation();
      closeList(true);
      return;
    }

    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      if (!open) {
        openList();
        return;
      }
      moveActive(event.key === 'ArrowDown' ? 1 : -1);
      return;
    }

    if (event.key === 'Enter' && open) {
      // A button fires its click on Enter: without this the list would close
      // instead of taking the highlighted row.
      event.preventDefault();
      chooseActive();
    }
  }

  function handleWindowClick(e: MouseEvent) {
    if (open && rootEl && !rootEl.contains(e.target as Node)) {
      closeList();
    }
  }

  // Typing is the point of opening a long list, so the caret is already there.
  // A short list has no box: the focus goes to the listbox itself, which is
  // what makes the arrows work without a mouse and its row announced.
  $effect(() => {
    if (!open) return;
    if (filterable) filterEl?.focus({ preventScroll: true });
    else listEl?.focus({ preventScroll: true });
  });

  // The list opens inside the form's own scroll box, and a field near the
  // bottom of it used to leave the rows cut off by the edge — with a box on top
  // there is even less room. `nearest` scrolls only when it has to, and only
  // as far as the panel needs.
  $effect(() => {
    if (open) popEl?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  });

  // The arrows must never walk off the visible part of the panel. Reading
  // `visible.length` too, so the highlighted row is brought back into view when
  // typing has replaced the list under it.
  $effect(() => {
    if (!open || visible.length === 0) return;
    rootEl?.querySelector<HTMLElement>(`#${optionId(active)}`)?.scrollIntoView?.({ block: 'nearest' });
  });
</script>

<svelte:window onclick={handleWindowClick} />

<div class="dropdown-root" bind:this={rootEl}>
  <button
    type="button"
    class="dropdown-trigger"
    class:open
    bind:this={triggerEl}
    {disabled}
    onclick={toggle}
    onkeydown={handleKeydown}
    aria-haspopup="listbox"
    aria-expanded={open}
    aria-controls={open ? listId : undefined}
  >
    <span class="dropdown-value">{selectedLabel}</span>
    <svg class="chevron" viewBox="0 0 16 16" fill="currentColor">
      <path d="M8 11 3 6h10z" />
    </svg>
  </button>
  {#if open}
    <div class="dropdown-pop" bind:this={popEl}>
      {#if filterable}
        <!-- A combobox with a list: the focus stays in the box while the
             arrows move the row it names. -->
        <input
          class="dropdown-filter"
          type="text"
          bind:this={filterEl}
          value={filter}
          oninput={handleFilterInput}
          onkeydown={handleKeydown}
          placeholder={copy.dropdownFilterPlaceholder}
          aria-label={copy.dropdownFilterPlaceholder}
          role="combobox"
          aria-expanded="true"
          aria-controls={listId}
          aria-autocomplete="list"
          aria-activedescendant={activeOption}
          spellcheck="false"
          autocomplete="off"
        />
      {/if}
      {#if visible.length === 0}
        <div class="dropdown-note">{copy.dropdownNoMatches}</div>
      {:else}
        <ul
          class="dropdown-list"
          id={listId}
          role="listbox"
          bind:this={listEl}
          tabindex={filterable ? undefined : -1}
          onkeydown={handleKeydown}
          aria-activedescendant={filterable ? undefined : activeOption}
        >
          {#each visible as option, index (option.value)}
            <li>
              <button
                type="button"
                id={optionId(index)}
                class="dropdown-option"
                class:selected={option.value === value}
                class:active={index === active}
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
  .dropdown-trigger:disabled {
    opacity: 0.55;
    cursor: not-allowed;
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

  /* The listbox holds the focus in a short list (no box to hold it); the ring
     would draw a frame around the rows, and the highlighted row already says
     where the arrows are. */
  .dropdown-list:focus {
    outline: none;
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
  .dropdown-option.selected {
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 500;
  }

  /* The row the arrows are on carries a bar on its left edge, so it never
     looks chosen — that is the accent fill above. */
  .dropdown-option.active {
    background: var(--surface-3);
    box-shadow: inset 2px 0 0 var(--accent);
  }

  .dropdown-option.selected.active {
    background: color-mix(in srgb, var(--accent) 18%, transparent);
  }
</style>
