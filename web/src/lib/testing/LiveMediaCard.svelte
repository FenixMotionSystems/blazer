<script lang="ts">
  import GeneratedMedia from '$lib/components/chat/GeneratedMedia.svelte';
  import { liveMedia } from './liveMediaProbe.svelte';

  // Test support, not a screen: the media card with props that change after
  // mounting, so the nebula-to-picture transition can be exercised.
</script>

<GeneratedMedia
  tool={liveMedia.tool}
  args={liveMedia.args}
  output={liveMedia.output}
  status={liveMedia.status}
/>
