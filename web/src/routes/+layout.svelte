<script lang="ts">
  import '../app.css';
  import { onMount } from 'svelte';
  import { updated } from '$app/state';
  import { app, loadChatSession } from '$lib/stores/app.svelte';
  import { conn, isServerMode } from '$lib/stores/connection.svelte';
  import { requestLoadSession } from '$lib/stores/ws.svelte';
  import { restoreSessionModel } from '$lib/stores/modelSelection.svelte';
  import { openSessionFromLocation, startNotificationBridge, startNotificationPresence, syncPresence } from '$lib/stores/notifications.svelte';
  import { APP_HOST } from '$lib/runtime';
  import { design } from '$lib/stores/design.svelte';
  import { accentFor, fontStepCss } from '$lib/design';
  import { isStaleChunkError, reloadForStaleClient } from '$lib/staleClient';
  import Toasts from '$lib/components/ui/Toasts.svelte';

  // Apply theme class and lang to <html> reactively
  $effect(() => {
    document.documentElement.className = app.theme === 'light' ? 'light' : '';
    document.documentElement.lang = app.locale;
  });

  // Apply design preferences (accent follows the theme) to <html> reactively
  $effect(() => {
    const root = document.documentElement;
    root.style.setProperty('--accent', accentFor(design, app.theme === 'light' ? 'light' : 'dark'));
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

  $effect(() => {
    if (updated.current) reloadOnce();
  });

  onMount(() => {
    const stopPresence = startNotificationPresence();
    const stopBridge = startNotificationBridge();

    // A notice for a chat on the server asks the tab that owns the socket to
    // bind it before the pane shows the transcript.
    const onOpenChat = (event: Event) => {
      const id = (event as CustomEvent<{ id?: string }>).detail?.id;
      if (!id) return;
      app.activeRemoteId = null;
      void restoreSessionModel(id);
      if (APP_HOST === 'web' && isServerMode(conn.config)) requestLoadSession(id);
      else loadChatSession(id);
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

<slot />
<Toasts />
