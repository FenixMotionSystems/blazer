<script lang="ts">
  import '../app.css';
  import { onMount } from 'svelte';
  import { updated } from '$app/state';
  import { app } from '$lib/stores/app.svelte';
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

  $effect(() => {
    if (updated.current) reloadOnce();
  });

  onMount(() => {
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
      window.removeEventListener('vite:preloadError', onPreloadError);
      window.removeEventListener('unhandledrejection', onUnhandledRejection);
    };
  });
</script>

<slot />
<Toasts />
