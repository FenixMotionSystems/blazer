<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import { app, fetchProjects } from '$lib/stores/app.svelte';
  import { serverFetch } from '$lib/stores/connection.svelte';
  import { copyFor } from '$lib/i18n';

  const copy = $derived(copyFor(app.locale));

  let name = $state('');
  let loading = $state(false);
  let error = $state<string | null>(null);

  function selectExistingProject(slug: string) {
    app.pendingAgentCreate = true;
    app.modal = { type: 'agentProject', slug };
  }

  async function handleCreateNewProject(e: SubmitEvent) {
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
      fetchProjects();
      app.pendingAgentCreate = true;
      app.modal = { type: 'agentProject', slug: data.slug };
    } catch (err) {
      error = String(err);
    } finally {
      loading = false;
    }
  }
</script>

<div class="unbound-agent-modal">
  {#if error}
    <div class="error-banner">{error}</div>
  {/if}

  <div class="section-title">Asociar a proyecto existente</div>
  {#if app.projects.length === 0}
    <p class="empty-text">No tienes proyectos creados todavía.</p>
  {:else}
    <div class="project-grid">
      {#each app.projects as proj}
        <button class="project-btn" onclick={() => selectExistingProject(proj.slug)}>
          <span class="icon"><Icon name="folder-open" size={16} /></span>
          <span class="name">{proj.name}</span>
        </button>
      {/each}
    </div>
  {/if}

  <div class="divider">
    <span>O</span>
  </div>

  <form class="new-project-inline" onsubmit={handleCreateNewProject}>
    <div class="section-title">Crear un nuevo proyecto</div>
    <label class="input-label">
      Nombre del proyecto
      <div class="input-group">
        <input
          type="text"
          bind:value={name}
          placeholder={copy.projectPlaceholder}
          required
          disabled={loading}
        />
        <button type="submit" class="submit-btn" disabled={loading}>
          {loading ? 'Creando...' : 'Crear proyecto'}
        </button>
      </div>
    </label>
  </form>
</div>

<style>
  .unbound-agent-modal {
    display: flex;
    flex-direction: column;
    gap: 20px;
    padding: 16px;
  }

  .section-title {
    font-size: 13.5px;
    font-weight: 600;
    color: var(--text);
    margin-bottom: 8px;
  }

  .empty-text {
    font-size: 12px;
    color: var(--text-3);
    margin: 0;
  }

  .project-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(140px, 1fr));
    gap: 8px;
    max-height: 160px;
    overflow-y: auto;
  }

  .project-btn {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 10px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: 8px;
    color: var(--text);
    font-size: 12.5px;
    cursor: pointer;
    text-align: left;
    transition: all 0.15s ease;
  }

  .project-btn:hover {
    background: var(--surface-3);
    border-color: var(--accent);
  }

  .divider {
    display: flex;
    align-items: center;
    text-align: center;
    color: var(--text-3);
    font-size: 11px;
    font-weight: 500;
  }

  .divider::before,
  .divider::after {
    content: '';
    flex: 1;
    border-bottom: 1px solid var(--border-2);
  }

  .divider span {
    padding: 0 10px;
  }

  .input-label {
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: 12px;
    color: var(--text-2);
  }

  .input-group {
    display: flex;
    gap: 8px;
  }

  .input-group input {
    flex: 1;
    padding: 10px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: 8px;
    color: var(--text);
    font-size: 13px;
  }

  .submit-btn {
    padding: 0 16px;
    background: var(--accent);
    color: white;
    border: none;
    border-radius: 8px;
    font-size: 12.5px;
    font-weight: 500;
    cursor: pointer;
    transition: background 0.15s;
  }

  .submit-btn:hover {
    background: var(--accent-hover, var(--accent));
    opacity: 0.9;
  }

  .error-banner {
    padding: 8px 12px;
    background: rgba(239, 68, 68, 0.15);
    border: 1px solid var(--red);
    border-radius: 6px;
    color: var(--red);
    font-size: 12.5px;
  }
</style>
