<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import type { AgentSession } from '$lib/types';

  function getStatusColor(status: string) {
    switch (status) {
      case 'running': return '#3498db';
      case 'paused':  return '#f1c40f';
      case 'error':   return '#e74c3c';
      case 'done':    return '#2ecc71';
      default:        return 'var(--text-3)';
    }
  }

  const activeSessionId = $derived(app.activeAgentSessionId);
  const activeSession = $derived(app.agentSessions.find(s => s.id === activeSessionId) ?? null);

  function selectSession(id: string) {
    app.activeAgentSessionId = id;
  }

  function deployNewAgent() {
    const id = crypto.randomUUID();
    const newSession: AgentSession = {
      id,
      repoName: 'new-project',
      workspacePath: '~/proyectos/new-project',
      activeAgentName: 'Blazer Agent',
      currentTask: 'Waiting for task...',
      status: 'idle',
      lastActive: new Date().toISOString(),
      logs: ['Session initialized.']
    };
    app.agentSessions = [...app.agentSessions, newSession];
    app.activeAgentSessionId = id;
  }

  let interventionText = $state('');

  function sendIntervention(type: 'queue' | 'steer' | 'annotation') {
    if (!interventionText.trim() || !activeSession) return;
    
    activeSession.logs = [...activeSession.logs, `[${type.toUpperCase()}] ${interventionText}`];
    interventionText = '';
    
    // Here we would call the backend API depending on the 'type'
    console.log(`Sending ${type} to backend for session ${activeSession.id}`);
  }
</script>

<div class="swarm-panel">
  <!-- Left Side: Session List (Lobby) -->
  <div class="lobby-sidebar">
    <div class="lobby-header">
      <h3>Active Workspaces</h3>
      <button class="new-session-btn" onclick={deployNewAgent}>+ Deploy Agent</button>
    </div>
    
    <div class="session-list">
      {#each app.agentSessions as session (session.id)}
        <button 
          class="session-card" 
          class:active={activeSessionId === session.id}
          onclick={() => selectSession(session.id)}
        >
          <div class="card-top">
            <span class="repo-name">{session.repoName}</span>
            <span class="status-dot" style="background: {getStatusColor(session.status)}"></span>
          </div>
          <div class="agent-name">{session.activeAgentName}</div>
          <div class="task-desc">{session.currentTask}</div>
          <div class="time-footer">{new Date(session.lastActive).toLocaleTimeString()}</div>
        </button>
      {/each}
      {#if app.agentSessions.length === 0}
        <div class="empty-list-hint">Deploy your first workspace agent to begin.</div>
      {/if}
    </div>
  </div>

  <!-- Right Side: Agent Interaction View -->
  <div class="agency-view">
    {#if activeSession}
      <div class="agency-header">
        <div class="agency-info">
          <h3>Swarm Intercom</h3>
          <span>Workspace: {activeSession.workspacePath}</span>
        </div>
        <div class="agency-actions">
          <button class="action-btn" onclick={() => sendIntervention('steer')}>Interrupt (Steer)</button>
          <button class="action-btn outline" onclick={() => sendIntervention('annotation')}>Quick Annotation</button>
        </div>
      </div>

      <div class="agent-chat-feed">
        {#each activeSession.logs as log}
          <div class="bot-message">
            <div class="bot-avatar">{activeSession.activeAgentName[0]}</div>
            <div class="bot-bubble">
              <strong>{activeSession.activeAgentName}</strong>
              <p>{log}</p>
            </div>
          </div>
        {/each}
      </div>

      <div class="intervention-box">
        <textarea 
          bind:value={interventionText}
          placeholder="Queue a message, or use buttons above to steer..." 
          spellcheck="false"
          onkeydown={(e) => { if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); sendIntervention('queue'); } }}
        ></textarea>
        <button class="send-btn" onclick={() => sendIntervention('queue')}>
          <svg viewBox="0 0 16 16" fill="currentColor"><path d="M15.854.146a.5.5 0 0 1 .11.54l-5.819 14.547a.75.75 0 0 1-1.329.124l-3.178-4.995L.643 7.184a.75.75 0 0 1 .124-1.33L15.314.037a.5.5 0 0 1 .54.11ZM6.636 10.07l2.761 4.338L14.13 2.576 6.636 10.07Zm6.787-8.201L1.591 6.602l4.339 2.76 7.493-7.493Z"/></svg>
        </button>
      </div>
    {:else}
      <div class="empty-state">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5">
          <path d="M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z"></path>
          <path d="M3.27 6.96L12 12.01l8.73-5.05"></path>
          <path d="M12 22.08V12"></path>
        </svg>
        <p>Select a workspace session to view swarm activity.</p>
      </div>
    {/if}
  </div>
</div>

<style>
  .swarm-panel { display: flex; height: 100%; }

  .lobby-sidebar {
    width: 280px;
    border-right: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    background: color-mix(in srgb, var(--surface-2) 30%, transparent);
  }

  .lobby-header {
    padding: 16px; border-bottom: 1px solid var(--border);
    display: flex; align-items: center; justify-content: space-between;
  }
  .lobby-header h3 { font-size: 13px; font-weight: 600; color: var(--text-2); }
  .new-session-btn {
    background: transparent; border: 1px dashed var(--border);
    color: var(--text-2); padding: 4px 8px; border-radius: 6px;
    font-size: 11px; cursor: pointer; transition: all 0.2s;
  }
  .new-session-btn:hover { border-color: var(--accent); color: var(--accent); }

  .session-list { flex: 1; overflow-y: auto; padding: 12px; display: flex; flex-direction: column; gap: 8px; }
  
  .empty-list-hint {
    padding: 20px;
    text-align: center;
    color: var(--text-3);
    font-size: 12px;
    border: 1px dashed var(--border);
    border-radius: 8px;
    margin-top: 10px;
  }

  .session-card {
    background: var(--surface); border: 1px solid var(--border);
    border-radius: 10px; padding: 12px; text-align: left;
    cursor: pointer; transition: all 0.2s ease;
  }
  .session-card:hover { border-color: var(--text-3); }
  .session-card.active { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 5%, var(--surface)); }

  .card-top { display: flex; justify-content: space-between; align-items: center; margin-bottom: 6px; }
  .repo-name { font-size: 13px; font-weight: 600; color: var(--text); }
  .status-dot { width: 8px; height: 8px; border-radius: 50%; box-shadow: 0 0 4px currentColor; }
  .agent-name { font-size: 11px; color: var(--accent); margin-bottom: 2px; }
  .task-desc { font-size: 12px; color: var(--text-2); line-height: 1.4; margin-bottom: 8px; }
  .time-footer { font-size: 10px; color: var(--text-3); }

  .agency-view { flex: 1; display: flex; flex-direction: column; background: var(--bg); }
  
  .agency-header {
    padding: 16px 24px; border-bottom: 1px solid var(--border);
    display: flex; justify-content: space-between; align-items: center;
  }
  .agency-info h3 { font-size: 16px; color: var(--text); font-weight: 600; }
  .agency-info span { font-size: 12px; color: var(--text-3); }

  .agency-actions { display: flex; gap: 8px; }
  .action-btn { background: var(--accent); color: white; border: none; padding: 6px 12px; border-radius: 6px; font-size: 12px; font-weight: 600; cursor: pointer; }
  .action-btn.outline { background: transparent; border: 1px solid var(--text-3); color: var(--text-2); }
  .action-btn.outline:hover { background: var(--surface-2); color: var(--text); }

  .agent-chat-feed { flex: 1; padding: 24px; overflow-y: auto; display: flex; flex-direction: column; gap: 16px; }
  
  .bot-message { display: flex; gap: 12px; }
  .bot-avatar { width: 32px; height: 32px; border-radius: 8px; background: rgba(155,135,255,0.2); color: var(--accent); display: flex; align-items: center; justify-content: center; font-weight: bold; font-size: 14px; }
  .bot-avatar.reviewer { background: rgba(46,204,113,0.2); color: #2ecc71; }
  .bot-bubble { background: var(--surface); padding: 12px 16px; border-radius: 0 12px 12px 12px; border: 1px solid var(--border); max-width: 80%; }
  .bot-bubble strong { display: block; font-size: 12px; color: var(--text-3); margin-bottom: 4px; }
  .bot-bubble p { font-size: 13.5px; color: var(--text); line-height: 1.5; }

  .intervention-box { margin: 24px; background: var(--surface); border: 1px solid var(--border); border-radius: 12px; display: flex; padding: 8px; gap: 8px; align-items: flex-end; }
  .intervention-box textarea { flex: 1; background: transparent; border: none; color: var(--text); padding: 8px; font-family: inherit; font-size: 14px; resize: none; outline: none; min-height: 40px; }
  .send-btn { background: var(--accent); color: white; border: none; width: 36px; height: 36px; border-radius: 8px; display: flex; align-items: center; justify-content: center; cursor: pointer; }
  .send-btn svg { width: 16px; height: 16px; }

  .empty-state { display: flex; flex-direction: column; align-items: center; justify-content: center; height: 100%; color: var(--text-3); gap: 16px; }
  .empty-state svg { width: 48px; height: 48px; opacity: 0.5; }
</style>
