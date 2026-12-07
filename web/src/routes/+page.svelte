<script lang="ts">
  import Sidebar      from '$lib/components/Sidebar.svelte';
  import ChatView     from '$lib/components/chat/ChatView.svelte';
  import SectionBoundary from '$lib/components/ui/SectionBoundary.svelte';
  import RemoteSessionView from '$lib/components/RemoteSessionView.svelte';
  import CoderView    from '$lib/components/coder/CoderView.svelte';
  import Modal        from '$lib/components/ui/Modal.svelte';
  import AuthGate     from '$lib/components/auth/AuthGate.svelte';
  import { app } from '$lib/stores/app.svelte';
  import { auth, refreshAuthGate } from '$lib/stores/auth.svelte';

  let viewportWidth = $state(typeof window === 'undefined' ? 1600 : window.innerWidth);
  let sidebarAutoCollapsed = false;

  // Decide setup/login/authed before showing the app. Fails open (see auth store)
  // so legacy/unreachable servers and manually-pasted tokens still work.
  $effect(() => {
    void refreshAuthGate();
  });

  $effect(() => {
    if (typeof window === 'undefined') return;
    const onResize = () => { viewportWidth = window.innerWidth; };
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  });

  $effect(() => {
    const canvasActive = app.mode === 'chat' && Boolean(app.canvas?.active);
    const shouldCollapse = canvasActive && viewportWidth < 1500;
    if (shouldCollapse && app.sidebarOpen) {
      app.sidebarOpen = false;
      sidebarAutoCollapsed = true;
    } else if (!shouldCollapse && sidebarAutoCollapsed && !app.sidebarOpen) {
      app.sidebarOpen = true;
      sidebarAutoCollapsed = false;
    } else if (!shouldCollapse) {
      sidebarAutoCollapsed = false;
    }
  });
</script>

{#if auth.gate === 'setup' || auth.gate === 'login'}
  <AuthGate />
{/if}

<div class="app" class:canvas-active={app.mode === 'chat' && Boolean(app.canvas?.active)}>
  <Sidebar />

  <main class="main">
    <div class="view" class:active={app.mode === 'chat'}>
      <!-- El panel de chat en su barrera: un mensaje o una lista mal formada
           deja «Algo ha fallado en esta sección» dentro del panel, con la
           barra lateral y el resto de la app todavía en pie. -->
      <SectionBoundary label="panel de chat">
        <ChatView />
      </SectionBoundary>
    </div>
    <div class="view" class:active={app.mode === 'coder'}>
      {#if app.activeRemoteId}
        <RemoteSessionView />
      {:else}
        <CoderView />
      {/if}
    </div>
  </main>
</div>

<Modal />

<style>
  .app {
    display: flex;
    height: 100svh;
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
