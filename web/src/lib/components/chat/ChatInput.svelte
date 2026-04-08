<script lang="ts">
  import AttachPopover      from '$lib/components/ui/AttachPopover.svelte';
  import { sendChatMessage } from '$lib/stores/ws.svelte';
  import type { Attachment } from '$lib/types';

  let text = $state('');
  let pending: Attachment[] = $state([]);
  let taEl = $state<HTMLTextAreaElement | null>(null);

  function addAttachment(att: Attachment) {
    pending = [...pending, att];
  }
  function removeAtt(i: number) {
    pending = pending.filter((_, idx) => idx !== i);
  }

  function autoGrow() {
    if (!taEl) return;
    taEl.style.height = 'auto';
    taEl.style.height = Math.min(taEl.scrollHeight, 140) + 'px';
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      send();
    }
  }

  function send() {
    if (!text.trim() && !pending.length) return;
    sendChatMessage(text.trim(), pending);
    text = '';
    pending = [];
    if (taEl) taEl.style.height = 'auto';
  }

  const CHIP_COLOR: Record<string, string> = {
    img: 'chip-green', pdf: 'chip-yellow', aud: 'chip-blue',
    doc: 'chip-blue',  xls: 'chip-green', ppt: 'chip-red',
    code: 'chip-accent', md: 'chip-dim',
  };
  const CHIP_ICON: Record<string, string> = {
    img: '🖼', pdf: '📄', aud: '🎤', doc: '📝',
    xls: '📊', ppt: '📋', code: '💻', md: '📋',
  };
</script>

<div class="input-zone">
  <div class="input-card">
    <!-- Toolbar -->
    <div class="toolbar">
      <AttachPopover onAttach={addAttachment} />

      <div class="sep"></div>

      <button class="tool-btn">
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path d="M11.742 10.344a6.5 6.5 0 1 0-1.397 1.398h-.001q.044.06.098.115l3.85 3.85a1 1 0 0 0 1.415-1.414l-3.85-3.85a1 1 0 0 0-.115-.099zM12 6.5a5.5 5.5 0 1 1-11 0 5.5 5.5 0 0 1 11 0"/>
        </svg>
        Search
      </button>
    </div>

    <!-- Pending attachments -->
    {#if pending.length > 0}
      <div class="pending-atts">
        {#each pending as att, i}
          <span class="att-chip {CHIP_COLOR[att.type] ?? 'chip-accent'}">
            {CHIP_ICON[att.type] ?? '📎'} {att.name}
            <button class="chip-rm" onclick={() => removeAtt(i)}>×</button>
          </span>
        {/each}
      </div>
    {/if}

    <!-- Text + send -->
    <div class="input-row">
      <textarea
        bind:this={taEl}
        bind:value={text}
        oninput={autoGrow}
        onkeydown={onKeydown}
        placeholder="Ask anything…"
        rows={1}
      ></textarea>
      <button class="send-btn" onclick={send} disabled={!text.trim() && !pending.length}>
        <svg viewBox="0 0 16 16" fill="white">
          <path d="M15.854.146a.5.5 0 0 1 .11.54l-5.819 14.547a.75.75 0 0 1-1.329.124l-3.178-4.995L.643 7.184a.75.75 0 0 1 .124-1.33L15.314.037a.5.5 0 0 1 .54.11"/>
        </svg>
      </button>
    </div>
    <div class="hint">Enter to send · Shift+Enter for new line</div>
  </div>
</div>

<style>
.input-zone {
  padding: 10px 36px 16px; flex-shrink: 0;
  max-width: 860px; width: 100%; align-self: center;
}

.input-card {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 14px;
  transition: border-color 0.15s;
}
.input-card:focus-within { border-color: rgba(124,106,247,0.45); }

.toolbar {
  display: flex; align-items: center; gap: 4px;
  padding: 7px 9px 0;
}
.sep { width: 1px; height: 13px; background: var(--border); margin: 0 2px; }
.tool-btn {
  display: flex; align-items: center; gap: 4px;
  padding: 4px 8px; border-radius: 5px;
  background: transparent; border: none;
  color: var(--text-3); font-size: 12px; cursor: pointer;
  font-family: inherit; transition: all 0.1s;
}
.tool-btn svg { width: 12px; height: 12px; }
.tool-btn:hover { background: var(--surface-2); color: var(--text-2); }

.pending-atts {
  display: flex; flex-wrap: wrap; gap: 5px;
  padding: 6px 9px 0;
}

.att-chip {
  display: inline-flex; align-items: center; gap: 4px;
  padding: 3px 8px; border-radius: 20px;
  font-size: 11.5px; font-weight: 500;
  border: 1px solid transparent;
}
.chip-rm {
  background: transparent; border: none; cursor: pointer;
  color: inherit; opacity: .5; font-size: 14px; line-height: 1;
  padding: 0 0 0 2px; font-family: inherit;
}
.chip-rm:hover { opacity: 1; }

.chip-green  { background: rgba(74,222,128,0.08);  border-color: rgba(74,222,128,0.25);  color: var(--green);  }
.chip-yellow { background: rgba(251,191,36,0.08);  border-color: rgba(251,191,36,0.25);  color: var(--yellow); }
.chip-blue   { background: rgba(96,165,250,0.08);  border-color: rgba(96,165,250,0.25);  color: var(--blue);   }
.chip-red    { background: rgba(248,113,113,0.08); border-color: rgba(248,113,113,0.25); color: var(--red);    }
.chip-accent { background: rgba(124,106,247,0.08); border-color: rgba(124,106,247,0.25); color: var(--accent); }
.chip-dim    { background: rgba(255,255,255,0.04); border-color: rgba(255,255,255,0.1);  color: var(--text-2); }

.input-row {
  display: flex; align-items: flex-end; gap: 8px;
  padding: 6px 9px 8px;
}

textarea {
  flex: 1; background: transparent; border: none; outline: none;
  color: var(--text); font-size: 13.5px; resize: none;
  font-family: inherit; line-height: 1.5;
  min-height: 22px; max-height: 140px;
}
textarea::placeholder { color: var(--text-3); }

.send-btn {
  width: 29px; height: 29px; background: var(--accent); border: none;
  border-radius: 7px; cursor: pointer;
  display: flex; align-items: center; justify-content: center;
  flex-shrink: 0; transition: opacity 0.1s;
}
.send-btn:disabled { opacity: .35; cursor: default; }
.send-btn:not(:disabled):hover { opacity: 0.85; }
.send-btn svg { width: 12px; height: 12px; }

.hint { font-size: 11px; color: var(--text-3); text-align: right; padding: 0 10px 5px; }
</style>
