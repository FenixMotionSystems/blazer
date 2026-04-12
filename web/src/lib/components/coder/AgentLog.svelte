<script lang="ts">
  import { sendChatMessage } from '$lib/stores/ws.svelte';
  import type { CoderJob } from '$lib/types';

  interface Props { job: CoderJob }
  let { job }: Props = $props();

  // Render inline markdown (backtick code only)
  function render(text: string): string {
    return text
      .replace(/`([^`]+)`/g, '<code>$1</code>')
      .replace(/\n\n/g, '</p><p>')
      .replace(/\n/g, '<br>');
  }

  let interventionText = $state('');
  
  function handleIntervene(e: KeyboardEvent) {
    if (e.key === 'Enter' && interventionText.trim()) {
      sendChatMessage(interventionText);
      interventionText = '';
    }
  }

  function submitIntervention() {
    if (interventionText.trim()) {
      sendChatMessage(interventionText);
      interventionText = '';
    }
  }
</script>

<div class="agent-log">
  <div class="log-head">
    {#if job.status === 'running'}
      <div class="live-dot"></div>
    {:else}
      <div class="done-dot"></div>
    {/if}
    <h3>Agent log</h3>
    <span class="log-meta">{job.coderBranch} · {job.createdAt}</span>
  </div>

  <div class="log-msgs">
    {#each job.agentMessages as msg (msg.id)}
      <div class="amsg">
        <div class="amsg-ava">⚡</div>
        <div class="amsg-body">
          <div class="amsg-meta">
            {#if msg.stepId != null}
              <span class="step-tag">Step {msg.stepId}</span>
            {/if}
            {msg.timestamp}
          </div>
          <div class="amsg-bub" class:warn={msg.isWarning}>
            <!-- eslint-disable-next-line svelte/no-at-html-tags -->
            <p>{@html render(msg.content)}</p>
          </div>
        </div>
      </div>
    {/each}

    {#if job.status === 'running'}
      <div class="typing-row">
        <div class="amsg-ava dim">⚡</div>
        <div class="typing-dots">
          <span></span><span></span><span></span>
        </div>
      </div>
    {/if}
  </div>

  {#if job.status === 'running'}
    <div class="intervention-box">
      <input 
        type="text" 
        placeholder="Guide the agent or ask for details..."
        bind:value={interventionText}
        onkeydown={handleIntervene}
      />
      <button onclick={submitIntervention} disabled={!interventionText.trim()}>
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path d="M15.854.146a.5.5 0 0 1 .11.54l-5.819 14.547a.75.75 0 0 1-1.329.124l-3.178-4.995L.643 7.184a.75.75 0 0 1 .124-1.33L15.314.037a.5.5 0 0 1 .54.11ZM6.636 10.07l2.761 4.338L14.13 2.576 6.636 10.07Zm6.787-8.201L1.591 6.602l4.339 2.76 7.493-7.493Z"/>
        </svg>
      </button>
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
.amsg-meta {
  font-size: 11px; color: var(--text-3);
  margin-bottom: 4px; display: flex; align-items: center; gap: 6px;
}
.step-tag {
  background: var(--surface-3); border: 1px solid var(--border);
  color: var(--text-3); font-size: 10px; padding: 1px 6px; border-radius: 4px;
}

.amsg-bub {
  background: var(--surface-2); border: 1px solid var(--border);
  border-radius: 10px; padding: 9px 13px;
  font-size: 13px; line-height: 1.62; max-width: 580px;
}
.amsg-bub.warn {
  border-color: rgba(251,191,36,0.28);
  background: rgba(251,191,36,0.04);
}
/* Inline code in agent messages */
:global(.amsg-bub code) {
  font-family: var(--font-mono); font-size: 12px;
  background: rgba(255,255,255,0.05); padding: 1px 5px; border-radius: 3px;
}
:global(.amsg-bub p) { margin: 0; }
:global(.amsg-bub p + p) { margin-top: 8px; }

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

.intervention-box {
  padding: 12px 18px;
  background: color-mix(in srgb, var(--surface) 60%, transparent);
  backdrop-filter: blur(10px);
  border-top: 1px solid var(--border);
  display: flex; gap: 8px;
}
.intervention-box input {
  flex: 1; background: var(--bg); border: 1px solid var(--border);
  border-radius: 8px; padding: 7px 12px; font-size: 13px; color: var(--text);
  font-family: inherit; transition: border-color 0.2s;
}
.intervention-box input:focus { outline: none; border-color: var(--accent); }
.intervention-box button {
  background: var(--accent); color: black; border: none;
  border-radius: 8px; width: 32px; height: 32px;
  display: flex; align-items: center; justify-content: center;
  cursor: pointer; transition: all 0.2s; flex-shrink: 0;
}
.intervention-box button:disabled { opacity: .4; cursor: not-allowed; filter: grayscale(1); }
.intervention-box button:hover:not(:disabled) { transform: translateY(-1px); filter: brightness(1.1); }
.intervention-box button svg { width: 14px; height: 14px; }
</style>
