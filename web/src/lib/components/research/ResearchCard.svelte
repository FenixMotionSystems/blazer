<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import { copyFor } from '$lib/i18n';
  import { renderInlineMarkdown } from '$lib/markdown';
  import { app, openResearchCanvas, reportFromMessages } from '$lib/stores/app.svelte';
  import { answerResearchGate } from '$lib/stores/ws.svelte';
  import { downloadBaseName } from '$lib/downloadName';

  let {
    card,
    compact = true,
  }: {
    card: NonNullable<typeof app.researchCard>;
    compact?: boolean;
  } = $props();

  const copy = $derived(copyFor(app.locale));

  let elapsedNow = $state(0);
  let timer: ReturnType<typeof setInterval> | undefined;

  // Seconds since the LAST phase update, not since this component mounted.
  //
  // `elapsedS` on a phase is already measured from the run's start by the
  // server, so adding a counter that runs from mount counts the same stretch
  // twice — and it never reset between cards, so a second research run in the
  // same session started its clock wherever the first one left off.
  let lastPhaseCount = $state(0);
  $effect(() => {
    const count = card.phases.length;
    // Track the card too: a new run reuses this component with a fresh card.
    void card.canvasRef;
    if (count !== lastPhaseCount) {
      lastPhaseCount = count;
      elapsedNow = 0;
    }
  });

  $effect(() => {
    if (card.state === 'done') {
      if (timer) clearInterval(timer);
      return;
    }
    timer = setInterval(() => { elapsedNow += 1; }, 1000);
    return () => { if (timer) clearInterval(timer); };
  });

  function fmtElapsed(sec: number): string {
    const m = Math.floor(sec / 60);
    const s = sec % 60;
    return m > 0 ? `${m}m ${s}s` : `${s}s`;
  }

  const tailPhases = $derived(card.phases.filter((p) => p.summary.trim().length > 0).slice(-3));
  const elapsed = $derived(
    card.phases.length > 0
      ? card.phases[card.phases.length - 1].elapsedS + elapsedNow
      : elapsedNow
  );

  function downloadReport(): void {
    const report = reportFromMessages();
    if (!report) return;
    const blob = new Blob([report], { type: 'text/markdown;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    // Was a hardcoded 'informe.md', so a folder of downloaded research all
    // collided on one name. The report knows its own title; accents fold to
    // their base letter rather than to dashes (see downloadName.ts).
    a.download = `${downloadBaseName(card.reportTitle, 'informe')}.md`;
    a.click();
    URL.revokeObjectURL(url);
  }
</script>

<div class="research-card" class:done={card.state === 'done'} class:plan={card.state === 'plan'}>
  {#if card.state === 'plan'}
    <div class="rc-head">
      <span class="rc-badge"><Icon name="note" size={13} /> {copy.researchPlanProposed}</span>
    </div>
    {#if card.steps.length > 0}
      <ul class="rc-steps">
        {#each card.steps as step (step.text)}
          <li class="rc-step"><span class="rc-box"></span>{@html renderInlineMarkdown(step.text)}</li>
        {/each}
      </ul>
    {:else}
      <p class="rc-plan">{card.planSummary || copy.researchPlanReview}</p>
    {/if}
    <div class="rc-actions">
      <button class="rc-btn primary" onclick={() => answerResearchGate('Aceptar')}>✓ {copy.acceptPlan}</button>
      <button class="rc-btn danger" onclick={() => answerResearchGate('Rechazar')}>✕ {copy.rejectPlan}</button>
      <button class="rc-btn" onclick={() => openResearchCanvas(card)}>{copy.moreDetails}</button>
    </div>
    <div class="rc-hint">{copy.researchGateHint}</div>
  {:else if card.state === 'running'}
    <div class="rc-head">
      <span class="rc-badge running"><Icon name="timer" size={13} /> {fmtElapsed(elapsed)}</span>
      <span class="rc-badge">{copy.toolCallsLabel}: {card.stats.toolCalls}/{card.stats.budget}</span>
      <span class="rc-badge">{copy.sourcesLabel}: {card.stats.sources}</span>
      <button class="rc-btn inline" onclick={() => openResearchCanvas(card)}>{copy.openInCanvas}</button>
    </div>
    {#if card.steps.length > 0}
      <ul class="rc-steps">
        {#each card.steps as step (step.text)}
          <li class="rc-step" class:ticked={step.done}>
            <span class="rc-box" class:checked={step.done}>{step.done ? '✓' : ''}</span>{@html renderInlineMarkdown(step.text)}
          </li>
        {/each}
      </ul>
    {/if}
    <button class="rc-phases" type="button" onclick={() => openResearchCanvas(card)}>
      {#each tailPhases as phase (phase.label + phase.elapsedS)}
        <div class="rc-phase">
          <span class="rc-icon">{phase.icon}</span>
          <span class="rc-phase-text">{phase.summary}</span>
          {#if phase.status === 'active'}<span class="rc-spinner"></span>{/if}
        </div>
      {/each}
      {#if tailPhases.length === 0}
        <div class="rc-phase dim">{copy.researchPlanning}</div>
      {/if}
    </button>
  {:else}
    <div class="rc-head">
      <span class="rc-badge done">✓ {copy.researchDone}</span>
      <span class="rc-badge">{copy.sourcesLabel}: {card.stats.sources}</span>
    </div>
    {#if card.reportTitle}<div class="rc-title">{card.reportTitle}</div>{/if}
    {#if card.takeaway}<p class="rc-takeaway">{card.takeaway}</p>{/if}
    <div class="rc-actions">
      <button class="rc-btn primary" onclick={() => openResearchCanvas(card)}><Icon name="file" size={14} /> {copy.viewReport}</button>
      <button class="rc-btn" onclick={downloadReport}>⬇ {copy.downloadMd}</button>
    </div>
  {/if}
</div>

<style>
.research-card {
  border: 1px solid color-mix(in srgb, var(--accent) 35%, transparent);
  background: linear-gradient(135deg, color-mix(in srgb, var(--accent) 7%, transparent), color-mix(in srgb, var(--accent) 2%, transparent));
  border-radius: 12px;
  padding: 12px 14px;
  margin: 8px 0;
  max-width: min(560px, 100%);
  font-family: inherit;
}
.research-card.done {
  border-color: rgba(74,222,128,0.35);
  background: linear-gradient(135deg, rgba(74,222,128,0.06), rgba(74,222,128,0.02));
}
.rc-head { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; margin-bottom: 8px; }
.rc-badge {
  font-size: 11px; font-weight: 600;
  padding: 3px 9px; border-radius: 999px;
  background: color-mix(in srgb, var(--accent) 14%, transparent); color: var(--accent);
  letter-spacing: 0.02em;
}
.rc-badge.running { background: rgba(96,165,250,0.14); color: var(--blue, #60a5fa); }
.rc-badge.done { background: rgba(74,222,128,0.14); color: var(--green, #4ade80); }
.rc-plan { margin: 0 0 10px; font-size: 13px; color: var(--text-2); line-height: 1.5; white-space: pre-wrap; }
.rc-title { font-size: 14px; font-weight: 700; color: var(--text); margin-bottom: 4px; }
.rc-takeaway { margin: 0 0 10px; font-size: 12.5px; color: var(--text-2); line-height: 1.5; }
.rc-actions { display: flex; gap: 7px; flex-wrap: wrap; }
.rc-btn {
  font-size: 12px; font-weight: 600; cursor: pointer;
  padding: 6px 12px; border-radius: 8px;
  background: var(--surface-2); border: 1px solid var(--border-2);
  color: var(--text-2); font-family: inherit; transition: all 0.15s;
}
.rc-btn:hover { border-color: var(--accent); color: var(--text); }
.rc-btn.primary { background: color-mix(in srgb, var(--accent) 16%, transparent); border-color: color-mix(in srgb, var(--accent) 45%, transparent); color: var(--accent); }
.rc-btn.danger { background: rgba(248,113,113,0.08); border-color: rgba(248,113,113,0.3); color: var(--red, #f87171); }
.rc-btn.inline { padding: 3px 9px; font-size: 11px; margin-left: auto; }
.rc-hint { margin-top: 8px; font-size: 11px; color: var(--text-3); font-style: italic; }
/* The three lines the card has room for are also the way into the full
   timeline — so they carry the click, and look like they do. */
.rc-phases {
  display: flex; flex-direction: column; gap: 5px;
  width: 100%; text-align: left; cursor: pointer;
  background: transparent; border: 1px solid transparent;
  border-radius: 8px; padding: 6px 8px; margin: 0;
  font-family: inherit; transition: background 0.15s, border-color 0.15s;
}
.rc-phases:hover { background: color-mix(in srgb, var(--accent) 7%, transparent); border-color: color-mix(in srgb, var(--accent) 22%, transparent); }

.rc-steps {
  list-style: none; margin: 0 0 10px; padding: 0;
  display: flex; flex-direction: column; gap: 6px;
}
.rc-step {
  display: flex; align-items: flex-start; gap: 8px;
  font-size: 12.5px; line-height: 1.45; color: var(--text-2);
}
.rc-step.ticked { color: var(--text-3); text-decoration: line-through; }
.rc-box {
  flex-shrink: 0; width: 14px; height: 14px; margin-top: 1px;
  border-radius: 4px; border: 1.5px solid var(--border-2);
  display: flex; align-items: center; justify-content: center;
  font-size: 9px; font-weight: 700; line-height: 1;
}
.rc-box.checked {
  background: rgba(74,222,128,0.16);
  border-color: rgba(74,222,128,0.5);
  color: var(--green, #4ade80);
}
.rc-phase {
  display: flex; align-items: center; gap: 8px;
  font-size: 12px; color: var(--text-2); line-height: 1.45;
}
.rc-phase.dim { color: var(--text-3); font-style: italic; }
.rc-icon { flex-shrink: 0; }
.rc-phase-text { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.rc-spinner {
  width: 10px; height: 10px; border-radius: 50%; flex-shrink: 0;
  border: 2px solid color-mix(in srgb, var(--accent) 25%, transparent); border-top-color: var(--accent);
  animation: rc-spin 0.7s linear infinite;
}
@keyframes rc-spin { to { transform: rotate(360deg); } }
</style>
