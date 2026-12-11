<script lang="ts">
  import '../app.css';
  import { onMount } from 'svelte';
  import { page, updated } from '$app/state';
  import { goto } from '$app/navigation';
  import Sidebar from '$lib/components/Sidebar.svelte';
  import ChatView from '$lib/components/chat/ChatView.svelte';
  import SectionBoundary from '$lib/components/ui/SectionBoundary.svelte';
  import RemoteSessionView from '$lib/components/RemoteSessionView.svelte';
  import CoderView from '$lib/components/coder/CoderView.svelte';
  import Modal from '$lib/components/ui/Modal.svelte';
  import AuthGate from '$lib/components/auth/AuthGate.svelte';
  import Toasts from '$lib/components/ui/Toasts.svelte';
  import { app } from '$lib/stores/app.svelte';
  import { auth, refreshAuthGate } from '$lib/stores/auth.svelte';
  import { conn } from '$lib/stores/connection.svelte';
  import { openSessionFromLocation, startNotificationBridge, startNotificationPresence, syncPresence } from '$lib/stores/notifications.svelte';
  import { applyView, openConversation } from '$lib/navigate';
  import { parseRoute, routeFor, sameView, shouldReplace, viewFromState, type View } from '$lib/routes';
  import { isSettingsSection } from '$lib/settingsSections';
  import { design } from '$lib/stores/design.svelte';
  import { fontStepCss } from '$lib/design';
  import { themeAccent, themeClassName } from '$lib/theme';
  import { isStaleChunkError, reloadForStaleClient } from '$lib/staleClient';
  import { chatIdOutsideTheTab } from '$lib/temporaryChatResume';
  import { syncModelFavorites } from '$lib/stores/modelFavorites.svelte';

  let { children } = $props();

  // Apply theme class and lang to <html> reactively. `dark` is the base sheet,
  // so it carries no class; `fenix` is dark plus its own palette (app.css).
  $effect(() => {
    document.documentElement.className = themeClassName(app.theme);
    document.documentElement.lang = app.locale;
  });

  // Apply design preferences (accent follows the theme) to <html> reactively.
  // Fénix has an accent of its own: the red one, whatever Diseño says.
  $effect(() => {
    const root = document.documentElement;
    root.style.setProperty('--accent', themeAccent(design, app.theme));
    root.style.setProperty('--font-step', fontStepCss(design));
    root.dataset.answerStyle = design.answerStyle;
    root.dataset.modelPlacement = design.modelPlacement;
  });

  // A redeploy deletes the hashed chunks this tab was built against. Reload
  // (once per cooldown, see staleClient.ts) instead of dying on a dead import.
  const reloadOnce = () => reloadForStaleClient(sessionStorage, Date.now(), () => location.reload());

  // Tell the server which session this tab has open and in front, so a push
  // does not repeat what the pane is already showing. The visibility listener
  // and the heartbeat live in the notifications store.
  $effect(() => {
    void [app.mode, app.activeChatId, app.activeRemoteId, app.activeJobId, conn.status, conn.config.mode];
    syncPresence();
  });

  // The starred models belong to the person, not to this browser (lote 206,
  // decision 5.3): once the server is up, this tab takes its list — or hands
  // over the one it remembers, the first time. The store answers once per tab;
  // a server that is not there leaves the cache in place.
  $effect(() => {
    if (conn.status !== 'connected') return;
    void syncModelFavorites();
  });

  $effect(() => {
    if (updated.current) reloadOnce();
  });

  // ── The address bar, and the app ─────────────────────────────────────────
  //
  // Every view has a real address (`/chat/<id>`, `/ajustes/<sección>`,
  // `/coder/<id>`): until lote 157 the whole app lived in `/`, so «Atrás» left
  // Blazer and a reload started over. The bridge is one place and it runs both
  // ways — a pathname the app did not write is applied to it (a reload, a
  // shared link, «Atrás»), and what the app shows writes the pathname.
  //
  // `written` is the last address both sides agreed on. A pathname equal to it
  // needs no applying (the app just wrote it); a state whose address equals it
  // needs no navigating (the address just said so). Without that agreement the
  // two halves would answer each other forever.
  let written: string | null = null;

  /** What the app is showing right now, as a route would say it. */
  function currentView(): View {
    const asked = app.modal?.type === 'settings' ? app.modal.section : undefined;
    return viewFromState({
      mode: app.mode,
      // A temporary conversation has no address: it dies with the tab, so
      // naming it in the bar only gives the next reload an id to open — and the
      // next temporary a transcript to write into (design 09-12).
      activeChatId: chatIdOutsideTheTab({
        activeChatId: app.activeChatId,
        incognito: app.incognito,
        sessions: app.chatSessions,
      }),
      activeJobId: app.activeJobId,
      activeRemoteId: app.activeRemoteId,
      settingsSection:
        app.modal?.type === 'settings'
          ? asked && isSettingsSection(asked) ? asked : null
          : undefined,
    });
  }

  // URL → app.
  $effect(() => {
    const pathname = page.url.pathname;
    if (pathname === written) return;
    written = pathname;
    const wanted = parseRoute(pathname);
    // Coming back to what is already open is not a reason to load it again.
    if (sameView(wanted, currentView())) return;
    applyView(wanted);
  });

  // App → URL.
  $effect(() => {
    const pathname = page.url.pathname;
    const view = currentView();
    const target = routeFor(view);
    if (target === written) return;
    written = target;
    if (target === pathname) return;
    void goto(target, {
      replace: shouldReplace(parseRoute(pathname), view),
      // Every view keeps its own scroll; a navigation here is not a page load.
      reset: false,
    });
  });

  // Who is this? Fails open (see the auth store), so it decides between the
  // setup/login screen and the app and nothing else.
  $effect(() => {
    void refreshAuthGate();
  });

  let viewportWidth = $state(typeof window === 'undefined' ? 1600 : window.innerWidth);
  let sidebarAutoCollapsed = false;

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

  onMount(() => {
    const stopPresence = startNotificationPresence();
    const stopBridge = startNotificationBridge();

    // A notice for a chat on the server asks the tab that owns the socket to
    // bind it before the pane shows the transcript. Opening it is a step in the
    // history like any other: the bridge above writes the address.
    const onOpenChat = (event: Event) => {
      const id = (event as CustomEvent<{ id?: string }>).detail?.id;
      if (!id) return;
      openConversation(id);
    };
    window.addEventListener('blazer:open-chat', onOpenChat);

    // A click on a push notification lands here with `?session=…`.
    openSessionFromLocation();

    // Vite fires this when a lazy chunk fails to load; preventing default keeps
    // its rethrow out of the console — the reload is the handling.
    const onPreloadError = (event: Event) => {
      event.preventDefault();
      reloadOnce();
    };
    // Same failure surfacing as an unhandled rejection on non-Vite paths.
    const onUnhandledRejection = (event: PromiseRejectionEvent) => {
      if (isStaleChunkError(String(event.reason?.message ?? event.reason ?? ''))) reloadOnce();
    };
    window.addEventListener('vite:preloadError', onPreloadError);
    window.addEventListener('unhandledrejection', onUnhandledRejection);
    return () => {
      stopPresence();
      stopBridge();
      window.removeEventListener('blazer:open-chat', onOpenChat);
      window.removeEventListener('vite:preloadError', onPreloadError);
      window.removeEventListener('unhandledrejection', onUnhandledRejection);
    };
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

    <!-- Las páginas no pintan nada: la app es el armazón y las vistas viven
         aquí, montadas, para que cambiar de dirección no tire lo que había
         dentro (el borrador del cuadro, el scroll, un canvas abierto). Una
         página de error de SvelteKit es lo único que aterriza en este hueco. -->
    {@render children()}
  </main>
</div>

<Modal />
<Toasts />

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
