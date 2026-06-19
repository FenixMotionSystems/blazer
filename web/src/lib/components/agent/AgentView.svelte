<script lang="ts">
  import SwarmAgentPanel from './SwarmAgentPanel.svelte';
  import ComputerAgentPanel from './ComputerAgentPanel.svelte';
  import AgentBuilder from '$lib/components/agentes/AgentBuilder.svelte';
  import { app } from '$lib/stores/app.svelte';

  let activeTab = $state<'swarm' | 'computer'>('swarm');

  // When in an agent project, show the builder
  const activeProject = $derived(
    app.activeProjectSlug ? app.projects.find(p => p.slug === app.activeProjectSlug) ?? null : null
  );
  const showBuilder = $derived(app.mode === 'agent' && (app.showAgentBuilder || activeProject?.hasAgent));
</script>

<div class="agent-shell">
  <!-- Top Navigation -->
  <header class="agent-header">
    <div class="header-left">
      <div style="display: flex; align-items: center; gap: 8px;">
        {#if !app.sidebarOpen}
          <button class="icon-btn sidebar-toggle" aria-label="Toggle Sidebar" title="Toggle Sidebar" onclick={() => app.sidebarOpen = true}>
            <svg viewBox="0 0 16 16" fill="currentColor">
              <path fill-rule="evenodd" d="M2 3.5a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5z"/>
            </svg>
          </button>
        {/if}
        {#if showBuilder && activeProject}
          <h2 class="agent-title">{activeProject.agentName ?? activeProject.name}</h2>
        {:else}
          <h2 class="agent-title">Agent Control</h2>
        {/if}
      </div>
      <span class="agent-kicker">{showBuilder ? 'CONFIGURAR' : 'MISSION CONTROL'}</span>
    </div>

    {#if !showBuilder}
    <div class="agent-tabs">
      <button 
        class="agent-tab" 
        class:active={activeTab === 'swarm'} 
        onclick={() => activeTab = 'swarm'}
      >
        <svg viewBox="0 0 16 16" fill="currentColor" class="tab-icon">
          <path d="M8 0a8 8 0 1 0 0 16A8 8 0 0 0 8 0m0 2a6 6 0 1 1 0 12A6 6 0 0 1 8 2m-2 4a1 1 0 1 0 0 2 1 1 0 0 0 0-2m4 0a1 1 0 1 0 0 2 1 1 0 0 0 0-2m-2 3a2.5 2.5 0 0 0-2.3 1.5.5.5 0 0 0 .9.4A1.5 1.5 0 0 1 8 9.5a1.5 1.5 0 0 1 1.4.9.5.5 0 0 0 .9-.4A2.5 2.5 0 0 0 8 9"/>
        </svg>
        Multi-Workspace Lobby
      </button>
      <button 
        class="agent-tab" 
        class:active={activeTab === 'computer'} 
        onclick={() => activeTab = 'computer'}
      >
        <svg viewBox="0 0 16 16" fill="currentColor" class="tab-icon">
          <path d="M2.5 1A1.5 1.5 0 0 0 1 2.5v11A1.5 1.5 0 0 0 2.5 15h11a1.5 1.5 0 0 0 1.5-1.5v-11A1.5 1.5 0 0 0 13.5 1h-11zm.5 1h10a.5.5 0 0 1 .5.5v9a.5.5 0 0 1-.5.5H3a.5.5 0 0 1-.5-.5v-9A.5.5 0 0 1 3 2zm6 11.5a.5.5 0 1 1-1 0 .5.5 0 0 1 1 0z"/>
        </svg>
        Computer / Web Action
      </button>
    </div>
    {/if}
  </header>

  <!-- Panel Content -->
  <div class="agent-content">
    {#if showBuilder}
      <AgentBuilder />
    {:else if activeTab === 'swarm'}
      <SwarmAgentPanel />
    {:else}
      <ComputerAgentPanel />
    {/if}
  </div>
</div>

<style>
  .agent-shell {
    display: flex;
    flex-direction: column;
    height: 100vh;
    width: 100%;
    background: var(--bg);
  }

  .agent-header {
    flex-shrink: 0;
    height: 60px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 calc(24px + env(safe-area-inset-right, 0px)) 0 calc(24px + env(safe-area-inset-left, 0px));
    border-bottom: 1px solid var(--border);
    background: color-mix(in srgb, var(--bg) 60%, transparent);
    backdrop-filter: blur(12px);
    z-index: 10;
  }

  .sidebar-toggle {
    margin-right: 4px;
  }

  .icon-btn {
    width: 32px; height: 32px; background: transparent;
    border: 1px solid var(--border); color: var(--text-3);
    border-radius: var(--r-sm); cursor: pointer;
    display: flex; align-items: center; justify-content: center;
    transition: all 0.18s ease;
    flex-shrink: 0;
  }
  .icon-btn:hover {
    background: var(--surface-2); color: var(--text);
    border-color: rgba(155,135,255,0.3);
    transform: translateY(-1px);
  }
  .icon-btn svg { width: 14px; height: 14px; }

  .header-left {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .agent-title {
    font-size: 16px;
    font-weight: 600;
    color: var(--text);
  }

  .agent-kicker {
    font-size: 10px;
    font-weight: 700;
    letter-spacing: 0.1em;
    color: var(--accent);
    text-transform: uppercase;
  }

  .agent-tabs {
    display: flex;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 10px;
    padding: 3px;
    gap: 4px;
  }

  .agent-tab {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 14px;
    border-radius: 7px;
    border: none;
    background: transparent;
    color: var(--text-3);
    font-size: 12px;
    font-weight: 500;
    font-family: inherit;
    cursor: pointer;
    transition: all 0.2s ease;
  }

  .agent-tab:hover {
    color: var(--text-2);
  }

  .agent-tab.active {
    background: color-mix(in srgb, var(--accent) 15%, transparent);
    color: var(--accent);
    box-shadow: 0 1px 3px rgba(0,0,0,0.1);
  }

  .tab-icon {
    width: 14px;
    height: 14px;
  }

  .agent-content {
    flex: 1;
    min-height: 0;
    position: relative;
    overflow: hidden;
  }
</style>
