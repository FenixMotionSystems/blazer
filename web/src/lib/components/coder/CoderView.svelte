<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import { conn, isServerMode as isServerConnectionMode } from '$lib/stores/connection.svelte';
  import ModelSelector from '$lib/components/ModelSelector.svelte';
  import JobForm    from './JobForm.svelte';
  import Pipeline   from './Pipeline.svelte';
  import ChatPane   from '$lib/components/chat/ChatPane.svelte';
  import { createCoderJobController } from '$lib/chat/coderController.svelte';
  import { coderIsCompacting } from '$lib/chat/coderMessages';
  import { coderPaneFor } from '$lib/coderView';
  import { pieceBlocker, pieceLabel } from '$lib/pieces';
  import GithubModal from './GithubModal.svelte';
  import { copyFor } from '$lib/i18n';

  const copy = $derived(copyFor(app.locale));

  const activeJob = $derived(
    app.coderJobs.find(j => j.id === app.activeJobId) ?? null
  );

  // The tab stays reachable when the server has remote sessions but not the
  // coder lane (`caps.coder === false`), so this view has to say which part is
  // missing instead of offering a job form that cannot work.
  //
  // Since the pieces design (07-12, §5 step 2) the server also says *why* the
  // lane is not there. A runner that is addressed and down still reads as
  // `caps.coder === true`, and that is the case this had no words for: the
  // form opened and the job died at the clone. The piece's own state and
  // reason are what the locked pane says now.
  const coderPieceBlock = $derived(
    pieceBlocker(conn.caps.pieces, 'coder', copy as Record<string, string>)
  );
  const coderAvailable = $derived(
    isServerConnectionMode(conn.config)
      && (conn.status !== 'connected' || (conn.caps.coder && !coderPieceBlock))
  );

  // Which pane shows is decided by the job in front of you, never by whether a
  // turn is being written: see `coderView.ts`. A job that ends while you watch
  // it stays on screen with its result (or its error).
  const pane = $derived(coderPaneFor({ coderAvailable, activeJob }));

  const coderController = $derived(activeJob ? createCoderJobController(activeJob) : null);

  // Design point E (2026-09-28): the compaction ladder now notifies the
  // coder job's progress feed (`[compacting]` / `[compacted:...]`, coder.rs),
  // same as the TUI/web main chat — drive the same spinner line ChatPane
  // already shows for the main chat's compaction affordance.
  const coderCompacting = $derived(
    activeJob ? coderIsCompacting(activeJob.agentMessages) : false
  );

  // The job pipeline panel (second, coder-local sidebar) can be closed by the
  // user independently of the main app sidebar. Re-open it whenever a
  // (new/different) job becomes active so it never stays hidden by surprise.
  let pipelineOpen = $state(true);
  $effect(() => {
    void app.activeJobId;
    pipelineOpen = true;
  });

  const coderHint = $derived.by(() => {
    if (isServerConnectionMode(conn.config)) {
      const providerKind = conn.backend?.activeProviderKind?.trim();
      return providerKind
        ? `${copy.coderHintServerVia} ${providerKind}`
        : copy.coderHintServer;
    }
    return copy.coderHintDirect;
  });
</script>

<div class="coder-view">
  <!-- Subtle dot-grid decoration — differentiates coder mode visually -->
  <div class="dot-grid" aria-hidden="true"></div>

  <!-- Top accent line — thin laser-scan gradient -->
  <div class="accent-line" aria-hidden="true"></div>

  <div class="coder-topbar">
    {#if !app.sidebarOpen}
      <button class="icon-btn sidebar-toggle" aria-label={copy.toggleSidebar} title={copy.toggleSidebar} onclick={() => app.sidebarOpen = true}>
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path fill-rule="evenodd" d="M2 3.5a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5z"/>
        </svg>
      </button>
    {/if}
    {#if app.coderState === 'running' && activeJob && !pipelineOpen}
      <button class="icon-btn pipeline-toggle" aria-label={copy.showJobPanel} title={copy.showJobPanel} onclick={() => pipelineOpen = true}>
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path fill-rule="evenodd" d="M2 3.5a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5z"/>
        </svg>
      </button>
    {/if}
    <div class="coder-copy">
      <div class="coder-kicker">{copy.coder}</div>
      <div class="coder-title">{copy.autonomousCodingLane}</div>
      <div class="coder-subtitle">{coderHint}</div>
    </div>
    <ModelSelector tone="coder" />
  </div>

  {#if pane === 'locked'}
    <div class="idle-wrap">
      {#if coderPieceBlock}
        <!-- The piece that the coder cannot work without, with the reason the
             server gave. A job that is already open is not hidden behind this:
             `coderPaneFor` keeps it on screen. -->
        <div class="locked-card">
          <div class="locked-piece">
            {pieceLabel(coderPieceBlock.piece, app.locale)} · {coderPieceBlock.state}
          </div>
          <div class="locked-reason">{coderPieceBlock.detail}</div>
          <div class="locked-hint">{copy.piecesBlockedHint}</div>
        </div>
      {:else}
        <div class="locked-card">{copy.coderLocked}</div>
      {/if}
    </div>
  {:else if pane === 'form'}
    <div class="idle-wrap">
      <JobForm />
    </div>
  {:else if activeJob}
    <div class="running-wrap">
      {#if pipelineOpen}
        <Pipeline job={activeJob} onclose={() => pipelineOpen = false} />
      {/if}
      {#if coderController}
        <ChatPane controller={coderController} showAttachments={false} compacting={coderCompacting} />
      {/if}
    </div>
  {/if}

  <GithubModal />
</div>

<style>
.coder-view {
  display: flex; flex-direction: column;
  height: 100%; overflow: hidden;
  background: var(--bg);
  position: relative;
}

.coder-topbar {
  position: relative;
  z-index: 10;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  padding: 16px calc(24px + env(safe-area-inset-right, 0px)) 0 calc(24px + env(safe-area-inset-left, 0px));
}

/* On desktop the folded sidebar stays as a column of icons with its own
   unfold button, so this one would be a second copy of it. */
@media (min-width: 769px) {
  .sidebar-toggle { display: none; }
}
.sidebar-toggle, .pipeline-toggle {
  margin-right: 4px;
}

.icon-btn {
  width: 32px; height: 32px; background: transparent;
  border: 1px solid var(--border); color: var(--text-3);
  border-radius: var(--r-sm); cursor: pointer;
  display: flex; align-items: center; justify-content: center;
  transition: all 0.18s ease;
  flex-shrink: 0;
}
.icon-btn:hover {
  background: var(--surface-2); color: var(--text);
  border-color: color-mix(in srgb, var(--accent) 30%, transparent);
  transform: translateY(-1px);
}
.icon-btn svg { width: 14px; height: 14px; }

.coder-copy {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 3px;
}

.coder-kicker {
  font-size: 10px;
  text-transform: uppercase;
  letter-spacing: 0.12em;
  color: color-mix(in srgb, var(--accent) 72%, var(--text-3) 28%);
}

.coder-title {
  font-size: 16px;
  font-weight: 700;
  color: var(--text);
}

.coder-subtitle {
  font-size: 12.5px;
  color: var(--text-2);
}

/* Dot grid — radial-gradient trick, pure CSS, zero JS */
.dot-grid {
  position: absolute; inset: 0;
  background-image: radial-gradient(circle, color-mix(in srgb, var(--accent) 18%, transparent) 1.5px, transparent 1.5px);
  background-size: 20px 20px;
  pointer-events: none; z-index: 0;
}

/* Accent line across the top */
.accent-line {
  position: absolute; top: 0; left: 0; right: 0; height: 1px;
  background: linear-gradient(
    to right,
    transparent 0%,
    color-mix(in srgb, var(--accent) 50%, transparent) 20%,
    rgba(196,181,253,0.85) 50%,
    color-mix(in srgb, var(--accent) 50%, transparent) 80%,
    transparent 100%
  );
  pointer-events: none; z-index: 1;
}

/* Corner accent glows — subtle ambient colour in idle state */
.coder-view::before {
  content: ''; position: absolute; inset: 0;
  background:
    radial-gradient(ellipse 420px 260px at 50% 110%, color-mix(in srgb, var(--accent) 5%, transparent) 0%, transparent 70%);
  pointer-events: none; z-index: 0;
}

.idle-wrap {
  flex: 1; overflow-y: auto; position: relative; z-index: 2;
  display: flex; align-items: flex-start; justify-content: center;
  padding: 24px 32px 44px;
}

.locked-card {
  max-width: 420px;
  padding: 16px 18px;
  border: 1px solid var(--border);
  border-radius: var(--r-md, 10px);
  background: var(--surface);
  color: var(--text-2);
  font-size: 13px;
  line-height: 1.5;
}
/* The locked pane that names the piece which is missing (07-12, step 2). */
.locked-piece { color: var(--text); font-weight: 600; margin-bottom: 4px; }
.locked-reason { color: var(--red); font-size: 12.5px; word-break: break-word; }
.locked-hint { color: var(--text-3); font-size: 12px; margin-top: 6px; }

.running-wrap {
  flex: 1; display: flex; overflow: hidden; position: relative; z-index: 2;
  min-width: 0;
}

.running-wrap :global(.chat-pane) {
  flex: 1;
  min-width: 0;
}

@media (max-width: 780px) {
  .coder-topbar {
    flex-direction: column;
    align-items: stretch;
    padding: 14px 16px 0;
  }

  .idle-wrap {
    padding: 20px 16px 32px;
  }

  /* Pipeline caps its own width/height at this breakpoint (see Pipeline.svelte);
     stack it above the chat instead of forcing a cramped side-by-side row that
     would crowd the header above it. */
  .running-wrap {
    flex-direction: column;
  }
}
</style>
