<script lang="ts">
  import type { CoderJob } from '$lib/types';
  import { escHtml } from '$lib/markdown';
  import { cancelCoderJob, steerCoderJob, answerCoderQuestion } from '$lib/stores/ws.svelte';

  interface Props { job: CoderJob }
  let { job }: Props = $props();

  const isRunning = $derived(job.status === 'running' || job.status === 'cloning');

  let draft = $state('');
  function submit() {
    const text = draft.trim();
    if (!text) return;
    if (job.pendingQuestion) {
      answerCoderQuestion(job.session_id, text);
      job.pendingQuestion = null;
    } else {
      steerCoderJob(job.session_id, text);
    }
    draft = '';
  }
  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      submit();
    }
  }
  function stop() {
    cancelCoderJob(job.session_id);
  }

  function render(text: string): string {
    // Agent messages are untrusted (they can echo command/web output the agent
    // read). Escape HTML *before* applying inline formatting, so injected
    // <script>/<img onerror> can't execute when rendered via {@html}.
    return escHtml(text)
      .replace(/`([^`]+)`/g, '<code>$1</code>')
      .replace(/\n\n/g, '</p><p>')
      .replace(/\n/g, '<br>');
  }

  // Each agent message is one of three kinds emitted by the server: a tool-call
  // marker (`[tool:name]`), a reasoning block (`<think>…</think>`), or plain
  // answer text. Render each distinctly so the log reads like a transcript.
  type Entry =
    | { type: 'tool'; name: string }
    | { type: 'think'; text: string }
    | { type: 'ask'; text: string }
    | { type: 'stopped'; text: string }
    | { type: 'text'; text: string };
  function classify(raw: string): Entry {
    const tool = raw.match(/^\[tool:(.+)\]$/);
    if (tool) return { type: 'tool', name: tool[1] };
    const ask = raw.match(/^\[ask:([\s\S]*)\]$/);
    if (ask) return { type: 'ask', text: ask[1].trim() };
    const stopped = raw.match(/^\[stopped\]\s*([\s\S]*)$/);
    if (stopped) return { type: 'stopped', text: stopped[1].trim() };
    const think = raw.match(/^<think>([\s\S]*)<\/think>$/);
    if (think) return { type: 'think', text: think[1].trim() };
    return { type: 'text', text: raw };
  }

  const statusChip = $derived.by(() => {
    if (typeof job.status !== 'string') return null;
    if (job.status !== 'running') return null;
    const last = job.agentMessages[job.agentMessages.length - 1] ?? '';
    if (last.includes('git')) return 'Committing changes';
    if (last.includes('pull_request') || last.includes('PR')) return 'Creating PR';
    if (last.includes('write_file') || last.includes('edit_file')) return 'Editing files';
    if (last.includes('bash') || last.includes('shell')) return 'Running commands';
    return 'Agent working';
  });

  let logEl: HTMLElement | undefined = $state();
  $effect(() => {
    job.agentMessages;
    if (logEl) logEl.scrollTop = logEl.scrollHeight;
  });
</script>

<div class="agent-log">
  <div class="log-head">
    {#if job.status === 'running'}
      <div class="live-dot"></div>
    {:else}
      <div class="done-dot"></div>
    {/if}
    <h3>Agent log</h3>
    <span class="log-meta">{job.agent_branch} · {new Date(job.created_at).toLocaleTimeString()}</span>
  </div>

  <div class="log-msgs" bind:this={logEl}>
    {#if statusChip}
      <div class="status-chip">{statusChip}</div>
    {/if}
    {#each job.agentMessages as text, i (i)}
      {@const entry = classify(text)}
      {#if entry.type === 'tool'}
        <div class="tool-row">
          <span class="tool-ico">⚙</span>
          <span class="tool-name">{entry.name}</span>
        </div>
      {:else if entry.type === 'think'}
        <div class="amsg">
          <div class="amsg-ava think-ava">💭</div>
          <div class="amsg-body">
            <div class="amsg-bub think-bub">
              <!-- eslint-disable-next-line svelte/no-at-html-tags -->
              <p>{@html render(entry.text)}</p>
            </div>
          </div>
        </div>
      {:else if entry.type === 'ask'}
        <div class="ask-card">
          <div class="ask-label">❓ El agente pregunta</div>
          <!-- eslint-disable-next-line svelte/no-at-html-tags -->
          <p>{@html render(entry.text)}</p>
          <div class="ask-hint">Responde abajo para que continúe.</div>
        </div>
      {:else if entry.type === 'stopped'}
        <div class="stopped-card">⏹ {entry.text}</div>
      {:else}
        <div class="amsg">
          <div class="amsg-ava">⚡</div>
          <div class="amsg-body">
            <div class="amsg-bub">
              <!-- eslint-disable-next-line svelte/no-at-html-tags -->
              <p>{@html render(entry.text)}</p>
            </div>
          </div>
        </div>
      {/if}
    {/each}

    {#if job.status === 'running'}
      <div class="typing-row">
        <div class="amsg-ava dim">⚡</div>
        <div class="typing-dots">
          <span></span><span></span><span></span>
        </div>
      </div>
    {/if}

    {#if typeof job.status === 'object' && job.status.type === 'done' && job.pr_url}
      <div class="pr-card">
        <span class="pr-label">Pull Request ready</span>
        <a href={job.pr_url} target="_blank" rel="noopener" class="pr-link">{job.pr_url}</a>
      </div>
    {/if}

  {#if typeof job.status === 'object' && job.status.type === 'error'}
      <div class="error-card">{job.status.message}</div>
    {/if}
  </div>

  {#if isRunning}
    <div class="log-input" class:asking={!!job.pendingQuestion}>
      <textarea
        bind:value={draft}
        onkeydown={onKeydown}
        rows="1"
        placeholder={job.pendingQuestion
          ? 'Responde a la pregunta del agente…'
          : 'Mándale una aclaración o redirígelo (sin pararlo)…'}
      ></textarea>
      <div class="log-input-actions">
        <button class="stop-btn" onclick={stop} title="Parar el job (deja los cambios en el server)">
          ⏹ Parar
        </button>
        <button class="send-btn" onclick={submit} disabled={!draft.trim()}>
          {job.pendingQuestion ? 'Responder' : 'Enviar'}
        </button>
      </div>
    </div>
  {/if}
</div>

<style>
.agent-log {
  flex: 1; min-width: 0;
  display: flex; flex-direction: column;
  overflow: hidden;
  /* Subtle: lighter background to distinguish from pipeline */
  background: color-mix(in srgb, var(--bg) 85%, var(--surface) 15%);
}

.log-head {
  padding: 12px 18px; border-bottom: 1px solid var(--border);
  display: flex; align-items: center; gap: 8px; flex-shrink: 0;
}
.live-dot {
  width: 8px; height: 8px; border-radius: 50%;
  background: var(--accent);
  box-shadow: 0 0 6px rgba(155,135,255,0.7);
  animation: ping 2s ease-out infinite;
  flex-shrink: 0;
}
.done-dot {
  width: 8px; height: 8px; border-radius: 50%;
  background: var(--green);
  box-shadow: 0 0 5px rgba(74,222,128,0.5);
  flex-shrink: 0;
}
.log-head h3 { font-size: 13px; font-weight: 600; color: var(--text-2); }
.log-meta { margin-left: auto; font-size: 11.5px; color: var(--text-3); font-family: var(--font-mono); }

.log-msgs {
  flex: 1; overflow-y: auto;
  padding: 18px; display: flex; flex-direction: column; gap: 14px;
}

/* Message */
.amsg { display: flex; gap: 10px; }
.amsg-ava {
  width: 25px; height: 25px; border-radius: 50%; flex-shrink: 0;
  background: var(--accent-soft);
  border: 1px solid rgba(124,106,247,0.28);
  display: flex; align-items: center; justify-content: center;
  font-size: 11px; color: var(--accent); margin-top: 1px;
}
.amsg-ava.dim { opacity: .4; }
.amsg-body { flex: 1; min-width: 0; }

.amsg-bub {
  background: var(--surface-2); border: 1px solid var(--border);
  border-radius: 10px; padding: 9px 13px;
  font-size: 13px; line-height: 1.62; max-width: 580px;
}
/* Inline code in agent messages */
:global(.amsg-bub code) {
  font-family: var(--font-mono); font-size: 12px;
  background: rgba(255,255,255,0.05); padding: 1px 5px; border-radius: 3px;
}
:global(.amsg-bub p) { margin: 0; }
:global(.amsg-bub p + p) { margin-top: 8px; }

/* Reasoning block (<think>…</think>) — muted, secondary to the answer. */
.think-ava { background: transparent; border-color: var(--border); color: var(--text-3); }
.think-bub {
  background: color-mix(in srgb, var(--surface-2) 55%, transparent);
  border-style: dashed; color: var(--text-3);
  font-size: 12.5px; font-style: italic;
}

/* Tool call — a compact inline chip, not a chat bubble. */
.tool-row {
  display: inline-flex; align-items: center; gap: 7px;
  align-self: flex-start;
  padding: 4px 11px 4px 9px; border-radius: 7px;
  background: color-mix(in srgb, var(--accent-soft) 60%, transparent);
  border: 1px solid rgba(124,106,247,0.22);
  margin-left: 35px;
}
.tool-ico { font-size: 11px; color: var(--accent); line-height: 1; }
.tool-name {
  font-family: var(--font-mono); font-size: 12px; font-weight: 500;
  color: var(--text-2);
}

/* Typing indicator */
.typing-row { display: flex; gap: 10px; align-items: center; }
.typing-dots {
  display: flex; gap: 4px; align-items: center;
  padding: 10px 14px;
  background: var(--surface-2); border: 1px solid var(--border);
  border-radius: 10px;
}
.typing-dots span {
  width: 5px; height: 5px; border-radius: 50%;
  background: var(--text-3);
  animation: bounce 1.2s ease-in-out infinite;
}
.typing-dots span:nth-child(2) { animation-delay: 0.15s; }
.typing-dots span:nth-child(3) { animation-delay: 0.3s; }

@keyframes ping {
  0%   { box-shadow: 0 0 0 0   rgba(155,135,255,0.75), 0 0 6px rgba(155,135,255,0.7); }
  60%  { box-shadow: 0 0 0 9px rgba(155,135,255,0),    0 0 6px rgba(155,135,255,0.5); }
  100% { box-shadow: 0 0 0 0   rgba(155,135,255,0),    0 0 6px rgba(155,135,255,0.7); }
}
@keyframes bounce { 0%,80%,100%{transform:translateY(0)} 40%{transform:translateY(-4px)} }

.status-chip {
  display: inline-flex; align-items: center;
  padding: 3px 10px; border-radius: 20px;
  background: var(--accent-soft); border: 1px solid rgba(124,106,247,0.25);
  color: var(--accent); font-size: 11.5px; font-weight: 500;
  align-self: flex-start;
}
.pr-card {
  padding: 12px 16px; border-radius: 10px;
  background: rgba(74,222,128,0.06); border: 1px solid rgba(74,222,128,0.25);
  display: flex; flex-direction: column; gap: 4px;
}
.pr-label { font-size: 11px; color: var(--green); font-weight: 600; text-transform: uppercase; letter-spacing: 0.05em; }
.pr-link { font-size: 12.5px; color: var(--text-2); word-break: break-all; }
.pr-link:hover { color: var(--text); }
.error-card {
  padding: 10px 14px; border-radius: 8px;
  background: rgba(239,68,68,0.06); border: 1px solid rgba(239,68,68,0.2);
  color: #f87171; font-size: 12.5px;
}

/* Agent asked the user a question. */
.ask-card {
  padding: 12px 15px; border-radius: 10px;
  background: color-mix(in srgb, var(--accent-soft) 70%, transparent);
  border: 1px solid rgba(124,106,247,0.4);
  align-self: stretch;
}
.ask-label { font-size: 11px; color: var(--accent); font-weight: 600; text-transform: uppercase; letter-spacing: 0.04em; margin-bottom: 5px; }
.ask-card p { margin: 0; font-size: 13px; line-height: 1.55; color: var(--text); white-space: pre-wrap; }
.ask-hint { margin-top: 6px; font-size: 11.5px; color: var(--text-3); }

/* Job stopped by the user. */
.stopped-card {
  padding: 10px 14px; border-radius: 8px;
  background: color-mix(in srgb, var(--surface-2) 60%, transparent);
  border: 1px dashed var(--border);
  color: var(--text-2); font-size: 12.5px; align-self: stretch;
}

/* Input footer — chat-style steering / answering. */
.log-input {
  flex-shrink: 0; border-top: 1px solid var(--border);
  padding: 10px 14px; display: flex; flex-direction: column; gap: 8px;
  background: var(--bg);
}
.log-input.asking { border-top-color: rgba(124,106,247,0.45); }
.log-input textarea {
  width: 100%; resize: none; max-height: 120px;
  background: var(--surface-2); border: 1px solid var(--border);
  border-radius: 8px; padding: 9px 11px;
  color: var(--text); font-size: 13px; font-family: inherit; line-height: 1.5;
}
.log-input textarea:focus { outline: none; border-color: rgba(124,106,247,0.5); }
.log-input-actions { display: flex; gap: 8px; justify-content: flex-end; }
.stop-btn, .send-btn {
  padding: 6px 14px; border-radius: 7px; font-size: 12.5px; font-weight: 500;
  cursor: pointer; border: 1px solid var(--border); background: transparent;
  color: var(--text-2); transition: all 0.15s ease;
}
.stop-btn { margin-right: auto; color: #f87171; border-color: rgba(239,68,68,0.3); }
.stop-btn:hover { background: rgba(239,68,68,0.1); }
.send-btn { background: var(--accent); border-color: var(--accent); color: #fff; }
.send-btn:hover:not(:disabled) { filter: brightness(1.08); }
.send-btn:disabled { opacity: 0.45; cursor: not-allowed; }
</style>
