<script lang="ts">
  import { coderSpendText, isLiveCoderStatus } from '$lib/coderJobs';
  import { formatUsd } from '$lib/spend';
  import Icon from '$lib/components/ui/Icon.svelte';
  import { app, openNewCoderJob, startCoderJobLike } from '$lib/stores/app.svelte';
  import { resumeCoderJob } from '$lib/stores/ws.svelte';
  import type { CoderJob, CoderJobStatus } from '$lib/types';
  import { copyFor } from '$lib/i18n';
  import { serverText } from '$lib/serverText';
  import { coderResumeOffer } from '$lib/coderResume';

  const copy = $derived(copyFor(app.locale));

  interface Props {
    job: CoderJob;
    onclose?: () => void;
    /** Continue this job (lote 193). Its own defaults are the real actions; a
     *  test hands in its own and sees which job the click named. */
    onresume?: (jobId: string) => void;
    /** The workspace is gone: start a new job with this one's task. */
    onrestart?: (job: CoderJob) => void;
  }
  let {
    job,
    onclose,
    onresume = resumeCoderJob,
    onrestart = startCoderJobLike,
  }: Props = $props();

  // The detailed step-by-step progress now lives in the chat (ChatPane); this
  // sidebar carries the repo/job identity, a coarse status, and the PR result.
  const running = $derived(isLiveCoderStatus(job.status));
  const budget  = $derived(typeof job.status === 'object' && job.status.type === 'budget');
  const spend   = $derived(coderSpendText(job, formatUsd));
  const done    = $derived(typeof job.status === 'object' && job.status.type === 'done');
  const errored = $derived(typeof job.status === 'object' && job.status.type === 'error');
  const stopped = $derived(job.status === 'cancelled');
  // What a stopped job offers (lote 193): to be continued, or — when the jail it
  // was working in is gone — a new job with the same task.
  const resumeOffer = $derived(coderResumeOffer(job));
  // Why the last resume failed, in the reader's language when the server sent a
  // key (the workspace-gone one has its own words in `i18n.ts`).
  const resumeErrorText = $derived(
    job.resumeError
      ? serverText(job.resumeError.code, job.resumeError.message, app.locale, copy)
      : undefined,
  );

  function statusLabel(s: CoderJobStatus): string {
    if (s === 'cloning') return copy.cloning;
    if (s === 'running') return copy.running;
    if (s === 'stopping') return copy.coderStopping;
    if (s === 'cancelled') return copy.stopped;
    if (typeof s === 'object') {
      if (s.type === 'budget') return copy.coderBudget;
      return s.type === 'done' ? copy.pipelineDone : copy.pipelineError;
    }
    return String(s);
  }

  const prUrl = $derived(
    job.pr_url
    ?? (typeof job.status === 'object' && job.status.type === 'done' ? job.status.pr_url : undefined),
  );
  const errorMsg = $derived(
    typeof job.status === 'object' && job.status.type === 'error'
      // A sentence the server worded (a job cut short by a restart) is said in
      // the reader's language; a real error string from the agent is shown as
      // it came, because it is a diagnostic, not copy.
      ? serverText(job.status.code, job.status.message, app.locale, copy)
      : undefined,
  );
</script>

<div class="pipeline">
  <!-- Header -->
  <div class="pipe-head">
    <svg width="13" height="13" viewBox="0 0 16 16" fill="currentColor" class="pipe-icon">
      <path d="M5.854 4.854a.5.5 0 1 0-.708-.708l-3.5 3.5a.5.5 0 0 0 0 .708l3.5 3.5a.5.5 0 0 0 .708-.708L2.707 8l3.147-3.146zm4.292 0a.5.5 0 0 1 .708-.708l3.5 3.5a.5.5 0 0 1 0 .708l-3.5 3.5a.5.5 0 0 1-.708-.708L13.293 8l-3.147-3.146z"/>
    </svg>
    <h3>{copy.blazerRemote}</h3>
    <span
      class="badge"
      class:badge-run={running}
      class:badge-done={done}
      class:badge-err={errored}
      class:badge-stop={stopped || budget}
    >
      {#if running}● {statusLabel(job.status)}
      {:else if done}✓ {copy.pipelineDone}
      {:else if errored}✕ {copy.pipelineError}
      {:else}■ {statusLabel(job.status)}{/if}
    </span>
    <button class="new-job-btn" onclick={() => openNewCoderJob()} title={copy.newAgentJob}>
      <svg viewBox="0 0 16 16" fill="currentColor">
        <path d="M8 4a.5.5 0 0 1 .5.5v3h3a.5.5 0 0 1 0 1h-3v3a.5.5 0 0 1-1 0v-3h-3a.5.5 0 0 1 0-1h3v-3A.5.5 0 0 1 8 4z"/>
      </svg>
    </button>
    {#if onclose}
      <button
        class="pipe-close-btn"
        onclick={onclose}
        title={copy.collapsePanel}
        aria-label={copy.collapseJobPanel}
      >
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path fill-rule="evenodd" d="M2 3.5a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5z"/>
        </svg>
      </button>
    {/if}
  </div>

  <!-- Meta -->
  <div class="pipe-meta">
    <span>{copy.repo} <b>{job.repo}</b></span>
    <span>{copy.branch} <code class="br-tag">⎇ {job.agent_branch}</code></span>
    {#if job.origin}<span>{copy.coderOrigin} <b>{job.origin}</b></span>{/if}
    {#if job.mode === 'look'}<span>{copy.coderLookOnly}</span>{/if}
    {#if spend}<span>{copy.coderSpent} <b>{spend}</b></span>{/if}
    <span class="task-line">{copy.task} <b>{job.task}</b></span>
  </div>

  <!-- Coarse status (detail is in the conversation) -->
  <div class="phase">
    {#if running}
      <span class="phase-dot" aria-hidden="true"></span>
      <span>{statusLabel(job.status)}… <span class="phase-sub">{copy.seeConversationProgress}</span></span>
    {:else if done}
      <span class="phase-sub">{copy.jobComplete}</span>
    {:else if errored}
      <span class="phase-err">{errorMsg}</span>
    {:else if budget}
      <span class="phase-sub">{copy.coderBudgetNote}</span>
    {:else if stopped}
      <div class="stopped-block">
        <span class="phase-sub">{copy.stoppedPreserve}</span>
        {#if resumeErrorText}
          <span class="phase-err">{resumeErrorText}</span>
        {/if}
        {#if resumeOffer === 'resume'}
          <button class="resume-btn" onclick={() => onresume(job.id)}>
            <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
              <path d="M8 3a5 5 0 1 0 4.546 2.914.5.5 0 0 1 .908-.417A6 6 0 1 1 8 2v1z"/>
              <path d="M8 4.466V.534a.25.25 0 0 1 .41-.192l2.36 1.966a.25.25 0 0 1 0 .384L8.41 4.658A.25.25 0 0 1 8 4.466z"/>
            </svg>
            {copy.coderResume}
          </button>
        {:else if resumeOffer === 'new-job'}
          <button class="resume-btn" onclick={() => onrestart(job)}>
            <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
              <path d="M8 4a.5.5 0 0 1 .5.5v3h3a.5.5 0 0 1 0 1h-3v3a.5.5 0 0 1-1 0v-3h-3a.5.5 0 0 1 0-1h3v-3A.5.5 0 0 1 8 4z"/>
            </svg>
            {copy.coderStartNewWithSameTask}
          </button>
        {/if}
      </div>
    {/if}
  </div>

  <!-- PR card if a PR was opened -->
  {#if prUrl}
    <div class="pr-card">
      <div class="pr-title">✓ {copy.jobPullRequestOpened}</div>
      <a href={prUrl} target="_blank" rel="noopener" class="pr-link">
        <Icon name="link" size={14} /> {copy.viewPrOnGithubJob}
      </a>
    </div>
  {/if}
</div>

<style>
.pipeline {
  width: 326px; min-width: 326px;
  border-right: 1px solid var(--border);
  display: flex; flex-direction: column;
  background: var(--surface);
  overflow: hidden;
}

.pipe-head {
  padding: 12px 15px; border-bottom: 1px solid var(--border);
  display: flex; align-items: center; gap: 8px; flex-shrink: 0;
}
.pipe-icon { color: var(--accent); }
.pipe-head h3 { font-size: 13px; font-weight: 600; flex: 1; }

.badge {
  font-size: 10.5px; font-weight: 600; padding: 2px 8px; border-radius: 20px;
}
.badge-run  { background: var(--accent-soft); color: var(--accent); border: 1px solid color-mix(in srgb, var(--accent) 35%, transparent); animation: pulse 1.8s infinite; }
.badge-done { background: var(--green-soft);  color: var(--green);  border: 1px solid rgba(74,222,128,0.3); }
.badge-err  { background: var(--red-soft, rgba(248,113,113,0.12)); color: var(--red); border: 1px solid rgba(248,113,113,0.3); }
.badge-stop { background: var(--surface-3); color: var(--text-2); border: 1px solid var(--border); }

@keyframes pulse { 0%,100%{opacity:1} 50%{opacity:.6} }

.new-job-btn {
  background: transparent; border: none; color: var(--text-3);
  cursor: pointer; padding: 4px; border-radius: 5px;
  display: flex; transition: all 0.1s;
}
.new-job-btn:hover { background: var(--surface-2); color: var(--text-2); }
.new-job-btn svg { width: 13px; height: 13px; }

.pipe-close-btn {
  background: transparent; border: none; color: var(--text-3);
  cursor: pointer; padding: 4px; border-radius: 5px;
  display: flex; transition: all 0.1s; flex-shrink: 0;
}
.pipe-close-btn:hover { background: var(--surface-2); color: var(--text-2); }
.pipe-close-btn svg { width: 13px; height: 13px; }

.pipe-meta {
  padding: 9px 14px; background: var(--bg);
  border-bottom: 1px solid var(--border);
  font-size: 12px; color: var(--text-3);
  display: flex; flex-direction: column; gap: 3px; flex-shrink: 0;
}
.pipe-meta b { color: var(--text-2); font-weight: 500; }
.br-tag {
  display: inline-flex; align-items: center; gap: 3px;
  background: var(--accent-soft); color: var(--accent);
  border: 1px solid color-mix(in srgb, var(--accent) 22%, transparent);
  padding: 1px 7px; border-radius: 4px;
  font-family: var(--font-mono); font-size: 11px;
}
.task-line { margin-top: 2px; }

.phase {
  padding: 12px 14px; flex: 1; overflow-y: auto;
  font-size: 12px; color: var(--text-2);
  display: flex; align-items: flex-start; gap: 7px; line-height: 1.5;
}
.phase-dot {
  width: 8px; height: 8px; border-radius: 50%; flex-shrink: 0; margin-top: 4px;
  background: var(--accent); box-shadow: 0 0 10px color-mix(in srgb, var(--accent) 50%, transparent);
  animation: pulse 1.8s infinite;
}
.phase-sub { color: var(--text-3); }
.phase-err { color: var(--red); font-family: var(--font-mono); font-size: 11px; }

/* A stopped job is not a dead end (lote 193): the way on is right there, under
   the sentence that says its changes were kept. */
.stopped-block {
  display: flex; flex-direction: column; gap: 8px; align-items: flex-start;
  min-width: 0;
}
.resume-btn {
  display: inline-flex; align-items: center; gap: 6px;
  padding: 6px 11px; border-radius: 7px;
  background: var(--accent-soft); color: var(--accent);
  border: 1px solid color-mix(in srgb, var(--accent) 32%, transparent);
  font-size: 12px; font-weight: 600; cursor: pointer;
  transition: all 0.18s ease;
}
.resume-btn:hover {
  background: color-mix(in srgb, var(--accent) 22%, transparent);
  transform: translateY(-1px);
}
.resume-btn svg { width: 12px; height: 12px; }

/* PR card */
.pr-card {
  margin: 16px; padding: 16px;
  background: rgba(74, 222, 128, 0.04);
  backdrop-filter: blur(8px);
  border: 1px solid rgba(74, 222, 128, 0.15);
  border-radius: 14px;
  display: flex;
  flex-direction: column;
  gap: 10px;
  box-shadow: 0 8px 24px rgba(74, 222, 128, 0.08);
}
.pr-title {
  font-size: 13px; font-weight: 600; color: var(--green);
  display: flex; align-items: center; gap: 6px;
}
.pr-link {
  display: inline-flex; align-items: center; justify-content: center;
  padding: 8px 12px; border-radius: 8px;
  background: color-mix(in srgb, var(--green) 15%, transparent);
  color: var(--green); font-size: 12.5px; font-weight: 500;
  text-decoration: none; transition: all 0.2s ease;
  border: 1px solid rgba(74, 222, 128, 0.2);
}
.pr-link:hover {
  background: var(--green); color: black;
  transform: translateY(-1px);
}

/* Below ~780px this sidebar can no longer sit at a fixed 326px alongside
   the chat — it would crowd out the conversation and, with no bound on its
   own height, visually run together with the view's header above it. Cap it
   to a bounded top strip instead so it stays contained under the header and
   the chat panel keeps usable room. */
@media (max-width: 780px) {
  .pipeline {
    width: 100%;
    min-width: 0;
    max-height: 42vh;
    border-right: none;
    border-bottom: 1px solid var(--border);
  }
}
</style>
