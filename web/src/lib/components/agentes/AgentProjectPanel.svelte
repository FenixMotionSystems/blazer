<script lang="ts">
  import { app, fetchProjects } from '$lib/stores/app.svelte';

  let { slug }: { slug: string } = $props();

  const project = $derived(app.projects.find((p) => p.slug === slug) ?? null);

  let showCreateForm = $state(false);

  import { agentPanelEmptyStateVisible } from '$lib/agentProjectPanel';
  const showEmptyState = $derived(agentPanelEmptyStateVisible(project, showCreateForm));

  import { onMount } from 'svelte';
  onMount(() => {
    if (app.projects.length === 0) fetchProjects();
  });
</script>

<div class="agent-project-panel">
  {#if showEmptyState}
    <div class="panel-empty-state">
      <div class="empty-icon">🤖</div>
      <p class="empty-title">No hay agente configurado</p>
      <p class="empty-hint">Este proyecto funciona como un chat normal. Crea un agente si quieres darle instrucciones, herramientas y conocimiento propios.</p>
      <button class="create-agent-btn" onclick={() => showCreateForm = true}>
        + Crear agente
      </button>
    </div>
  {:else}
    <p>TODO: full builder mounts here (Task 2)</p>
  {/if}
</div>

<style>
  .agent-project-panel {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 400px;
  }
  .panel-empty-state {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 10px;
    padding: 40px 24px;
    text-align: center;
  }
  .empty-icon { font-size: 32px; opacity: 0.6; }
  .empty-title { font-size: 15px; font-weight: 600; color: var(--text); margin: 0; }
  .empty-hint { font-size: 13px; color: var(--text-3); max-width: 360px; margin: 0; line-height: 1.5; }
  .create-agent-btn {
    margin-top: 10px;
    padding: 9px 20px;
    border-radius: var(--r-sm);
    background: var(--accent);
    color: #fff;
    border: none;
    font-size: 13px;
    font-weight: 600;
    cursor: pointer;
    font-family: inherit;
  }
  .create-agent-btn:hover { filter: brightness(1.1); }
</style>
