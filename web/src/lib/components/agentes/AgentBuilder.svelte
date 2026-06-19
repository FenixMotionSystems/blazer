<script lang="ts">
  import { onMount } from 'svelte';
  import { app, fetchProjects, enterProject } from '$lib/stores/app.svelte';
  import { serverFetch } from '$lib/stores/connection.svelte';

  interface AgentDef {
    name: string;
    description: string;
    system_prompt: string;
    permission_mode: string;
    max_iterations: number | null;
    recommended_model: string | null;
    tools_blocked: string[];
    conversation_starters: string[];
    knowledge: string[];
    mcp: string[];
    generation: {
      temperature: number | null;
      enable_thinking: boolean | null;
    };
  }

  let selectedSlug = $state<string>('');
  let newProjectName = $state<string>('');
  let activeTab = $state<'configure' | 'preview'>('configure');

  const project = $derived(
    selectedSlug && selectedSlug !== 'NEW_PROJECT'
      ? app.projects.find(p => p.slug === selectedSlug) ?? null
      : null
  );

  let loading = $state(true);
  let saving = $state(false);
  let dirty = $state(false);
  let error = $state<string | null>(null);

  // Form state
  let form = $state<AgentDef>({
    name: '',
    description: '',
    system_prompt: '',
    permission_mode: 'default',
    max_iterations: null,
    recommended_model: null,
    tools_blocked: [],
    conversation_starters: [],
    knowledge: [],
    mcp: [],
    generation: { temperature: null, enable_thinking: null },
  });

  // Available tools (toggled on by default, blocked ones stored)
  const ALL_TOOLS = [
    'bash', 'file_read', 'file_write', 'grep', 'glob',
    'web_fetch', 'web_search', 'canvas', 'image',
    'computer_use', 'memory', 'skills',
  ];

  let newStarter = $state('');
  let newTool = $state('');

  onMount(() => {
    fetchProjects();
    if (app.activeProjectSlug) {
      selectedSlug = app.activeProjectSlug;
    } else {
      selectedSlug = 'NEW_PROJECT';
    }
  });

  $effect(() => {
    if (selectedSlug) {
      loadAgent();
    }
  });

  async function loadAgent() {
    if (!selectedSlug || selectedSlug === 'NEW_PROJECT') {
      form = {
        name: '',
        description: '',
        system_prompt: '',
        permission_mode: 'default',
        max_iterations: null,
        recommended_model: null,
        tools_blocked: [],
        conversation_starters: [],
        knowledge: [],
        mcp: [],
        generation: { temperature: null, enable_thinking: null },
      };
      loading = false;
      return;
    }
    loading = true;
    error = null;
    try {
      const res = await serverFetch(`/api/projects/${selectedSlug}/agent`);
      if (res.status === 404) {
        // No agent yet — start with defaults
        form = {
          name: project?.name ?? selectedSlug,
          description: '',
          system_prompt: '',
          permission_mode: 'default',
          max_iterations: null,
          recommended_model: null,
          tools_blocked: [],
          conversation_starters: [],
          knowledge: [],
          mcp: [],
          generation: { temperature: null, enable_thinking: null },
        };
      } else if (res.ok) {
        const def = await res.json();
        form = { ...form, ...def };
      }
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }

  async function saveAgent() {
    saving = true;
    error = null;
    let targetSlug = selectedSlug;
    try {
      if (targetSlug === 'NEW_PROJECT') {
        const projectName = newProjectName.trim();
        if (!projectName) {
          error = app.locale === 'en' ? 'Project name is required' : 'El nombre del proyecto es obligatorio';
          saving = false;
          return;
        }

        const projRes = await serverFetch('/api/projects', {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ name: projectName }),
        });
        if (!projRes.ok) {
          const body = await projRes.json().catch(() => ({}));
          error = body.error ?? `HTTP ${projRes.status}`;
          saving = false;
          return;
        }
        const projData = await projRes.json();
        targetSlug = projData.slug;
      }

      const res = await serverFetch(`/api/projects/${targetSlug}/agent`, {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(form),
      });
      if (!res.ok) {
        const body = await res.json().catch(() => ({}));
        error = body.error ?? `HTTP ${res.status}`;
        return;
      }
      dirty = false;
      fetchProjects();
      enterProject(targetSlug);
      app.showAgentBuilder = false;
    } catch (e) {
      error = String(e);
    } finally {
      saving = false;
    }
  }

  function markDirty() { dirty = true; }

  function addConversationStarter() {
    const text = newStarter.trim();
    if (!text) return;
    form.conversation_starters = [...form.conversation_starters, text];
    newStarter = '';
    markDirty();
  }

  function removeConversationStarter(idx: number) {
    form.conversation_starters = form.conversation_starters.filter((_, i) => i !== idx);
    markDirty();
  }

  function toggleTool(tool: string) {
    const idx = form.tools_blocked.indexOf(tool);
    if (idx >= 0) {
      form.tools_blocked = form.tools_blocked.filter(t => t !== tool);
    } else {
      form.tools_blocked = [...form.tools_blocked, tool];
    }
    markDirty();
  }

  function isToolEnabled(tool: string): boolean {
    return !form.tools_blocked.includes(tool);
  }

  // --- Test chat (right pane) ---
  let testMessages = $state<Array<{ role: 'user' | 'assistant'; content: string }>>([]);
  let testInput = $state('');
  let testGenerating = $state(false);

  async function sendTestMessage() {
    const text = testInput.trim();
    if (!text || testGenerating) return;
    testInput = '';
    testMessages = [...testMessages, { role: 'user', content: text }];
    testGenerating = true;

    try {
      const res = await serverFetch('/api/backend/complete', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({
          system: `You are ${form.name}. ${form.system_prompt}\n\n[PREVIEW MODE - tools are disabled, describe what you would do instead of executing]`,
          prompt: text,
          max_tokens: 1024,
        }),
      });
      if (res.ok) {
        const data = await res.json();
        testMessages = [...testMessages, { role: 'assistant', content: data.content ?? '' }];
      }
    } catch {
      testMessages = [...testMessages, { role: 'assistant', content: '[Error connecting to backend]' }];
    } finally {
      testGenerating = false;
    }
  }

  async function handleKnowledgeUpload(e: Event) {
    const input = e.target as HTMLInputElement;
    const files = input.files;
    if (!files || files.length === 0 || !selectedSlug || selectedSlug === 'NEW_PROJECT') {
      if (selectedSlug === 'NEW_PROJECT') {
        error = app.locale === 'en'
          ? 'Save the agent and project first to enable knowledge uploads.'
          : 'Guarda el agente y el proyecto primero para habilitar la carga de archivos de conocimiento.';
      }
      return;
    }

    const formData = new FormData();
    for (const file of files) {
      formData.append('file', file);
    }

    try {
      const res = await serverFetch(`/api/projects/${selectedSlug}/knowledge`, {
        method: 'POST',
        body: formData,
      });
      if (res.ok) {
        const data = await res.json();
        if (data.files) {
          form.knowledge = [...form.knowledge, ...data.files];
          markDirty();
        }
      }
    } catch (e) {
      error = String(e);
    } finally {
      input.value = '';
    }
  }
</script>

<div class="agent-builder">
  <!-- Tab selector for mobile/narrow viewports -->
  <div class="builder-tabs">
    <button type="button" class="tab-btn" class:active={activeTab === 'configure'} onclick={() => activeTab = 'configure'}>
      Configurar
    </button>
    <button type="button" class="tab-btn" class:active={activeTab === 'preview'} onclick={() => activeTab = 'preview'}>
      Probar agente
    </button>
  </div>

  <!-- Left pane: Configurar form -->
  <div class="builder-form" class:hidden={activeTab !== 'configure'}>
    <div class="form-header">
      <h3>Configurar</h3>
      {#if dirty}
        <button class="save-btn" onclick={saveAgent} disabled={saving}>
          {saving ? 'Guardando…' : 'Guardar'}
        </button>
      {/if}
    </div>

    {#if loading}
      <div class="loading">Cargando…</div>
    {:else}
      <div class="form-body">
        {#if error}
          <div class="form-error">{error}</div>
        {/if}

        <!-- Name -->
        <label class="field-label">Nombre
          <input type="text" bind:value={form.name} oninput={markDirty} placeholder="Mi agente" />
        </label>

        <!-- Description -->
        <label class="field-label">Descripción
          <input type="text" bind:value={form.description} oninput={markDirty} placeholder="Qué hace este agente" />
        </label>

        <!-- Instructions -->
        <label class="field-label">Instrucciones
          <textarea rows="6" bind:value={form.system_prompt} oninput={markDirty} placeholder="Eres un asistente que…"></textarea>
        </label>

        <!-- Conversation Starters -->
        <div class="field-label">
          Iniciadores de conversación
          <div class="starters-list">
            {#each form.conversation_starters as starter, i}
              <div class="starter-chip">
                <span>{starter}</span>
                <button onclick={() => removeConversationStarter(i)} title="Quitar">×</button>
              </div>
            {/each}
          </div>
          <div class="starter-add">
            <input type="text" bind:value={newStarter} placeholder="Nuevo iniciador…" onkeydown={(e) => { if (e.key === 'Enter') addConversationStarter(); }} />
            <button onclick={addConversationStarter}>+</button>
          </div>
        </div>

        <!-- Tools -->
        <div class="field-label">
          Herramientas
          <div class="tools-grid">
            {#each ALL_TOOLS as tool}
              <button
                class="tool-toggle"
                class:enabled={isToolEnabled(tool)}
                onclick={() => toggleTool(tool)}
              >
                {tool}
              </button>
            {/each}
          </div>
          <div class="tools-hint">Las herramientas están habilitadas por defecto. Bloquea las que no quieras.</div>
        </div>

        <!-- Recommended Model -->
        <label class="field-label">Modelo recomendado
          <input type="text" bind:value={form.recommended_model} oninput={markDirty} placeholder="La usuaria elige (por defecto)" />
        </label>

        <!-- Knowledge -->
        <div class="field-label">
          Knowledge
          {#if selectedSlug === 'NEW_PROJECT'}
            <div class="empty-knowledge">
              {app.locale === 'en'
                ? 'Save the agent and project first to enable knowledge uploads.'
                : 'Guarda el agente y el proyecto primero para habilitar la carga de archivos de conocimiento.'}
            </div>
          {:else}
            {#if form.knowledge.length > 0}
              <div class="knowledge-list">
                {#each form.knowledge as file}
                  <div class="knowledge-chip">{file}</div>
                {/each}
              </div>
            {:else}
              <div class="empty-knowledge">Sin archivos aún</div>
            {/if}
            <div class="knowledge-upload">
              <label class="upload-btn">
                <svg viewBox="0 0 16 16" fill="currentColor"><path d="M.5 9.9a.5.5 0 0 1 .5.5v2.5a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-2.5a.5.5 0 0 1 1 0v2.5a2 2 0 0 1-2 2H2a2 2 0 0 1-2-2v-2.5a.5.5 0 0 1 .5-.5z"/><path d="M7.646 1.146a.5.5 0 0 1 .708 0l3 3a.5.5 0 0 1-.708.708L8.5 2.707V11.5a.5.5 0 0 1-1 0V2.707L5.354 4.854a.5.5 0 1 1-.708-.708l3-3z"/></svg>
                Cargar archivos
                <input type="file" multiple accept=".md,.txt,.pdf" hidden onchange={handleKnowledgeUpload} />
              </label>
            </div>
          {/if}
        </div>

        <!-- Target Project -->
        <label class="field-label">
          {app.locale === 'en' ? 'Target Project' : 'Proyecto destino'}
          <select bind:value={selectedSlug} onchange={markDirty}>
            {#each app.projects as p}
              <option value={p.slug}>{p.name}</option>
            {/each}
            <option value="NEW_PROJECT">{app.locale === 'en' ? 'Nuevo proyecto…' : 'Nuevo proyecto…'}</option>
          </select>
        </label>

        {#if selectedSlug === 'NEW_PROJECT'}
          <label class="field-label">
            {app.locale === 'en' ? 'New Project Name' : 'Nombre del nuevo proyecto'}
            <input type="text" bind:value={newProjectName} oninput={markDirty} placeholder={app.locale === 'en' ? 'e.g. My App' : 'ej. Mi Aplicación'} />
          </label>
        {/if}
      </div>
    {/if}
  </div>

  <!-- Right pane: test/preview chat -->
  <div class="builder-chat" class:hidden={activeTab !== 'preview'}>
    <div class="chat-header">
      <h3>Preview</h3>
      <span class="preview-badge">Sin ejecución de herramientas</span>
    </div>
    <div class="chat-messages">
      {#if testMessages.length === 0}
        <div class="chat-empty">
          Envía un mensaje para probar cómo responde tu agente (sin ejecutar herramientas).
        </div>
      {/if}
      {#each testMessages as msg}
        <div class="chat-msg" class:user={msg.role === 'user'} class:assistant={msg.role === 'assistant'}>
          <div class="msg-role">{msg.role === 'user' ? 'Tú' : (form.name || 'Agente')}</div>
          <div class="msg-content">{msg.content}</div>
        </div>
      {/each}
      {#if testGenerating}
        <div class="chat-msg assistant">
          <div class="msg-role">{form.name || 'Agente'}</div>
          <div class="msg-content typing">Pensando…</div>
        </div>
      {/if}
    </div>
    <div class="chat-input-wrap">
      <input
        type="text"
        bind:value={testInput}
        placeholder="Probar el agente…"
        onkeydown={(e) => { if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); sendTestMessage(); } }}
        disabled={testGenerating}
      />
      <button onclick={sendTestMessage} disabled={testGenerating || !testInput.trim()}>
        <svg viewBox="0 0 16 16" fill="currentColor"><path d="M15.854.146a.5.5 0 0 1 .11.54l-5.819 14.547a.75.75 0 0 1-1.329.124l-3.178-4.995L.643 7.184a.75.75 0 0 1 .124-1.33L15.314.037a.5.5 0 0 1 .54.11z"/></svg>
      </button>
    </div>
  </div>
</div>

<style>
  .agent-builder {
    display: flex;
    height: 100%;
    overflow: hidden;
  }

  /* Left: form */
  .builder-form {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    border-right: 1px solid var(--border);
    overflow-y: auto;
  }
  .form-header {
    display: flex; align-items: center; justify-content: space-between;
    padding: 16px 20px; border-bottom: 1px solid var(--border);
    flex-shrink: 0;
  }
  .form-header h3 { font-size: 15px; font-weight: 600; color: var(--text); margin: 0; }
  .save-btn {
    padding: 6px 16px; border-radius: var(--r-sm);
    background: var(--accent); color: #fff; border: none;
    font-size: 12.5px; font-weight: 500; cursor: pointer;
    font-family: inherit; transition: all 0.15s;
  }
  .save-btn:hover { filter: brightness(1.1); }
  .save-btn:disabled { opacity: 0.5; cursor: not-allowed; }

  .loading { padding: 40px 20px; color: var(--text-3); text-align: center; }

  .form-body {
    padding: 16px 20px; display: flex; flex-direction: column; gap: 16px;
  }
  .form-error {
    padding: 8px 12px; background: rgba(248,113,113,0.1); border: 1px solid rgba(248,113,113,0.3);
    border-radius: var(--r-sm); color: var(--red); font-size: 12px;
  }

  .field-label {
    display: flex; flex-direction: column; gap: 5px;
    font-size: 12px; font-weight: 600; color: var(--text-2);
  }
  .field-label input, .field-label textarea, .field-label select {
    padding: 8px 10px; border-radius: var(--r-sm);
    border: 1px solid var(--border); background: var(--bg);
    color: var(--text); font-size: 13px; font-family: inherit;
    resize: vertical;
  }
  .field-label input:focus, .field-label textarea:focus, .field-label select:focus {
    outline: none; border-color: var(--accent);
  }

  /* Starters */
  .starters-list { display: flex; flex-wrap: wrap; gap: 6px; }
  .starter-chip {
    display: flex; align-items: center; gap: 4px;
    padding: 4px 8px; background: var(--surface-2); border-radius: var(--r-sm);
    font-size: 12px; color: var(--text-2);
  }
  .starter-chip button {
    background: none; border: none; color: var(--text-3);
    cursor: pointer; font-size: 14px; padding: 0 2px;
  }
  .starter-chip button:hover { color: var(--red); }
  .starter-add { display: flex; gap: 6px; }
  .starter-add input { flex: 1; }
  .starter-add button {
    padding: 4px 10px; background: var(--surface-2); border: 1px solid var(--border);
    border-radius: var(--r-sm); color: var(--text); cursor: pointer; font-size: 14px;
  }

  /* Tools */
  .tools-grid { display: flex; flex-wrap: wrap; gap: 6px; }
  .tool-toggle {
    padding: 5px 10px; border-radius: var(--r-sm);
    border: 1px solid var(--border); background: var(--bg);
    color: var(--text-3); font-size: 11.5px; cursor: pointer;
    font-family: inherit; transition: all 0.15s;
  }
  .tool-toggle.enabled {
    background: var(--accent-soft); border-color: rgba(155,135,255,0.3);
    color: var(--accent);
  }
  .tool-toggle:hover { border-color: var(--accent); }
  .tools-hint { font-size: 11px; color: var(--text-3); font-weight: 400; }

  /* Knowledge */
  .knowledge-list { display: flex; flex-wrap: wrap; gap: 6px; }
  .knowledge-chip {
    padding: 4px 8px; background: var(--surface-2); border-radius: var(--r-sm);
    font-size: 12px; color: var(--text-2);
  }
  .empty-knowledge { font-size: 12px; color: var(--text-3); font-weight: 400; }
  .knowledge-upload { margin-top: 6px; }
  .upload-btn {
    display: inline-flex; align-items: center; gap: 5px;
    padding: 5px 10px; border-radius: var(--r-sm);
    background: var(--surface-2); border: 1px dashed var(--border);
    color: var(--text-3); font-size: 12px; cursor: pointer;
    font-family: inherit; transition: all 0.15s;
  }
  .upload-btn:hover { border-color: var(--accent); color: var(--accent); }
  .upload-btn svg { width: 12px; height: 12px; }

  /* Right: chat */
  .builder-chat {
    flex: 1;
    min-width: 0;
    display: flex; flex-direction: column;
  }
  .chat-header {
    display: flex; align-items: center; gap: 10px;
    padding: 16px 20px; border-bottom: 1px solid var(--border);
    flex-shrink: 0;
  }
  .chat-header h3 { font-size: 15px; font-weight: 600; color: var(--text); margin: 0; }
  .preview-badge {
    font-size: 10px; padding: 3px 8px; border-radius: 10px;
    background: var(--surface-2); color: var(--text-3);
  }

  .chat-messages {
    flex: 1; overflow-y: auto; padding: 16px 20px;
    display: flex; flex-direction: column; gap: 12px;
  }
  .chat-empty {
    flex: 1; display: flex; align-items: center; justify-content: center;
    color: var(--text-3); font-size: 13px; text-align: center; padding: 40px;
  }

  .chat-msg { display: flex; flex-direction: column; gap: 4px; }
  .chat-msg.user { align-items: flex-end; }
  .chat-msg.assistant { align-items: flex-start; }
  .msg-role {
    font-size: 10px; font-weight: 600; text-transform: uppercase;
    letter-spacing: 0.05em; color: var(--text-3);
  }
  .msg-content {
    padding: 10px 14px; border-radius: 12px; font-size: 13px;
    line-height: 1.5; max-width: 85%; color: var(--text);
  }
  .chat-msg.user .msg-content {
    background: var(--accent); color: #fff;
    border-bottom-right-radius: 4px;
  }
  .chat-msg.assistant .msg-content {
    background: var(--surface-2); border-bottom-left-radius: 4px;
  }
  .typing { color: var(--text-3); font-style: italic; }

  .chat-input-wrap {
    display: flex; gap: 8px; padding: 12px 20px;
    border-top: 1px solid var(--border); flex-shrink: 0;
  }
  .chat-input-wrap input {
    flex: 1; padding: 10px 14px; border-radius: var(--r-sm);
    border: 1px solid var(--border); background: var(--bg);
    color: var(--text); font-size: 13px; font-family: inherit;
  }
  .chat-input-wrap input:focus { outline: none; border-color: var(--accent); }
  .chat-input-wrap button {
    width: 38px; height: 38px; border-radius: var(--r-sm);
    background: var(--accent); color: #fff; border: none;
    cursor: pointer; display: flex; align-items: center; justify-content: center;
    transition: filter 0.15s;
  }
  .chat-input-wrap button:hover { filter: brightness(1.1); }
  .chat-input-wrap button:disabled { opacity: 0.4; cursor: not-allowed; }
  .chat-input-wrap button svg { width: 14px; height: 14px; }
  /* Tabs for mobile */
  .builder-tabs {
    display: none;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
    padding: 6px;
    gap: 6px;
    flex-shrink: 0;
  }
  .tab-btn {
    flex: 1;
    padding: 8px 16px;
    border: none;
    background: transparent;
    color: var(--text-3);
    font-size: 13px;
    font-weight: 600;
    cursor: pointer;
    border-radius: var(--r-sm, 7px);
    transition: all 0.15s ease;
    font-family: inherit;
  }
  .tab-btn.active {
    background: rgba(155, 135, 255, 0.12);
    color: var(--accent);
  }

  .builder-form.hidden, .builder-chat.hidden {
    display: none !important;
  }

  @media (max-width: 900px) {
    .agent-builder {
      flex-direction: column;
    }
    .builder-tabs {
      display: flex;
    }
    .builder-form, .builder-chat {
      flex: 1;
      width: 100%;
      height: 100%;
      border-right: none;
    }
  }
</style>
