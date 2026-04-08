<script lang="ts">
  import { app }                                    from '$lib/stores/app.svelte';
  import { ws, connectWs, approveTool, rejectTool } from '$lib/stores/ws.svelte';
  import { conn, probeServer }                      from '$lib/stores/connection.svelte';
  import ChatInput           from './ChatInput.svelte';
  import type { Attachment } from '$lib/types';

  // Auto-connect WebSocket when entering chat (server modes only)
  $effect(() => {
    if (conn.config.mode !== 'offline' && ws.status === 'idle') connectWs();
  });

  // Auto-probe server for capabilities once WS connects (populates model pill)
  $effect(() => {
    if (ws.status === 'connected' && conn.caps.agentModel === '—') {
      probeServer();
    }
  });

  const CHIP_COLOR: Record<string, string> = {
    img:  'chip-green', pdf:  'chip-yellow',
    aud:  'chip-blue',  doc:  'chip-blue',
    xls:  'chip-green', ppt:  'chip-red',
    code: 'chip-accent', md: 'chip-dim',
  };
  const CHIP_ICON: Record<string, string> = {
    img: '🖼', pdf: '📄', aud: '🎤', doc: '📝',
    xls: '📊', ppt: '📋', code: '💻', md: '📋',
  };

  // ThinkingChunk — track which messages have thinking expanded (default: collapsed)
  let expandedThinking = $state(new Set<string>());
  function toggleThinking(id: string) {
    const s = new Set(expandedThinking);
    s.has(id) ? s.delete(id) : s.add(id);
    expandedThinking = s;
  }

  function clickAtt(att: Attachment) {
    if (att.type === 'img' || att.type === 'pdf' || att.type === 'aud') {
      app.modal = { type: att.type, name: att.name };
    }
  }

  // Render markdown-ish code blocks
  function renderContent(text: string): string {
    return text
      .replace(/```(\w+)?\n([\s\S]*?)```/g, (_, lang, code) =>
        `<div class="pre-lang">${lang || 'code'}</div><pre>${escHtml(code.trim())}</pre>`)
      .replace(/`([^`]+)`/g, '<code>$1</code>')
      .replace(/\n/g, '<br>');
  }
  function escHtml(s: string) {
    return s.replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;');
  }
</script>

<div class="chat-view">
  <!-- Topbar -->
  <div class="topbar">
    <button class="model-pill">
      <span class="model-dot" class:dot-error={ws.status === 'error' || ws.status === 'closed'}></span>
      {conn.caps.agentModel !== '—'
        ? conn.caps.agentModel
        : conn.config.mode === 'direct'
          ? (conn.config.model ?? 'No model')
          : (ws.status === 'connected' || ws.status === 'connecting')
            ? conn.config.serverUrl.replace(/^https?:\/\//, '').replace(/\/$/, '')
            : 'Not connected'}
      <svg viewBox="0 0 16 16" fill="currentColor" class="arr">
        <path d="M7.247 11.14 2.451 5.658C1.885 5.013 2.345 4 3.204 4h9.592a1 1 0 0 1 .753 1.659l-4.796 5.48a1 1 0 0 1-1.506 0z"/>
      </svg>
    </button>
    <div class="topbar-actions">
      <button class="icon-btn" aria-label="Search">
        <svg viewBox="0 0 16 16" fill="currentColor"><path d="M11.742 10.344a6.5 6.5 0 1 0-1.397 1.398h-.001q.044.06.098.115l3.85 3.85a1 1 0 0 0 1.415-1.414l-3.85-3.85a1 1 0 0 0-.115-.099zM12 6.5a5.5 5.5 0 1 1-11 0 5.5 5.5 0 0 1 11 0"/></svg>
      </button>
    </div>
  </div>

  <!-- Messages -->
  <div class="msgs">
    {#if app.messages.length === 0}
      <div class="empty-chat">
        <div class="empty-logo">⚡</div>
        <h2 class="empty-h">blazer<em>coder</em></h2>
        <p class="empty-sub">Ask anything or describe a task. Tools available: ReadFile, EditFile, Grep, Bash, Git…</p>
      </div>
    {/if}
    {#each app.messages as msg (msg.id)}
      <div class="msg-wrap" class:user={msg.role === 'user'}>
        <div class="msg-ava" class:ai={msg.role === 'assistant'} class:hu={msg.role === 'user'}>
          {msg.role === 'assistant' ? '⚡' : 'J'}
        </div>

        <div class="msg-body">
          <div class="msg-meta">{msg.role === 'user' ? 'You' : 'Blazer'} · {msg.timestamp}</div>

          {#if msg.attachments?.length}
            <div class="att-row">
              {#each msg.attachments as att}
                <button
                  class="att-chip {CHIP_COLOR[att.type] ?? 'chip-accent'}"
                  onclick={() => clickAtt(att)}
                >
                  {CHIP_ICON[att.type] ?? '📎'} {att.name}
                </button>
              {/each}
            </div>
          {/if}

          {#if msg.toolCalls?.length}
            {#each msg.toolCalls as tc}
              <div class="tool-row" class:awaiting={tc.requires_approval && tc.status === 'running'}>
                <span class="tool-name">{tc.name}</span>
                <span class="tool-args">{tc.args}</span>
                {#if tc.requires_approval && tc.status === 'running'}
                  <div class="tool-approval">
                    <button class="btn-allow" onclick={() => approveTool(tc.id ?? '')}>✓ Allow</button>
                    <button class="btn-deny"  onclick={() => rejectTool(tc.id ?? '')}>✕ Deny</button>
                  </div>
                {:else}
                  <span class="tool-ok">
                    {tc.status === 'done' ? '✓ done' : tc.status === 'error' ? '✕ error' : '…'}
                  </span>
                {/if}
              </div>
            {/each}
          {/if}

          {#if msg.isThinking && msg.thinkingContent}
            <div class="think-block">
              <button
                class="think-toggle"
                onclick={() => toggleThinking(msg.id)}
              >
                <span class="think-icon">✦</span>
                {expandedThinking.has(msg.id) ? 'Hide' : 'Thinking'}
                <svg class="think-arr" class:open={expandedThinking.has(msg.id)} viewBox="0 0 16 16" fill="currentColor">
                  <path d="M7.247 11.14 2.451 5.658C1.885 5.013 2.345 4 3.204 4h9.592a1 1 0 0 1 .753 1.659l-4.796 5.48a1 1 0 0 1-1.506 0z"/>
                </svg>
              </button>
              {#if expandedThinking.has(msg.id)}
                <div class="think-content">
                  <!-- eslint-disable-next-line svelte/no-at-html-tags -->
                  {@html renderContent(msg.thinkingContent)}
                </div>
              {/if}
            </div>
          {/if}

          {#if msg.content}
            <div class="bubble">
              <!-- eslint-disable-next-line svelte/no-at-html-tags -->
              {@html renderContent(msg.content)}
            </div>
          {/if}
        </div>
      </div>
    {/each}
  </div>

  <ChatInput />
</div>

<style>
.chat-view {
  display: flex; flex-direction: column;
  height: 100%; overflow: hidden;
  background: var(--bg);
}

/* Topbar */
.topbar {
  display: flex; align-items: center; gap: 10px;
  padding: 11px 20px; border-bottom: 1px solid var(--border);
  background: var(--surface); flex-shrink: 0;
}
.model-pill {
  display: flex; align-items: center; gap: 7px;
  background: var(--surface-2); border: 1px solid var(--border-2);
  padding: 5px 12px; border-radius: 20px;
  cursor: pointer; font-size: 12.5px; font-weight: 500;
  font-family: inherit; transition: border-color 0.1s;
}
.model-dot {
  width: 6px; height: 6px; border-radius: 50%;
  background: var(--green); box-shadow: 0 0 6px rgba(74,222,128,0.6);
  transition: background 0.2s;
}
.model-dot.dot-error { background: var(--red); box-shadow: 0 0 6px rgba(248,113,113,0.5); }
.arr { width: 10px; height: 10px; color: var(--text-3); }
.topbar-actions { margin-left: auto; display: flex; gap: 4px; }
.icon-btn {
  width: 30px; height: 30px; background: transparent;
  border: 1px solid var(--border); color: var(--text-3);
  border-radius: var(--r-sm); cursor: pointer;
  display: flex; align-items: center; justify-content: center;
  transition: all 0.1s;
}
.icon-btn:hover { background: var(--surface-2); color: var(--text-2); }
.icon-btn svg { width: 13px; height: 13px; }

/* Messages */
.msgs {
  flex: 1; overflow-y: auto;
  padding: 32px 0;
  display: flex; flex-direction: column;
}

.msg-wrap {
  display: flex; gap: 16px;
  padding: 8px 40px;
  max-width: 920px; width: 100%; align-self: center;
}
.msg-wrap.user { flex-direction: row-reverse; }

.msg-ava {
  width: 27px; height: 27px; border-radius: 50%;
  flex-shrink: 0; margin-top: 2px;
  display: flex; align-items: center; justify-content: center;
  font-size: 12px;
}
.msg-ava.ai {
  background: linear-gradient(135deg, rgba(124,106,247,0.25), rgba(167,139,250,0.15));
  border: 1px solid rgba(124,106,247,0.3); color: var(--accent);
}
.msg-ava.hu {
  background: var(--surface-3); border: 1px solid var(--border-2);
  color: var(--text-2); font-weight: 600;
}

.msg-body { flex: 1; min-width: 0; }
.msg-meta { font-size: 11.5px; color: var(--text-3); margin-bottom: 6px; }
.msg-wrap.user .msg-meta { text-align: right; }

/* Attachment chips */
.att-row { display: flex; flex-wrap: wrap; gap: 5px; margin-bottom: 6px; }
.msg-wrap.user .att-row { justify-content: flex-end; }

.att-chip {
  display: inline-flex; align-items: center; gap: 5px;
  padding: 3px 10px; border-radius: 20px;
  font-size: 11.5px; font-weight: 500; cursor: pointer;
  background: transparent; font-family: inherit;
  transition: filter 0.12s, transform 0.12s;
  border: 1px solid transparent;
}
.att-chip:hover { filter: brightness(1.2); transform: translateY(-1px); }
.chip-green  { background: rgba(74,222,128,0.08);  border-color: rgba(74,222,128,0.25);  color: var(--green);  }
.chip-yellow { background: rgba(251,191,36,0.08);  border-color: rgba(251,191,36,0.25);  color: var(--yellow); }
.chip-blue   { background: rgba(96,165,250,0.08);  border-color: rgba(96,165,250,0.25);  color: var(--blue);   }
.chip-red    { background: rgba(248,113,113,0.08); border-color: rgba(248,113,113,0.25); color: var(--red);    }
.chip-accent { background: rgba(124,106,247,0.08); border-color: rgba(124,106,247,0.25); color: var(--accent); }
.chip-dim    { background: rgba(255,255,255,0.04); border-color: rgba(255,255,255,0.1);  color: var(--text-2); }

/* Tool calls */
.tool-row {
  display: flex; align-items: center; gap: 8px;
  background: var(--bg); border: 1px solid var(--border);
  border-radius: var(--r-sm); padding: 6px 10px; margin: 3px 0;
  font-size: 12px; font-family: var(--font-mono);
  transition: border-color 0.15s;
}
.tool-row.awaiting {
  border-color: rgba(155,135,255,0.45);
  background: rgba(155,135,255,0.04);
}

.tool-approval { display: flex; gap: 5px; margin-left: auto; flex-shrink: 0; }
.btn-allow, .btn-deny {
  padding: 3px 10px; border-radius: 5px;
  font-size: 11px; font-weight: 600; cursor: pointer;
  font-family: inherit; border: 1px solid; transition: all 0.12s;
}
.btn-allow {
  background: rgba(74,222,128,0.1); border-color: rgba(74,222,128,0.35);
  color: var(--green);
}
.btn-allow:hover { background: rgba(74,222,128,0.2); }
.btn-deny {
  background: rgba(248,113,113,0.1); border-color: rgba(248,113,113,0.3);
  color: var(--red);
}
.btn-deny:hover { background: rgba(248,113,113,0.2); }
.tool-name { color: #a78bfa; font-weight: 600; }
.tool-args { color: var(--text-3); flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.tool-ok   { color: var(--green); font-size: 11px; margin-left: auto; white-space: nowrap; }

/* Thinking block */
.think-block {
  margin-bottom: 5px;
  border: 1px solid rgba(155,135,255,0.2);
  border-radius: var(--r-sm);
  overflow: hidden;
  background: rgba(155,135,255,0.03);
}
.think-toggle {
  display: flex; align-items: center; gap: 6px;
  width: 100%; padding: 6px 10px;
  background: transparent; border: none; cursor: pointer;
  color: var(--text-3); font-size: 11.5px; font-family: inherit;
  text-align: left; transition: color 0.1s;
}
.think-toggle:hover { color: var(--accent); }
.think-icon { color: var(--accent); font-size: 10px; }
.think-arr {
  width: 9px; height: 9px; margin-left: auto; flex-shrink: 0;
  transition: transform 0.15s;
  transform: rotate(-90deg);
}
.think-arr.open { transform: rotate(0deg); }
.think-content {
  padding: 8px 12px 10px;
  font-size: 12px; color: var(--text-3); line-height: 1.65;
  border-top: 1px solid rgba(155,135,255,0.12);
  font-style: italic;
}

/* Bubble */
.bubble {
  padding: 11px 16px; border-radius: 12px;
  line-height: 1.7; font-size: 15px;
  background: var(--surface-2); border: 1px solid var(--border);
}
.msg-wrap.user .bubble {
  background: rgba(124,106,247,0.13);
  border-color: rgba(124,106,247,0.28);
}

/* Empty state */
.empty-chat {
  flex: 1; display: flex; flex-direction: column; align-items: center;
  justify-content: center; padding: 40px 24px; gap: 12px; text-align: center;
  pointer-events: none;
}
.empty-logo {
  width: 52px; height: 52px; border-radius: 14px;
  background: linear-gradient(135deg, var(--accent), #c4b5fd);
  display: flex; align-items: center; justify-content: center;
  font-size: 22px;
  box-shadow: 0 4px 24px rgba(155,135,255,0.25);
  margin-bottom: 4px;
}
.empty-h {
  font-size: 20px; font-weight: 700; letter-spacing: -0.02em;
}
.empty-h em { color: var(--accent); font-style: normal; }
.empty-sub {
  font-size: 13px; color: var(--text-3); max-width: 320px; line-height: 1.6;
}

/* Inside bubble: code blocks rendered via @html */
:global(.bubble code) {
  font-family: var(--font-mono); font-size: 12.5px;
  background: rgba(255,255,255,0.06); padding: 1px 5px; border-radius: 4px;
}
:global(.bubble pre) {
  font-family: var(--font-mono); font-size: 12px; line-height: 1.6;
  background: var(--bg); border: 1px solid var(--border);
  border-radius: var(--r-sm); padding: 10px 13px; margin-top: 8px;
  overflow-x: auto; white-space: pre;
}
:global(.bubble .pre-lang) {
  font-size: 10px; color: var(--text-3); font-family: var(--font-mono);
  margin-bottom: 4px; margin-top: 8px;
}
</style>
