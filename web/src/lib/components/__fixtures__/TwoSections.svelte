<script lang="ts">
  // Fixture de la prueba de barreras: una sección sana y otra que revienta con
  // el mismo `each_key_duplicate` que tumbó la web en producción.
  import SectionBoundary from '$lib/components/ui/SectionBoundary.svelte';

  let { items = ['a', 'a'] }: { items?: string[] } = $props();
</script>

<div class="probe">
  <SectionBoundary label="sana">
    <p data-section="healthy">viva</p>
  </SectionBoundary>

  <SectionBoundary label="rota">
    <ul data-section="doomed">
      {#each items as item (item)}
        <li>{item}</li>
      {/each}
    </ul>
  </SectionBoundary>
</div>
