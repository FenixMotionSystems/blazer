<script lang="ts">
  interface DropdownOption {
    value: string;
    label: string;
  }

  let {
    options,
    value,
    onchange,
    placeholder = '',
  }: {
    options: DropdownOption[];
    value: string;
    onchange: (value: string) => void;
    placeholder?: string;
  } = $props();

  let open = $state(false);
  let rootEl: HTMLDivElement | undefined = $state();

  const selectedLabel = $derived(
    options.find((o) => o.value === value)?.label ?? placeholder
  );

  function toggle() {
    open = !open;
  }

  function choose(optionValue: string) {
    onchange(optionValue);
    open = false;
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
    <ul class="dropdown-list" role="listbox">
      {#each options as option (option.value)}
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

  .dropdown-list {
    position: absolute;
    z-index: 20;
    top: calc(100% + 4px);
    left: 0;
    right: 0;
    margin: 0;
    padding: 4px;
    list-style: none;
    background: var(--surface-2);
    border: 1px solid var(--border-2);
    border-radius: var(--r-sm);
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.25);
    max-height: 220px;
    overflow-y: auto;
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
