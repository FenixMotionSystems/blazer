<script lang="ts">
  import '../app.css';
  import { app } from '$lib/stores/app.svelte';

  // Apply theme class to <html> reactively
  $effect(() => {
    document.documentElement.className = app.theme === 'light' ? 'light' : '';
  });
</script>

<slot />
