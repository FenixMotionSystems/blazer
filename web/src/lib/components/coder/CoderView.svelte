<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import JobForm    from './JobForm.svelte';
  import Pipeline   from './Pipeline.svelte';
  import AgentLog   from './AgentLog.svelte';

  const activeJob = $derived(
    app.coderJobs.find(j => j.id === app.activeJobId) ?? null
  );
</script>

<div class="coder-view">
  <!-- Subtle dot-grid decoration — differentiates coder mode visually -->
  <div class="dot-grid" aria-hidden="true"></div>

  <!-- Top accent line — thin laser-scan gradient -->
  <div class="accent-line" aria-hidden="true"></div>

  {#if app.coderState === 'idle' || !activeJob}
    <div class="idle-wrap">
      <JobForm />
    </div>
  {:else}
    <div class="running-wrap">
      <Pipeline job={activeJob} />
      <AgentLog job={activeJob} />
    </div>
  {/if}
</div>

<style>
.coder-view {
  display: flex; flex-direction: column;
  height: 100%; overflow: hidden;
  background: var(--bg);
  position: relative;
}

/* Dot grid — radial-gradient trick, pure CSS, zero JS */
.dot-grid {
  position: absolute; inset: 0;
  background-image: radial-gradient(circle, rgba(155,135,255,0.18) 1.5px, transparent 1.5px);
  background-size: 20px 20px;
  pointer-events: none; z-index: 0;
}

/* Accent line across the top */
.accent-line {
  position: absolute; top: 0; left: 0; right: 0; height: 1px;
  background: linear-gradient(
    to right,
    transparent 0%,
    rgba(155,135,255,0.5) 20%,
    rgba(196,181,253,0.85) 50%,
    rgba(155,135,255,0.5) 80%,
    transparent 100%
  );
  pointer-events: none; z-index: 1;
}

/* Corner accent glows — subtle ambient colour in idle state */
.coder-view::before {
  content: ''; position: absolute; inset: 0;
  background:
    radial-gradient(ellipse 420px 260px at 50% 110%, rgba(155,135,255,0.05) 0%, transparent 70%);
  pointer-events: none; z-index: 0;
}

.idle-wrap {
  flex: 1; overflow-y: auto; position: relative; z-index: 2;
  display: flex; align-items: flex-start; justify-content: center;
  padding: 44px 32px;
}

.running-wrap {
  flex: 1; display: flex; overflow: hidden; position: relative; z-index: 2;
}
</style>
