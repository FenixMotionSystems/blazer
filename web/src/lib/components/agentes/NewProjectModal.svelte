<script lang="ts">
  import { onMount } from 'svelte';
  import { app, fetchProjects, enterProject } from '$lib/stores/app.svelte';
  import { serverFetch } from '$lib/stores/connection.svelte';
  import { copyFor } from '$lib/i18n';

  const copy = $derived(copyFor(app.locale));

  let name = $state('');
  let loading = $state(false);
  let error = $state<string | null>(null);
  let memoryChoice = $state<'new' | string>('new'); // 'new' or an existing slug
  let memoryTargets = $state<string[]>([]);
  let memoryOpen = $state(false);
  let memoryWrapEl: HTMLDivElement | undefined = $state();

  const memoryLabel = $derived(
    memoryChoice === 'new'
      ? copy.newMemory
      : memoryChoice
  );

  onMount(async () => {
    try {
      const res = await serverFetch('/api/projects/memory-targets');
      if (res.ok) memoryTargets = await res.json();
    } catch {
      memoryTargets = [];
    }
  });

  function selectMemory(value: string) {
    memoryChoice = value;
    memoryOpen = false;
  }

  function onMemoryWindowClick(e: MouseEvent) {
    if (memoryWrapEl && !memoryWrapEl.contains(e.target as Node)) {
      memoryOpen = false;
    }
  }

  $effect(() => {
    if (!memoryOpen) return;
    window.addEventListener('click', onMemoryWindowClick, true);
    return () => window.removeEventListener('click', onMemoryWindowClick, true);
  });

  async function handleSubmit(e: SubmitEvent) {
    e.preventDefault();
    const trimmed = name.trim();
    if (!trimmed || loading) return;

    loading = true;
    error = null;

    try {
      const res = await serverFetch('/api/projects', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ name: trimmed }),
      });

      if (!res.ok) {
        const data = await res.json().catch(() => ({}));
        error = data.error ?? `HTTP ${res.status}`;
        return;
      }

      const data = await res.json();

      if (memoryChoice !== 'new') {
        await serverFetch(`/api/projects/${data.slug}/memory/bind`, {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ target: memoryChoice }),
        });
      }

      fetchProjects();
      enterProject(data.slug);
      app.modal = null; // Close modal
    } catch (err) {
      error = String(err);
    } finally {
      loading = false;
    }
  }
</script>

<form class="project-modal-form" onsubmit={handleSubmit}>
  {#if error}
    <div class="error-banner">{error}</div>
  {/if}

  <label class="input-label">
    {copy.projectName ?? 'Nombre del proyecto'}
    <input
      type="text"
      bind:value={name}
      placeholder={copy.projectPlaceholder}
      required
      disabled={loading}
      autofocus
    />
  </label>

  <label class="input-label" for="memory-choice-btn">
    Memoria
    <div class="custom-select" bind:this={memoryWrapEl}>
      <button
        type="button"
        id="memory-choice-btn"
        class="custom-select-trigger"
        class:open={memoryOpen}
        disabled={loading}
        aria-haspopup="listbox"
        aria-expanded={memoryOpen}
        onclick={() => memoryOpen = !memoryOpen}
        onkeydown={(e) => { if (e.key === 'Escape') memoryOpen = false; }}
      >
        <span>{memoryLabel}</span>
        <svg class="chevron" viewBox="0 0 20 20" width="14" height="14" aria-hidden="true">
          <path d="M5 7l5 5 5-5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" />
        </svg>
      </button>
      {#if memoryOpen}
        <ul class="custom-select-list" role="listbox">
          <li role="option" aria-selected={memoryChoice === 'new'}>
            <button
              type="button"
              class="custom-select-option"
              class:selected={memoryChoice === 'new'}
              onclick={() => selectMemory('new')}
            >
              Nueva memoria
            </button>
          </li>
          {#each memoryTargets as target}
            <li role="option" aria-selected={memoryChoice === target}>
              <button
                type="button"
                class="custom-select-option"
                class:selected={memoryChoice === target}
                onclick={() => selectMemory(target)}
              >
                {target}
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  </label>

  <div class="form-actions">
    <button type="button" class="cancel-btn" onclick={() => app.modal = null} disabled={loading}>
      {copy.back ?? 'Volver'}
    </button>
    <button type="submit" class="submit-btn" disabled={loading || !name.trim()}>
      {loading ? copy.creating : copy.createProject}
    </button>
  </div>
</form>

<style>
  .project-modal-form {
    padding: 20px;
    display: flex;
    flex-direction: column;
    gap: 16px;
  }

  .error-banner {
    padding: 10px 12px;
    background: rgba(248, 113, 113, 0.1);
    border: 1px solid rgba(248, 113, 113, 0.25);
    border-radius: var(--r-sm);
    color: var(--red);
    font-size: 12.5px;
  }

  .input-label {
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: 12.5px;
    font-weight: 600;
    color: var(--text-2);
  }

  .input-label input {
    padding: 10px 12px;
    border-radius: var(--r-sm);
    border: 1px solid var(--border);
    background: var(--bg);
    color: var(--text);
    font-size: 13.5px;
    font-family: inherit;
    transition: border-color 0.18s ease;
  }

  .input-label input:focus {
    outline: none;
    border-color: var(--accent);
    box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 8%, transparent);
  }

  .custom-select {
    position: relative;
  }

  .custom-select-trigger {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 10px 12px;
    border-radius: var(--r-sm);
    border: 1px solid var(--border);
    background: var(--bg);
    color: var(--text);
    font-size: 13.5px;
    font-family: inherit;
    font-weight: 400;
    text-align: left;
    cursor: pointer;
    transition: border-color 0.18s ease;
  }

  .custom-select-trigger:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }

  .custom-select-trigger:focus,
  .custom-select-trigger.open {
    outline: none;
    border-color: var(--accent);
    box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 8%, transparent);
  }

  .custom-select-trigger .chevron {
    flex-shrink: 0;
    color: var(--text-2);
    transition: transform 0.15s ease;
  }

  .custom-select-trigger.open .chevron {
    transform: rotate(180deg);
  }

  .custom-select-list {
    position: absolute;
    top: calc(100% + 4px);
    left: 0;
    right: 0;
    z-index: 20;
    margin: 0;
    padding: 4px;
    list-style: none;
    max-height: 220px;
    overflow-y: auto;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.25);
  }

  .custom-select-option {
    width: 100%;
    padding: 8px 10px;
    border: none;
    border-radius: calc(var(--r-sm) - 2px);
    background: transparent;
    color: var(--text);
    font-size: 13.5px;
    font-family: inherit;
    font-weight: 400;
    text-align: left;
    cursor: pointer;
  }

  .custom-select-option:hover {
    background: var(--bg);
  }

  .custom-select-option.selected {
    color: var(--accent);
    font-weight: 600;
  }

  .form-actions {
    display: flex;
    justify-content: flex-end;
    gap: 10px;
    flex-wrap: wrap;
    margin-top: 8px;
  }

  .cancel-btn, .submit-btn {
    padding: 8px 16px;
    border-radius: var(--r-sm);
    font-size: 13px;
    font-weight: 500;
    cursor: pointer;
    font-family: inherit;
    transition: all 0.15s ease;
  }

  .cancel-btn {
    background: transparent;
    border: 1px solid var(--border);
    color: var(--text-2);
  }

  .cancel-btn:hover:not(:disabled) {
    background: var(--surface-2);
    color: var(--text);
  }

  .submit-btn {
    background: var(--accent);
    color: #fff;
    border: none;
  }

  .submit-btn:hover:not(:disabled) {
    filter: brightness(1.1);
    transform: translateY(-1px);
  }

  .submit-btn:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
</style>
