<script lang="ts">
  // Renders a provider logo from models.dev, falling back to a generic chip glyph
  // when the SVG 404s or the id has no known logo.
  let { id, size = 18 }: { id: string; size?: number } = $props();
  let failed = $state(false);
  const src = $derived(`https://models.dev/logos/${id.trim().toLowerCase()}.svg`);
</script>

{#if failed || !id?.trim()}
  <span class="logo-fallback" style="width:{size}px;height:{size}px;font-size:{size * 0.6}px;">
    {(id?.trim()?.[0] ?? '?').toUpperCase()}
  </span>
{:else}
  <img
    class="logo-img"
    {src}
    alt=""
    width={size}
    height={size}
    onerror={() => (failed = true)}
  />
{/if}

<style>
  .logo-img { border-radius: 4px; object-fit: contain; display: block; }
  .logo-fallback {
    display: inline-flex; align-items: center; justify-content: center;
    border-radius: 4px; background: var(--surface-2); color: var(--text-3);
    font-weight: 600;
  }
</style>
