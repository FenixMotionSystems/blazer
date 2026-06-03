<script lang="ts">
  let isNavigating = $state(false);
  let url = $state('https://github.com/your-username');
  
  // Mock action stream for demo purposes
  let actions = $state([
    { id: 1, type: 'info', text: 'Agent node initialized. System: Linux x64.', time: '10:00' },
    { id: 2, type: 'command', text: 'browser.navigate("https://github.com/your-username")', time: '10:01' },
    { id: 3, type: 'action', text: 'Hovering over profile card...', time: '10:01' },
    { id: 4, type: 'vision', text: 'Analyzing page structure. 14 repos found.', time: '10:02', image: '/favicon.svg' },
    { id: 5, type: 'command', text: 'browser.click("#repositories-tab")', time: '10:03' },
  ]);

  let inputText = $state('');

  function handleIntervention() {
    if (!inputText.trim()) return;
    
    const time = new Date().toLocaleTimeString([], {hour: '2-digit', minute:'2-digit'});
    actions.push({ id: Date.now(), type: 'intervention', text: inputText, time });
    
    const currentInput = inputText;
    inputText = '';

    // Simulate agent response after 1s
    setTimeout(() => {
       actions.push({ 
         id: Date.now() + 1, 
         type: 'info', 
         text: `Acknowledged: "${currentInput}". Adjusting plan...`, 
         time: new Date().toLocaleTimeString([], {hour: '2-digit', minute:'2-digit'}) 
       });
    }, 1000);
  }

  // Thumbnails expanding
  let expandedImage = $state<string | null>(null);
</script>

<div class="computer-panel">
  <!-- Status Bar / Browser Bar -->
  <div class="browser-bar">
    <div class="nav-controls">
      <button class="nav-btn"><svg viewBox="0 0 16 16" fill="currentColor"><path d="M11 2.5a.5.5 0 0 1 0 .7L6.207 8l4.793 4.8a.5.5 0 0 1-.707.7l-5.146-5.147a.5.5 0 0 1 0-.707L10.293 2.5a.5.5 0 0 1 .707 0z"/></svg></button>
      <button class="nav-btn"><svg viewBox="0 0 16 16" fill="currentColor"><path d="M5 2.5a.5.5 0 0 0 0 .7L9.793 8 5 12.8a.5.5 0 0 0 .707.7l5.146-5.147a.5.5 0 0 0 0-.707L5.707 2.5A.5.5 0 0 0 5 2.5z"/></svg></button>
      <button class="nav-btn"><svg viewBox="0 0 16 16" fill="currentColor"><path d="M11.534 7h3.932a.25.25 0 0 1 .192.41l-1.966 2.36a.25.25 0 0 1-.384 0l-1.966-2.36a.25.25 0 0 1 .192-.41zm-11 2h3.932a.25.25 0 0 0 .192-.41L2.692 6.23a.25.25 0 0 0-.384 0L.342 8.59A.25.25 0 0 0 .534 9z"/><path d="M8 3c-1.552 0-2.94.707-3.857 1.818a.5.5 0 1 1-.771-.636A6.002 6.002 0 0 1 13.917 7H12.9A5.002 5.002 0 0 0 8 3zM3.1 9a5.002 5.002 0 0 0 8.757 2.182.5.5 0 1 1 .771.636A6.002 6.002 0 0 1 2.083 9H3.1z"/></svg></button>
    </div>
    <div class="url-bar">
      <div class="lock-icon"><svg viewBox="0 0 16 16" fill="currentColor"><path d="M8 1a2 2 0 0 1 2 2v4H6V3a2 2 0 0 1 2-2m3 6V3a3 3 0 0 0-6 0v4a2 2 0 0 0-2 2v5a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2"/></svg></div>
      <input type="text" bind:value={url} readonly class="url-input" />
    </div>
  </div>

  <!-- Main Split: Feed vs Tools -->
  <div class="computer-layout">
    <div class="action-feed">
      <div class="feed-header">
        <h3>Agent Activity Stream</h3>
        <span class="status-badge live">LIVE</span>
      </div>
      
      <div class="stream-content">
        {#each actions as action}
          <div class="stream-item {action.type}">
            <div class="time">{action.time}</div>
            <div class="content">
              <span class="text">{action.text}</span>
              {#if action.image}
                <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_noninteractive_element_interactions -->
                <img 
                  src={action.image} 
                  alt="Agent Vision Evidence" 
                  class="thumb"
                  onclick={() => expandedImage = action.image}
                />
              {/if}
            </div>
          </div>
        {/each}
      </div>

      <!-- Intervention controls -->
      <div class="agent-interaction">
        <textarea 
          bind:value={inputText} 
          placeholder="Inject human context or steer..." 
          spellcheck="false"
          onkeydown={(e) => { if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); handleIntervention(); } }}
        ></textarea>
        <div class="interaction-tools">
          <button class="btn btn-secondary" onclick={handleIntervention}>Steer</button>
          <button class="btn btn-outline" onclick={handleIntervention}>Annotation</button>
          <button class="btn btn-primary" onclick={handleIntervention}>Inject</button>
        </div>
      </div>
    </div>

    <!-- Agent State Sidebar (e.g. TODOs) -->
    <div class="agent-state-sidebar">
      <div class="module-header">
        <h3>Current Objective</h3>
      </div>
      <div class="objective-card">
        Verify that the user's Github Repositories tab loads properly and the latest commit is visible.
      </div>

      <div class="module-header" style="margin-top: 16px;">
        <h3>Persistent Plan / TODOs</h3>
      </div>
      <div class="todo-list">
        <label class="todo-item done">
          <input type="checkbox" checked disabled>
          <span>Navigate to Github profile</span>
        </label>
        <label class="todo-item active">
          <input type="checkbox" disabled>
          <span>Click repositories tab</span>
        </label>
        <label class="todo-item">
          <input type="checkbox" disabled>
          <span>Extract latest commit date via vision</span>
        </label>
      </div>
    </div>
  </div>
</div>

<!-- Modal for Expanded Image -->
{#if expandedImage}
  <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
  <div class="image-modal-overlay" onclick={() => expandedImage = null}>
    <div class="image-modal-content" onclick={(e) => e.stopPropagation()}>
      <img src={expandedImage} alt="Expanded Vision Frame" />
      <button class="close-modal" onclick={() => expandedImage = null}>×</button>
    </div>
  </div>
{/if}

<style>
  .computer-panel {
    display: flex;
    flex-direction: column;
    height: 100%;
    background: var(--bg);
  }

  .browser-bar {
    display: flex; gap: 12px; align-items: center;
    padding: 10px 16px; background: color-mix(in srgb, var(--surface-2) 60%, transparent);
    border-bottom: 1px solid var(--border);
  }

  .nav-controls { display: flex; gap: 4px; }
  .nav-btn {
    width: 28px; height: 28px; border-radius: 6px; border: none;
    background: transparent; color: var(--text-2); cursor: pointer;
    display: flex; align-items: center; justify-content: center;
  }
  .nav-btn:hover { background: var(--surface); color: var(--text); }
  .nav-btn svg { width: 14px; height: 14px; }

  .url-bar {
    flex: 1; display: flex; align-items: center; gap: 8px;
    background: var(--surface); border: 1px solid var(--border);
    border-radius: 20px; padding: 6px 14px;
  }
  .lock-icon { color: var(--text-3); width: 12px; height: 12px; display: flex; }
  .lock-icon svg { width: 100%; height: 100%; }
  .url-input {
    flex: 1; background: transparent; border: none; color: var(--text);
    font-size: 13px; outline: none; font-family: monospace;
  }

  .computer-layout {
    flex: 1; display: flex; overflow: hidden;
  }

  .action-feed {
    flex: 1; display: flex; flex-direction: column;
    border-right: 1px solid var(--border);
  }

  .feed-header {
    display: flex; justify-content: space-between; align-items: center;
    padding: 16px 24px; border-bottom: 1px dashed var(--border);
  }
  .feed-header h3 { font-size: 14px; font-weight: 600; color: var(--text); }
  .status-badge.live {
    font-size: 10px; font-weight: 800; padding: 2px 6px; border-radius: 4px;
    background: rgba(255,50,50,0.15); color: #ff4a4a; border: 1px solid rgba(255,50,50,0.3);
  }

  .stream-content {
    flex: 1; overflow-y: auto; padding: 20px 24px; display: flex; flex-direction: column; gap: 16px;
  }

  .stream-item {
    display: flex; gap: 12px; font-size: 13.5px;
  }
  .stream-item .time {
    color: var(--text-3); font-family: monospace; font-size: 12px; width: 45px; flex-shrink: 0; padding-top: 2px;
  }
  .stream-item .content {
    flex: 1; background: var(--surface); padding: 12px 14px; border-radius: 8px; border: 1px solid var(--border);
    display: flex; flex-direction: column; gap: 8px;
  }
  .stream-item.intervention .content { background: color-mix(in srgb, var(--accent) 15%, var(--surface)); border-color: rgba(155,135,255,0.3); }
  .stream-item.command .text { font-family: monospace; color: #a18bff; }
  .stream-item.vision .text { color: #f39c12; }

  .thumb {
    width: auto; max-height: 120px; max-width: 200px;
    border-radius: 6px; border: 1px solid var(--border);
    cursor: zoom-in; object-fit: contain; background: color-mix(in srgb, var(--bg) 50%, white);
    transition: transform 0.2s ease;
  }
  .thumb:hover { transform: scale(1.02); border-color: var(--text-3); }

  .agent-interaction {
    padding: 16px 24px 24px; border-top: 1px solid var(--border); background: var(--bg);
  }
  .agent-interaction textarea {
    width: 100%; height: 60px; resize: none; background: var(--surface);
    border: 1px solid var(--border); border-radius: 8px; padding: 12px;
    color: var(--text); font-family: inherit; margin-bottom: 8px; outline: none;
  }
  .agent-interaction textarea:focus { border-color: rgba(155,135,255,0.5); }
  .interaction-tools { display: flex; justify-content: flex-end; gap: 8px; }
  .btn {
    padding: 6px 14px;
    border-radius: 6px;
    font-weight: 600;
    cursor: pointer;
    font-size: 12px;
    border: 1px solid transparent;
    transition: all 0.2s;
    font-family: inherit;
  }
  .btn-primary { background: var(--accent); color: white; }
  .btn-primary:hover { background: color-mix(in srgb, var(--accent) 85%, white); }
  
  .btn-secondary { background: var(--surface-2); color: var(--text-2); border-color: var(--border); }
  .btn-secondary:hover { background: var(--surface); color: var(--text); }
  
  .btn-outline { background: transparent; border-color: var(--text-3); color: var(--text-2); }
  .btn-outline:hover { background: rgba(255,255,255,0.05); color: var(--text); }

  .agent-state-sidebar {
    width: 320px; padding: 20px; background: color-mix(in srgb, var(--surface-2) 30%, transparent);
    overflow-y: auto;
  }

  .module-header h3 { font-size: 11px; text-transform: uppercase; letter-spacing: 0.1em; color: var(--text-3); margin-bottom: 12px; }
  
  .objective-card {
    background: color-mix(in srgb, var(--accent) 5%, var(--surface)); border: 1px solid rgba(155,135,255,0.2);
    padding: 12px; border-radius: 8px; font-size: 12.5px; color: var(--text-2); line-height: 1.4;
  }

  .todo-list { display: flex; flex-direction: column; gap: 6px; }
  .todo-item {
    display: flex; gap: 8px; align-items: flex-start;
    padding: 8px 10px; border-radius: 6px; background: var(--surface); border: 1px solid transparent;
  }
  .todo-item input { margin-top: 3px; }
  .todo-item span { font-size: 13px; color: var(--text-2); line-height: 1.3; }
  .todo-item.done span { text-decoration: line-through; color: var(--text-3); }
  .todo-item.active { border-color: rgba(155,135,255,0.3); background: rgba(155,135,255,0.05); }
  .todo-item.active span { color: var(--text); font-weight: 500; }

  /* Modal */
  .image-modal-overlay {
    position: fixed; inset: 0; background: rgba(0,0,0,0.8); backdrop-filter: blur(4px);
    z-index: 1000; display: flex; align-items: center; justify-content: center; padding: 40px;
  }
  .image-modal-content {
    position: relative; max-width: 100%; max-height: 100%;
    background: var(--surface); border-radius: 12px; overflow: hidden;
    box-shadow: 0 20px 60px rgba(0,0,0,0.5);
  }
  .image-modal-content img { display: block; max-width: 90vw; max-height: 90vh; object-fit: contain; }
  .close-modal {
    position: absolute; top: 16px; right: 16px; width: 32px; height: 32px;
    border-radius: 50%; background: rgba(0,0,0,0.5); color: white; border: none;
    font-size: 20px; display: flex; align-items: center; justify-content: center; cursor: pointer;
    transition: background 0.2s;
  }
  .close-modal:hover { background: rgba(255,255,255,0.2); }
</style>
