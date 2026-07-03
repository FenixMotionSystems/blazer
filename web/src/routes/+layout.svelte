<script lang="ts">
  import '../app.css';
  import { app } from '$lib/stores/app.svelte';

  // Apply theme class and lang to <html> reactively
  $effect(() => {
    document.documentElement.className = app.theme === 'light' ? 'light' : '';
    document.documentElement.lang = app.locale;
  });
</script>

<slot />
