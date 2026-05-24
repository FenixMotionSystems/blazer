<script lang="ts">
  import Sidebar      from '$lib/components/Sidebar.svelte';
  import ChatView     from '$lib/components/chat/ChatView.svelte';
  import CoderView    from '$lib/components/coder/CoderView.svelte';
  import SettingsView from '$lib/components/settings/SettingsView.svelte';
  import AgentView    from '$lib/components/agent/AgentView.svelte';
  import Modal        from '$lib/components/ui/Modal.svelte';
  import { app } from '$lib/stores/app.svelte';
</script>

<div class="app">
  <Sidebar />

  <main class="main">
    <div class="view" class:active={app.mode === 'chat'}>
      <ChatView />
    </div>
    <div class="view" class:active={app.mode === 'coder'}>
      <CoderView />
    </div>
    <div class="view" class:active={app.mode === 'agent'}>
      <AgentView />
    </div>
    <div class="view" class:active={app.mode === 'settings'}>
      <SettingsView />
    </div>
  </main>
</div>

<Modal />

<style>
  .app {
    display: flex;
    height: 100vh;
    overflow: hidden;
  }

  .main {
    flex: 1;
    min-width: 0;
    position: relative;
    overflow: hidden;
  }

  .view {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    opacity: 0;
    pointer-events: none;
    transition: opacity 0.15s ease;
  }

  .view.active {
    opacity: 1;
    pointer-events: all;
  }
</style>
