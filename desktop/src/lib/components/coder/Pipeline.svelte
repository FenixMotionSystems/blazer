<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import type { CoderJob, PipelineStep } from '$lib/types';

  interface Props { job: CoderJob }
  let { job }: Props = $props();

  let expandedLogs = $state<Set<number>>(new Set());
  function toggleLog(id: number) {
    const s = new Set(expandedLogs);
    s.has(id) ? s.delete(id) : s.add(id);
    expandedLogs = s;
  }

  function statusClass(s: PipelineStep['status']) {
    return s === 'done' ? 'ico-done' : s === 'running' ? 'ico-spin' : 'ico-wait';
  }
  function logLineClass(line: string) {
    if (line.startsWith('[ok]'))   return 'ok';
    if (line.startsWith('[warn]')) return 'warn';
    if (line.startsWith('[plan]') || line.startsWith('[info]') || line.startsWith('[read]') || line.startsWith('[glob]') || line.startsWith('[edit]') || line.startsWith('[write]')) return 'info';
    return '';
  }
</script>

<div class="pipeline">
  <!-- Header -->
  <div class="pipe-head">
    <svg width="13" height="13" viewBox="0 0 16 16" fill="currentColor" class="pipe-icon">
      <path d="M5.854 4.854a.5.5 0 1 0-.708-.708l-3.5 3.5a.5.5 0 0 0 0 .708l3.5 3.5a.5.5 0 0 0 .708-.708L2.707 8l3.147-3.146zm4.292 0a.5.5 0 0 1 .708-.708l3.5 3.5a.5.5 0 0 1 0 .708l-3.5 3.5a.5.5 0 0 1-.708-.708L13.293 8l-3.147-3.146z"/>
    </svg>
    <h3>blazer-remote</h3>
    <span class="badge" class:badge-run={job.status === 'running'} class:badge-done={job.status === 'done'}>
      {#if job.status === 'running'}● running{:else}✓ done{/if}
    </span>
    <button class="new-job-btn" onclick={() => { app.coderState = 'idle'; }} title="New job">
      <svg viewBox="0 0 16 16" fill="currentColor">
        <path d="M8 4a.5.5 0 0 1 .5.5v3h3a.5.5 0 0 1 0 1h-3v3a.5.5 0 0 1-1 0v-3h-3a.5.5 0 0 1 0-1h3v-3A.5.5 0 0 1 8 4z"/>
      </svg>
    </button>
  </div>

  <!-- Meta -->
  <div class="pipe-meta">
    <span>Repo: <b>{job.repo}</b></span>
    <span>Branch: <code class="br-tag">⎇ {job.coderBranch}</code></span>
    <span class="task-line">Task: <b>{job.task}</b></span>
  </div>

  <!-- Steps -->
  <div class="steps">
    {#each job.steps as step, i (step.id)}
      {@const isLast = i === job.steps.length - 1}
      <div class="step">
        <div class="step-track">
          <div class="step-ico {statusClass(step.status)}">
            {#if step.status === 'done'}✓
            {:else if step.status === 'running'}●
            {:else}{step.id}
            {/if}
          </div>
          {#if !isLast}<div class="step-line"></div>{/if}
        </div>

        <div class="step-card" class:cur={step.status === 'running'}>
          <div class="step-hd">
            <span class="step-name">{step.name}</span>
            {#if step.duration}
              <span class="step-time">{step.duration}</span>
            {:else if step.status === 'running'}
              <span class="step-time running">running…</span>
            {:else}
              <span class="step-time">—</span>
            {/if}
          </div>

          {#if step.detail}
            <div class="step-detail">{step.detail}</div>
          {:else if step.status === 'pending'}
            <div class="step-detail muted">Waiting…</div>
          {/if}

          {#if step.diffs?.length}
            <div class="diff-row">
              {#each step.diffs as d}
                <span class="dchip">
                  {d.file.split('/').pop()}
                  {#if d.add > 0}<span class="add">+{d.add}</span>{/if}
                  {#if d.del > 0}<span class="del"> -{d.del}</span>{/if}
                </span>
              {/each}
            </div>
          {/if}

          {#if step.log?.length}
            <button class="log-toggle" onclick={() => toggleLog(step.id)}>
              {expandedLogs.has(step.id) ? '▴' : '▾'} {expandedLogs.has(step.id) ? 'hide' : 'show'} log
            </button>
            {#if expandedLogs.has(step.id)}
              <div class="log-box">
                {#each step.log as line}
                  <span class="log-line {logLineClass(line)}">{line}</span>
                {/each}
              </div>
            {/if}
          {/if}
        </div>
      </div>
    {/each}
  </div>

  <!-- PR card if done -->
  {#if job.prUrl}
    <div class="pr-card">
      <div class="pr-title">✓ Pull Request opened</div>
      <a href={job.prUrl} target="_blank" rel="noopener" class="pr-link">
        🔗 View PR on GitHub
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
.badge-run  { background: var(--accent-soft); color: var(--accent); border: 1px solid rgba(155,135,255,0.35); animation: pulse 1.8s infinite; }
.badge-done { background: var(--green-soft);  color: var(--green);  border: 1px solid rgba(74,222,128,0.3); }

@keyframes pulse { 0%,100%{opacity:1} 50%{opacity:.6} }

.new-job-btn {
  background: transparent; border: none; color: var(--text-3);
  cursor: pointer; padding: 4px; border-radius: 5px;
  display: flex; transition: all 0.1s;
}
.new-job-btn:hover { background: var(--surface-2); color: var(--text-2); }
.new-job-btn svg { width: 13px; height: 13px; }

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
  border: 1px solid rgba(155,135,255,0.22);
  padding: 1px 7px; border-radius: 4px;
  font-family: var(--font-mono); font-size: 11px;
}
.task-line { margin-top: 2px; }

.steps { flex: 1; overflow-y: auto; padding: 8px; }

/* Step row */
.step { display: flex; gap: 7px; }
.step-track {
  display: flex; flex-direction: column; align-items: center;
  width: 22px; flex-shrink: 0; padding-top: 8px;
}
.step-ico {
  width: 19px; height: 19px; border-radius: 50%;
  display: flex; align-items: center; justify-content: center;
  font-size: 9.5px; flex-shrink: 0; z-index: 1;
}
.ico-done { background: var(--green-soft); color: var(--green); border: 1px solid rgba(74,222,128,0.3); }
.ico-spin { background: var(--accent-soft); color: var(--accent); border: 1px solid rgba(155,135,255,0.35); animation: spulse 1.8s ease-in-out infinite; box-shadow: 0 0 10px rgba(155,135,255,0.3); }
.ico-wait { background: var(--surface-3); color: var(--text-3); border: 1px solid var(--border); font-size: 9px; }

@keyframes spulse { 0%,100%{opacity:1;transform:scale(1)} 50%{opacity:.5;transform:scale(.9)} }

.step-line {
  width: 1px; flex: 1; margin-top: 3px;
  background: linear-gradient(to bottom, var(--border), transparent);
  min-height: 6px;
}

.step-card {
  flex: 1; background: var(--surface-2); border: 1px solid var(--border);
  border-radius: var(--r-sm); margin-bottom: 5px; padding: 8px 10px;
  cursor: default; transition: border-color 0.2s, box-shadow 0.2s; min-width: 0;
}
.step-card.cur {
  border-color: rgba(155,135,255,0.45);
  box-shadow: inset 3px 0 0 rgba(155,135,255,0.6), 0 0 18px rgba(155,135,255,0.08);
}

.step-hd { display: flex; align-items: center; gap: 5px; margin-bottom: 3px; }
.step-name { font-size: 12.5px; font-weight: 500; flex: 1; }
.step-time { font-size: 11px; color: var(--text-3); white-space: nowrap; }
.step-time.running { color: var(--accent); }

.step-detail { font-size: 12px; color: var(--text-3); line-height: 1.5; }
.step-detail.muted { color: var(--text-3); opacity: .6; }

/* Diffs */
.diff-row { display: flex; flex-wrap: wrap; gap: 3px; margin-top: 5px; }
.dchip {
  font-size: 11px; font-family: var(--font-mono);
  padding: 2px 6px; border-radius: 4px;
  background: var(--bg); border: 1px solid var(--border); color: var(--text-3);
  display: flex; gap: 3px;
}
.dchip .add { color: var(--green); }
.dchip .del { color: var(--red); }

/* Log */
.log-toggle {
  background: none; border: none; color: var(--accent);
  font-size: 11px; cursor: pointer; padding: 0; margin-top: 4px;
  display: flex; align-items: center; gap: 3px;
  font-family: inherit; transition: opacity 0.1s;
}
.log-toggle:hover { opacity: 0.75; }

.log-box {
  background: var(--bg); border: 1px solid var(--border);
  border-radius: 5px; padding: 7px 9px; margin-top: 4px;
  font-size: 11px; font-family: var(--font-mono); line-height: 1.65;
  max-height: 100px; overflow-y: auto; color: var(--text-3);
  display: flex; flex-direction: column;
}
.log-line.ok   { color: var(--green); }
.log-line.info { color: var(--blue); }
.log-line.warn { color: var(--yellow); }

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
</style>
