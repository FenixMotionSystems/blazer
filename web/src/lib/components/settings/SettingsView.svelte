<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { SUPPORTS_DIRECT_PROVIDER } from '$lib/runtime';
  import { app }                              from '$lib/stores/app.svelte';
  import {
    conn,
    isServerMode as isServerConnectionMode,
    persistConfig,
  } from '$lib/stores/connection.svelte';
  import ConnectionSection from './sections/ConnectionSection.svelte';
  import ProvidersSection from './sections/ProvidersSection.svelte';
  import CapabilitiesSection from './sections/CapabilitiesSection.svelte';
  import RoutingSection from './sections/RoutingSection.svelte';
  import ApiKeysSection from './sections/ApiKeysSection.svelte';

  // Persist config to localStorage whenever any field changes
  $effect(() => {
    // Read all fields so Svelte tracks them as dependencies
    void conn.config.mode;
    void conn.config.serverUrl;
    void conn.config.apiToken;
    void conn.config.providerKind;
    void conn.config.directBaseUrl;
    void conn.config.apiKey;
    void conn.config.model;
    persistConfig();
  });

  function back() {
    app.modal = null;
  }

  const copy = $derived(copyFor(app.locale));

  const isServerMode = $derived(isServerConnectionMode(conn.config));

  type SettingsSection = 'connection' | 'account' | 'providers' | 'routing' | 'capabilities' | 'general' | 'memory' | 'skills' | 'mcp';
  let activeSection = $state<SettingsSection>('connection');

  const NAV_SECTIONS = $derived(
    [
      { id: 'general'     as SettingsSection, label: 'General' },
      { id: 'connection'  as SettingsSection, label: copy.connection },
      { id: 'account'     as SettingsSection, label: copy.account },
      { id: 'providers'   as SettingsSection, label: copy.providers },
      { id: 'routing'     as SettingsSection, label: copy.routing },
      { id: 'capabilities' as SettingsSection, label: copy.capabilities },
      { id: 'memory'      as SettingsSection, label: 'Memoria' },
      { id: 'skills'      as SettingsSection, label: 'Skills' },
      { id: 'mcp'         as SettingsSection, label: 'MCP' },
    ].filter((s) => s.id === 'general' || s.id === 'connection' || isServerMode)
  );

  $effect(() => {
    if (!SUPPORTS_DIRECT_PROVIDER && conn.config.mode !== 'server') {
      conn.config.mode = 'server';
    }
  });

</script>

<div class="settings-view">

  <div class="s-layout">
    <nav class="s-nav">
      {#each NAV_SECTIONS as s}
        <button
          class="s-nav-item"
          class:active={activeSection === s.id}
          type="button"
          onclick={() => (activeSection = s.id)}
        >{s.label}</button>
      {/each}
    </nav>
    <div class="s-panel">

    {#if activeSection === 'connection'}
      <ConnectionSection />
    {/if}

    {#if activeSection === 'account' && isServerMode}
      <ApiKeysSection />
    {/if}

    {#if activeSection === 'providers' && isServerMode}
      <ProvidersSection />
    {/if}

    {#if activeSection === 'routing' && isServerMode}
      <RoutingSection />
    {/if}

    {#if activeSection === 'capabilities' && isServerMode}
      <CapabilitiesSection />
    {/if}

    {#if activeSection === 'general'}
      <section class="card">
        <div class="card-label">General</div>
        <div class="field">
          <label class="flabel">Tema</label>
          <div class="preset-row">
            <button class="preset-btn" class:active-pill={app.theme === 'dark'} onclick={() => app.theme = 'dark'}>_Oscuro_</button>
            <button class="preset-btn" class:active-pill={app.theme === 'light'} onclick={() => app.theme = 'light'}>_Claro_</button>
          </div>
        </div>
        <div class="field">
          <label class="flabel">Idioma</label>
          <div class="preset-row">
            <button class="preset-btn" class:active-pill={app.locale === 'es'} onclick={() => app.locale = 'es'}>Español</button>
            <button class="preset-btn" class:active-pill={app.locale === 'en'} onclick={() => app.locale = 'en'}>English</button>
          </div>
        </div>
      </section>
    {/if}

    {#if activeSection === 'memory' && isServerMode}
      <section class="card">
        <div class="card-label">Memoria</div>
        <p class="hint-box" style="margin:0">Gestiona los niveles de memoria del proyecto. Cada proyecto puede tener su propia memoria o compartir con otros.</p>
        <div class="field">
          <label class="flabel">Scopes de memoria</label>
          <div class="hint-box">
            <div style="display:flex;flex-direction:column;gap:6px;">
              <div><strong>Proyecto</strong> — Memoria aislada por proyecto</div>
              <div><strong>Global</strong> — Memoria compartida entre proyectos</div>
              <div><strong>Conversación</strong> — Memoria por sesión de chat</div>
            </div>
          </div>
        </div>
      </section>
    {/if}

    {#if activeSection === 'skills' && isServerMode}
      <section class="card">
        <div class="card-label">Skills</div>
        <p class="hint-box" style="margin:0">Skills son módulos de conocimiento que el agente puede cargar dinámicamente.</p>
        <div class="field">
          <label class="flabel">Skills disponibles</label>
          <div class="hint-box">
            <div style="display:flex;flex-direction:column;gap:6px;">
              <div><strong>Chat</strong> — Skills para conversación</div>
              <div><strong>Coder</strong> — Skills para desarrollo de código</div>
            </div>
          </div>
        </div>
      </section>
    {/if}

    {#if activeSection === 'mcp' && isServerMode}
      <section class="card">
        <div class="card-label">MCP / Conectores</div>
        <p class="hint-box" style="margin:0">Model Context Protocol permite conectar servidores MCP externos como herramientas para los agentes. Esta sección está preparada para su uso futuro.</p>
        <div class="field">
          <label class="flabel">Servidores MCP</label>
          <div class="hint-box">
            <div style="display:flex;flex-direction:column;gap:6px;">
              <div style="color:var(--text-3);font-style:italic;">No hay servidores MCP configurados aún</div>
            </div>
          </div>
        </div>
      </section>
    {/if}

    </div>
  </div>
</div>

<style>
.settings-view {
  display: flex; flex-direction: column;
  height: 100%; overflow: hidden;
  background: var(--bg);
}

/* Layout */
.s-layout {
  flex: 1; min-height: 0;
  display: grid; grid-template-columns: 200px 1fr;
}
.s-nav {
  border-right: 1px solid var(--border);
  padding: 16px 8px; display: flex; flex-direction: column; gap: 2px;
  overflow-y: auto;
}
.s-nav-item {
  text-align: left; padding: 8px 12px; border-radius: 8px;
  background: transparent; border: none; color: var(--text-dim);
  font-size: 13px; cursor: pointer;
}
.s-nav-item:hover { background: var(--bg-hover); color: var(--text); }
.s-nav-item.active { background: var(--accent-soft, var(--bg-hover)); color: var(--text); font-weight: 600; }
.s-panel {
  overflow-y: auto;
  padding: 24px; display: flex; flex-direction: column; gap: 16px;
  max-width: 720px; width: 100%;
}

/* Shared section styles. The section cards now live in child components
   (ConnectionSection, ProvidersSection, RoutingSection, CapabilitiesSection),
   which render inside .s-panel. Svelte scopes styles per-component, so these
   are wrapped in `.s-panel :global(...)` to reach the children without
   globalizing generic names like .card (which JobForm/SwarmAgentPanel also
   define locally). .s-panel is unique to settings, so there is no leakage. */
.s-panel :global(.card) {
  background: var(--surface); border: 1px solid var(--border);
  border-radius: 12px; padding: 18px 20px;
  display: flex; flex-direction: column; gap: 14px;
  transition: border-color 0.2s;
}
.s-panel :global(.card:hover) { border-color: var(--border-2); }
.s-panel :global(.card-label) {
  font-size: 10px; font-weight: 600; letter-spacing: 0.08em;
  text-transform: uppercase; color: var(--text-3);
}

/* Connection mode grid */
.s-panel :global(.mode-grid) {
  display: grid; grid-template-columns: 1fr 1fr; gap: 6px;
}
.s-panel :global(.mode-card) {
  background: var(--bg); border: 1px solid var(--border-2);
  border-radius: var(--r-sm); padding: 10px 12px;
  text-align: left; cursor: pointer; transition: all 0.18s;
  font-family: inherit;
}
.s-panel :global(.mode-card:hover) { border-color: rgba(155,135,255,0.35); transform: translateY(-1px); }
.s-panel :global(.mode-card.active) {
  border-color: var(--accent); background: var(--accent-soft);
  box-shadow: 0 0 0 2px rgba(155,135,255,0.06);
}
.s-panel :global(.mc-label) { font-size: 12.5px; font-weight: 500; color: var(--text); margin-bottom: 2px; }
.s-panel :global(.mc-desc)  { font-size: 11px; color: var(--text-3); }
.s-panel :global(.mode-card.active .mc-label) { color: var(--accent); }

/* Fields */
.s-panel :global(.field) { display: flex; flex-direction: column; gap: 5px; }
.s-panel :global(.flabel) { font-size: 11.5px; color: var(--text-2); font-weight: 500; }
.s-panel :global(.finput) {
  background: var(--bg); border: 1px solid var(--border-2);
  color: var(--text); padding: 8px 10px; border-radius: var(--r-sm);
  font-size: 12.5px; font-family: inherit; outline: none;
  transition: border-color 0.2s, box-shadow 0.2s; appearance: none; flex: 1;
  /* force text color on <select> in all browsers */
  color-scheme: dark;
}
:root.light .s-panel :global(.finput) { color-scheme: light; }
.s-panel :global(.finput:focus) {
  border-color: rgba(155,135,255,0.5);
  box-shadow: 0 0 0 2px rgba(155,135,255,0.06);
}
.s-panel :global(.finput::placeholder) { color: var(--text-3); }
.s-panel :global(.select-wrap) {
  position: relative;
}
.s-panel :global(.select-wrap::after) {
  content: '▾';
  position: absolute;
  right: 12px;
  top: 50%;
  transform: translateY(-50%);
  color: var(--text-3);
  pointer-events: none;
  font-size: 12px;
}
.s-panel :global(.fselect) {
  padding-right: 30px;
}
.s-panel :global(.preset-row) {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.s-panel :global(.preset-btn) {
  padding: 6px 10px;
  background: var(--surface-2);
  border: 1px solid var(--border-2);
  color: var(--text-2);
  border-radius: var(--r-sm);
  cursor: pointer;
  font-size: 12px;
  font-family: inherit;
  transition: all 0.15s;
}
.s-panel :global(.preset-btn:hover) {
  border-color: var(--accent);
  color: var(--accent);
  transform: translateY(-1px);
}
.s-panel :global(.preset-btn.active-pill) {
  border-color: var(--accent);
  color: var(--accent);
  background: var(--accent-soft);
}
.s-panel :global(.input-row) { display: flex; gap: 6px; }
.s-panel :global(.test-btn) {
  padding: 0 14px; background: var(--surface-2);
  border: 1px solid var(--border-2); color: var(--text-2);
  border-radius: var(--r-sm); cursor: pointer; font-size: 12.5px;
  font-family: inherit; white-space: nowrap; flex-shrink: 0;
  transition: all 0.18s;
}
.s-panel :global(.test-btn:hover:not(:disabled)) {
  border-color: var(--accent); color: var(--accent);
  transform: translateY(-1px);
}
.s-panel :global(.test-btn:disabled) { opacity: .4; cursor: default; }
.s-panel :global(.icon-btn) {
  width: 36px; background: var(--surface-2); border: 1px solid var(--border-2);
  border-radius: var(--r-sm); cursor: pointer; color: var(--text-3);
  display: flex; align-items: center; justify-content: center;
  flex-shrink: 0; transition: all 0.15s;
}
.s-panel :global(.icon-btn:hover) { color: var(--text-2); }
.s-panel :global(.icon-btn svg) { width: 13px; height: 13px; }

/* Connection status */
.s-panel :global(.conn-status) {
  font-size: 11.5px; color: var(--text-3); padding-left: 2px;
}
.s-panel :global(.s-ok)  { color: var(--green); }
.s-panel :global(.s-err) { color: var(--red); }
.s-panel :global(.s-busy) { color: var(--yellow); }
.s-panel :global(.hint-box) {
  font-size: 11.5px;
  color: var(--text-3);
  line-height: 1.5;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
  padding: 10px 12px;
}

/* Capabilities */
.s-panel :global(.caps-grid) {
  display: grid; grid-template-columns: 1fr 1fr 1fr; gap: 6px;
}
.s-panel :global(.cap-item) {
  display: flex; align-items: center; gap: 6px;
  font-size: 12px; padding: 6px 8px;
  background: var(--bg); border-radius: var(--r-sm);
  border: 1px solid var(--border);
  transition: all 0.15s;
}
.s-panel :global(.cap-dot) {
  width: 6px; height: 6px; border-radius: 50%; flex-shrink: 0;
  transition: all 0.2s;
}
.s-panel :global(.cap-on .cap-dot) { background: var(--green); box-shadow: 0 0 6px rgba(74,222,128,0.5); }
.s-panel :global(.cap-off .cap-dot) { background: var(--text-3); }
.s-panel :global(.cap-on)  { color: var(--text-2); }
.s-panel :global(.cap-off) { color: var(--text-3); }

.s-panel :global(.backend-grid) {
  display: grid;
  grid-template-columns: 1fr;
  gap: 6px;
}
.s-panel :global(.backend-chip) {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 8px 10px;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
}
.s-panel :global(.chip-k) {
  color: var(--text-3);
  font-size: 10.5px;
  text-transform: uppercase;
  letter-spacing: 0.06em;
}
.s-panel :global(.chip-v) {
  color: var(--text-2);
  font-size: 12px;
  word-break: break-word;
}

/* Model info */
.s-panel :global(.model-row) {
  display: flex; gap: 8px; align-items: center;
  padding-top: 4px; font-size: 12px;
}
.s-panel :global(.model-k) { color: var(--text-3); min-width: 48px; }
.s-panel :global(.model-v) { color: var(--text-2); font-family: var(--font-mono); }

/* Provider list */
.s-panel :global(.provider-list) {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.s-panel :global(.provider-row) {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 10px 12px;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
}
.s-panel :global(.prov-name) {
  font-size: 13px;
  font-weight: 600;
  color: var(--text);
}
.s-panel :global(.prov-endpoint) {
  font-size: 10.5px;
  color: var(--text-3);
}
.s-panel :global(.btn-danger) {
  padding: 6px 12px;
  border-radius: var(--r-sm);
  border: 1px solid rgba(248, 113, 113, 0.3);
  background: rgba(248, 113, 113, 0.1);
  color: var(--red);
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
  transition: all 0.15s;
}
.s-panel :global(.btn-danger:hover) {
  background: rgba(248, 113, 113, 0.2);
  border-color: rgba(248, 113, 113, 0.5);
}

@media (max-width: 720px) {
  .s-layout {
    grid-template-columns: 1fr;
    grid-template-rows: auto 1fr;
  }
  .s-nav {
    flex-direction: row;
    overflow-x: auto;
    border-right: none;
    border-bottom: 1px solid var(--border);
    padding: 8px 12px;
    gap: 6px;
    align-items: center;
    scrollbar-width: none;
  }
  .s-nav::-webkit-scrollbar {
    display: none;
  }
  .s-nav-item {
    text-align: center;
    white-space: nowrap;
    padding: 6px 12px;
  }
  .s-panel { padding: 16px; }
  .s-panel :global(.caps-grid) { grid-template-columns: 1fr 1fr; }
  .s-panel :global(.mode-grid) { grid-template-columns: 1fr; }
}
</style>
