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

  onMount(async () => {
    try {
      const res = await serverFetch('/api/projects/memory-targets');
      if (res.ok) memoryTargets = await res.json();
    } catch {
      memoryTargets = [];
    }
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
      placeholder={app.locale === 'en' ? 'e.g. My Awesome App' : 'ej. Mi Gran Aplicación'}
      required
      disabled={loading}
      autofocus
    />
  </label>

  <label class="input-label" for="memory-choice">
    Memoria
    <select id="memory-choice" bind:value={memoryChoice} disabled={loading}>
      <option value="new">Nueva memoria</option>
      {#each memoryTargets as target}
        <option value={target}>{target}</option>
      {/each}
    </select>
  </label>

  <div class="form-actions">
    <button type="button" class="cancel-btn" onclick={() => app.modal = null} disabled={loading}>
      {copy.back ?? 'Volver'}
    </button>
    <button type="submit" class="submit-btn" disabled={loading || !name.trim()}>
      {loading ? (app.locale === 'en' ? 'Creating…' : 'Creando…') : (copy.createProject ?? 'Crear proyecto')}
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
    box-shadow: 0 0 0 2px rgba(155, 135, 255, 0.08);
  }

  .form-actions {
    display: flex;
    justify-content: flex-end;
    gap: 10px;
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
