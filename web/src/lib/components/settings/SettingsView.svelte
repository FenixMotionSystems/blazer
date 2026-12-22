<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import { copyFor } from '$lib/i18n';
  import { edgeFade } from '$lib/actions/edgeFade';
  import { memoryFileCount, memoryNoteName, memoryScopeLabel, memoryTargets } from '$lib/memoryScopes';
  import { buildMcpServerBody, mcpFormProblem } from '$lib/mcpForm';
  import { mcpNeedsLogin } from '$lib/mcpOAuth';
  import { toasts } from '$lib/stores/toasts.svelte';
  import { SUPPORTS_DIRECT_PROVIDER } from '$lib/runtime';
  import { app, setTheme }                    from '$lib/stores/app.svelte';
  import {
    conn,
    isServerMode as isServerConnectionMode,
    persistConfig,
  } from '$lib/stores/connection.svelte';
  import ConnectionSection from './sections/ConnectionSection.svelte';
  import ProvidersSection from './sections/ProvidersSection.svelte';
  import LocalSlotsSection from './sections/LocalSlotsSection.svelte';
  import CapabilitiesSection from './sections/CapabilitiesSection.svelte';
  import SectionBoundary from '$lib/components/ui/SectionBoundary.svelte';
  import { selectableProviders } from '$lib/providerEnabled';
  import { slotProviderPanels } from '$lib/settings/slotProviders';
  import { isSettingsSection, type SettingsSection } from '$lib/settingsSections';
  import { lastSettingsSection, rememberSettingsSection } from '$lib/settingsSectionMemory';
  import RoutingSection from './sections/RoutingSection.svelte';
  import ApiKeysSection from './sections/ApiKeysSection.svelte';
  import PasswordSection from '$lib/components/auth/PasswordSection.svelte';
  import AssetsSection from './sections/AssetsSection.svelte';
  import ResearchSection from './sections/ResearchSection.svelte';
  import DesignSection from './sections/DesignSection.svelte';
  import GenerationSection from './sections/GenerationSection.svelte';
  import ConnectorsSection from './sections/ConnectorsSection.svelte';
  import PermissionsSection from './sections/PermissionsSection.svelte';
  import NotificationsSection from './sections/NotificationsSection.svelte';
  import CommitSignatureSection from './sections/CommitSignatureSection.svelte';
  import PersonalizationSection from './sections/PersonalizationSection.svelte';
  import SpendSettings from './SpendSettings.svelte';
  import {
    settingsData,
    fetchAssets,
    fetchMemoryIndex,
    fetchMemoryFile,
    saveMemoryFile,
    deleteMemoryFile,
    createMemoryFile,
    moveMemoryFile,
    fetchSkills,
    fetchSkillsSettings,
    fetchGenerationModels,
    setSkillsEnabled,
    fetchMcpOverview,
    upsertMcpServer,
    removeMcpServer,
    mcpServerAction,
    startMcpLogin,
    fetchMcpRegistry,
    type McpRegistryEntry,
    type MemoryIndexEntry,
    type SkillEntry,
  } from '$lib/stores/settingsData.svelte';


  /** The file open in the editor, if any. Memory is managed from here because
   *  a server surface gives the user no filesystem to reach it with — on the
   *  TUI and FenixPad these files sit on their own machine, where an editor
   *  already exists. */
  /** Which scope the list is showing. null = the scopes themselves, which is
   *  the same shape Archivos uses: folders first, then what is inside one. */
  let memoryScope = $state<string | null>(null);
  /** Same shape for Skills, so the two panels read alike. Skills has no editor
   *  yet, so its leaves are inert — and look inert, rather than borrowing a
   *  hover that promises a click. */
  let skillCategory = $state<string | null>(null);
  let memoryOpen = $state<{ scope: string; name: string } | null>(null);
  let memoryDraft = $state('');
  let memoryLoadFailed = $state(false);
  let memoryBusy = $state(false);
  let memoryMsg = $state<string | null>(null);
  let memoryConfirmDelete = $state(false);
  /** De dónde salió la última nota movida (decisión del 13-12, tanda A9):
   *  mientras el aviso de «Movida» está a la vista, un «Deshacer» la devuelve.
   *  Se gasta al usarlo y se va al cerrar la nota o abrir otra. */
  let memoryMovedFrom = $state<{ scope: string; name: string } | null>(null);
  /** La nota que se está creando (lote 206, decisión Memoria 7: «Nueva nota» y
   *  «Mover a…»): dónde nace y con qué nombre. */
  let memoryNewOpen = $state(false);
  let memoryNewScope = $state('workspace');
  let memoryNewName = $state('');

  /** Adding a server by hand: a command starts a process on the machine, a
   *  url points at one that is already running. */
  let mcpName = $state('');
  let mcpCommand = $state('');
  let mcpArgs = $state('');
  let mcpUrl = $state('');
  /** The environment variable a remote server's key is read from. The key
   *  itself is never typed here, so it never reaches this page or the file. */
  let mcpTokenEnv = $state('');
  /** «Trust its “read-only”»: the person's answer to whether a server saying a
   *  tool only reads is enough to skip the question. Off unless checked. */
  let mcpTrustReadOnlyHints = $state(false);
  let mcpBusy = $state<string | null>(null);
  let mcpMsg = $state<string | null>(null);
  let mcpQuery = $state('');
  let mcpCatalogue = $state<McpRegistryEntry[]>([]);
  let mcpCatalogueOpen = $state(false);

  async function addMcpServer() {
    const fields = {
      name: mcpName,
      command: mcpCommand,
      args: mcpArgs,
      url: mcpUrl,
      tokenEnv: mcpTokenEnv,
      trustReadOnlyHints: mcpTrustReadOnlyHints,
    };
    const problem = mcpFormProblem(fields);
    if (problem) {
      mcpMsg = copy[problem];
      return;
    }
    mcpBusy = 'add';
    mcpMsg = null;
    const body = buildMcpServerBody(fields);
    const error = await upsertMcpServer(body);
    mcpBusy = null;
    if (error) {
      mcpMsg = copy.settingsAddFailed.replace('{error}', String(error));
    } else {
      mcpMsg = copy.mcpAdded.replace('{name}', body.name);
      mcpName = '';
      mcpCommand = '';
      mcpArgs = '';
      mcpUrl = '';
      mcpTokenEnv = '';
      mcpTrustReadOnlyHints = false;
    }
  }

  // A server changed state while this list is on screen.
  $effect(() => {
    if (toasts.mcpChanges > 0) void fetchMcpOverview();
  });

  async function runMcpAction(action: 'connect' | 'disconnect' | 'restart', name: string) {
    mcpBusy = `${action}:${name}`;
    mcpMsg = null;
    const error = await mcpServerAction(action, name);
    mcpBusy = null;
    if (error) mcpMsg = `${name}: ${error}`;
  }

  /// A login a browser has to finish: the server answers with the page to
  /// open, and the callback lands back on this same server.
  async function logInMcpServer(name: string) {
    mcpBusy = `login:${name}`;
    mcpMsg = null;
    const outcome = await startMcpLogin(name);
    mcpBusy = null;
    if ('error' in outcome) {
      mcpMsg = `${name}: ${outcome.error}`;
      return;
    }
    window.location.href = outcome.url;
  }

  async function dropMcpServer(name: string) {    mcpBusy = `remove:${name}`;
    mcpMsg = null;
    const error = await removeMcpServer(name);
    mcpBusy = null;
    if (error) mcpMsg = `${name}: ${error}`;
  }

  async function searchMcpCatalogue() {
    mcpCatalogueOpen = true;
    mcpCatalogue = await fetchMcpRegistry(mcpQuery);
  }

  /** Fill the form from a catalogue entry. Deliberately does NOT add it: the
   *  install command runs a process on the server, and that is worth a look
   *  before it happens. */
  function useCatalogueEntry(entry: McpRegistryEntry) {
    mcpName = entry.name;
    const parts = (entry.installCommand ?? '').trim().split(/\s+/).filter(Boolean);
    mcpCommand = parts[0] ?? '';
    mcpArgs = parts.slice(1).join(' ');
    mcpCatalogueOpen = false;
    mcpMsg = copy.mcpCheckCommand;
  }

  async function openMemoryFile(scope: string, name: string) {
    memoryOpen = { scope, name };
    memoryDraft = '';
    memoryMsg = null;
    memoryConfirmDelete = false;
    memoryBusy = true;
    const content = await fetchMemoryFile(scope, name);
    memoryBusy = false;
    // A failed read and an empty file look the same in a textarea, and saving
    // over the first would destroy the file. Say which one this is.
    memoryLoadFailed = content === null;
    memoryDraft = content ?? '';
  }

  /** Dónde puede nacer o ir una nota: la general y una carpeta por proyecto. */
  const memoryDestinations = $derived(memoryTargets(app.projects));
  /** Los destinos de la nota abierta: todos menos el sitio donde ya está. */
  const memoryMoveOptions = $derived(
    memoryDestinations.filter((scope) => scope !== memoryOpen?.scope),
  );

  function openNewMemoryNote() {
    memoryNewOpen = true;
    memoryNewName = '';
    // A note created while looking at a project is born in that project: that is
    // the folder the person has in front.
    memoryNewScope = memoryScope ?? 'workspace';
    memoryMsg = null;
  }

  async function createMemoryNote() {
    const checked = memoryNoteName(memoryNewName);
    if ('problem' in checked) {
      memoryMsg = checked.problem === 'empty' ? copy.memoryNameEmpty : copy.memoryNameInvalid;
      return;
    }
    memoryBusy = true;
    const outcome = await createMemoryFile(memoryNewScope, checked.name);
    memoryBusy = false;
    if (!outcome.ok) {
      memoryMsg = outcome.reason === 'exists'
        ? copy.memoryCreateExists
        : copy.memoryCreateFailed.replace('{error}', outcome.detail ?? outcome.reason);
      return;
    }
    const scope = memoryNewScope;
    memoryNewOpen = false;
    memoryNewName = '';
    enterMemoryScope(scope);
    await openMemoryFile(scope, checked.name);
  }

  /** Save the note in the destination, then delete it from the origin — see
   *  `moveMemoryFile`, which owns the order and the half-failure answers. */
  async function moveOpenMemoryFile(target: string) {
    if (!memoryOpen || !target || memoryBusy) return;
    const { scope, name } = memoryOpen;
    memoryBusy = true;
    const outcome = await moveMemoryFile(scope, name, target);
    memoryBusy = false;
    if (outcome.ok) {
      enterMemoryScope(target);
      await openMemoryFile(target, name);
      // A move is one click, so its notice carries the way back (decision of
      // 13-12): the person sees where it went and can undo it right there.
      memoryMovedFrom = { scope, name };
      memoryMsg = copy.memoryMovedTo.replace('{scope}', scopeLabel(target));
      return;
    }
    if (outcome.reason === 'exists') {
      memoryMsg = copy.memoryMoveExists;
      return;
    }
    if (outcome.reason === 'delete') {
      // It is in both places. The list on screen has to show that, or the person
      // will believe the move was complete and edit the wrong copy.
      await fetchMemoryIndex();
      memoryMsg = copy.memoryMovePartial.replace('{error}', outcome.detail ?? '');
      return;
    }
    memoryMsg = copy.memoryMoveFailed.replace(
      '{error}',
      outcome.reason === 'read' ? copy.memoryReadFailed : (outcome.detail ?? outcome.reason),
    );
  }

  /** «Deshacer» the last move: back to the scope it came from. The undo is
   *  spent — the notice that follows says the note is back, and moving it
   *  again starts a new one. */
  async function undoMemoryMove() {
    if (!memoryOpen || !memoryMovedFrom || memoryBusy) return;
    if (memoryMovedFrom.name !== memoryOpen.name) return;
    const { scope, name } = memoryOpen;
    const back = memoryMovedFrom.scope;
    memoryBusy = true;
    const outcome = await moveMemoryFile(scope, name, back);
    memoryBusy = false;
    memoryMovedFrom = null;
    if (outcome.ok) {
      enterMemoryScope(back);
      await openMemoryFile(back, name);
      memoryMsg = copy.memoryMovedBack;
      return;
    }
    if (outcome.reason === 'exists') {
      memoryMsg = copy.memoryMoveExists;
      return;
    }
    if (outcome.reason === 'delete') {
      await fetchMemoryIndex();
      memoryMsg = copy.memoryMovePartial.replace('{error}', outcome.detail ?? '');
      return;
    }
    memoryMsg = copy.memoryMoveFailed.replace(
      '{error}',
      outcome.reason === 'read' ? copy.memoryReadFailed : (outcome.detail ?? outcome.reason),
    );
  }

  function scopeLabel(scope: string): string {
    return memoryScopeLabel(scope, copy);
  }

  function enterMemoryScope(scope: string | null) {
    memoryScope = scope;
    closeMemoryFile();
  }

  function closeMemoryFile() {
    memoryOpen = null;
    memoryDraft = '';
    memoryMsg = null;
    memoryLoadFailed = false;
    memoryConfirmDelete = false;
    memoryMovedFrom = null;
  }

  async function saveOpenMemoryFile() {
    if (!memoryOpen || memoryLoadFailed) return;
    memoryBusy = true;
    const error = await saveMemoryFile(memoryOpen.scope, memoryOpen.name, memoryDraft);
    memoryBusy = false;
    memoryMsg = error ? copy.memorySaveFailed.replace('{error}', String(error)) : copy.memorySaved;
  }

  async function deleteOpenMemoryFile() {
    if (!memoryOpen) return;
    memoryBusy = true;
    const error = await deleteMemoryFile(memoryOpen.scope, memoryOpen.name);
    memoryBusy = false;
    if (error) {
      memoryMsg = copy.memoryDeleteFailed.replace('{error}', String(error));
      memoryConfirmDelete = false;
    } else {
      closeMemoryFile();
    }
  }

  const memoryByScope = $derived.by(() => {
    const groups = new Map<string, MemoryIndexEntry[]>();
    for (const entry of settingsData.memoryEntries) {
      const list = groups.get(entry.scope) ?? [];
      list.push(entry);
      groups.set(entry.scope, list);
    }
    return [...groups.entries()];
  });

  const SKILL_SCOPE_LABELS: Record<string, string> = {
    global:    'Global',
    workspace: 'Workspace',
  };

  // Grouped by category (not scope): the categories under <base>/skills/<category>/
  // are how the user thinks about skills (e.g. "chat" vs "coder"); scope is shown
  // per-skill instead since a given category can have entries from more than one.
  const skillsByCategory = $derived.by(() => {
    const groups = new Map<string, SkillEntry[]>();
    for (const entry of settingsData.skillsEntries) {
      // One row per skill: the key the list draws is `scope/name`, and the name
      // comes from the skill's frontmatter, so a copied skill folder declares
      // the same one twice. The first one wins.
      if ((groups.get(entry.category) ?? []).some((seen) => seen.scope === entry.scope && seen.name === entry.name)) {
        continue;
      }
      const list = groups.get(entry.category) ?? [];
      list.push(entry);
      groups.set(entry.category, list);
    }
    return [...groups.entries()];
  });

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

  // La sección sale de la dirección (`/ajustes/<sección>`): la escribe el puente
  // del layout en el modal, y cambiar de sección es cambiar de dirección. Cuando
  // el modal se abre sin sección (`/ajustes`, o una orden que no nombra una), se
  // vuelve a la última que se miró — que es lo que hacía `lastSection`.
  const activeSection = $derived.by((): SettingsSection => {
    const asked = app.modal?.type === 'settings' ? app.modal.section : undefined;
    return asked && isSettingsSection(asked) ? asked : lastSettingsSection();
  });
  $effect(() => {
    rememberSettingsSection(activeSection);
  });

  const NAV_SECTIONS = $derived(
    // Grouped like the 2026-11-02 settings note: what is yours, what Blazer
    // connects to, the models, and the account. A heading is drawn when the
    // group changes (see the nav markup).
    [
      { id: 'general'     as SettingsSection, label: 'General', group: copy.settingsGroupPersonal },
      { id: 'signature'   as SettingsSection, label: copy.coauthorTitle, group: copy.settingsGroupPersonal },
      { id: 'notifications' as SettingsSection, label: copy.notifySettingsTitle, group: copy.settingsGroupPersonal },
      { id: 'personalization' as SettingsSection, label: copy.personTitle, group: copy.settingsGroupPersonal },
      { id: 'design'      as SettingsSection, label: copy.settingsNavDesign, group: copy.settingsGroupPersonal },
      { id: 'memory'      as SettingsSection, label: copy.memoryTitle, group: copy.settingsGroupPersonal },
      { id: 'skills'      as SettingsSection, label: 'Skills', group: copy.settingsGroupPersonal },
      { id: 'assets'      as SettingsSection, label: copy.settingsNavAssets, group: copy.settingsGroupPersonal },
      { id: 'connectors'  as SettingsSection, label: copy.connectorsTab, group: copy.settingsGroupIntegrations },
      { id: 'permissions' as SettingsSection, label: copy.permissionsTab, group: copy.settingsGroupIntegrations },
      { id: 'mcp'         as SettingsSection, label: 'MCP', group: copy.settingsGroupIntegrations },
      { id: 'providers'   as SettingsSection, label: copy.providers, group: copy.settingsGroupModels },
      { id: 'routing'     as SettingsSection, label: copy.routing, group: copy.settingsGroupModels },
      { id: 'research'    as SettingsSection, label: copy.researchSettingsTitle, group: copy.settingsGroupModels },
      { id: 'capabilities' as SettingsSection, label: copy.capabilities, group: copy.settingsGroupModels },
      { id: 'generation'  as SettingsSection, label: copy.generationSettingsTitle, group: copy.settingsGroupModels },
      { id: 'connection'  as SettingsSection, label: copy.connection, group: copy.settingsGroupAccount },
      { id: 'costs'       as SettingsSection, label: copy.spendCostsTitle, group: copy.settingsGroupAccount },
      { id: 'account'     as SettingsSection, label: copy.account, group: copy.settingsGroupAccount },
    ].filter((s) => s.id === 'general' || s.id === 'signature' || s.id === 'design' || s.id === 'notifications' || s.id === 'connection' || isServerMode)
  );

  $effect(() => {
    if (!SUPPORTS_DIRECT_PROVIDER && conn.config.mode !== 'server') {
      conn.config.mode = 'server';
    }
  });

  // Lazy-load real server data the first time each section is opened, rather
  // than hardcoded placeholder text (block-a-config R3).
  $effect(() => {
    if (activeSection === 'assets' && isServerMode && !settingsData.assetsFetched && !settingsData.assetsLoading) {
      fetchAssets();
    }
  });

  $effect(() => {
    if (activeSection === 'memory' && isServerMode && !settingsData.memoryFetched && !settingsData.memoryLoading) {
      fetchMemoryIndex();
    }
  });

  $effect(() => {
    if (activeSection === 'skills' && isServerMode && !settingsData.skillsFetched && !settingsData.skillsLoading) {
      fetchSkills();
    }
  });

  $effect(() => {
    if (activeSection === 'skills' && isServerMode && !settingsData.skillsSettingsFetched) {
      fetchSkillsSettings();
    }
  });

  $effect(() => {
    if (activeSection === 'generation' && isServerMode && !settingsData.generationFetched) {
      fetchGenerationModels();
    }
  });


  /** The box flips in the DOM before the request answers. If the server refuses
   *  (or its store write fails) the state keeps the OLD value, and `checked={…}`
   *  does not re-render on an unchanged expression — so the box would sit there
   *  claiming a setting that never took. Put it back by hand. */
  async function toggleSkills(el: HTMLInputElement) {
    await setSkillsEnabled(el.checked);
    el.checked = settingsData.skillsEnabled;
  }

  $effect(() => {
    if (activeSection === 'mcp' && isServerMode && !settingsData.mcpFetched && !settingsData.mcpLoading) {
      fetchMcpOverview();
    }
  });

</script>

<div class="settings-view">

  <div class="s-layout">
    <!-- `edgeFade`: on a phone this is a row that scrolls, and it has to say
         that there are still sections behind the edge (lot 172). -->
    <nav class="s-nav" use:edgeFade>
      {#each NAV_SECTIONS as s, i}
        {#if i === 0 || NAV_SECTIONS[i - 1].group !== s.group}
          <div class="s-nav-group">{s.group}</div>
        {/if}
        <button
          class="s-nav-item"
          class:active={activeSection === s.id}
          type="button"
          onclick={() => (app.modal = { type: 'settings', section: s.id })}
        >{s.label}</button>
      {/each}
    </nav>
    <div class="s-panel">

    <!-- Cada sección en su propia barrera: una lista mal formada en una de
         ellas pinta «Algo ha fallado en esta sección» y deja el resto de la
         app viva; `{#key}` la estrena al cambiar de sección, así que Reintentar
         nunca reabre el fallo de la anterior. -->
    {#key activeSection}
    <SectionBoundary label={copy.settingsBoundaryLabel.replace('{section}', activeSection)}>

    {#if activeSection === 'connection'}
      <ConnectionSection />
    {/if}

    {#if activeSection === 'account' && isServerMode}
      <ApiKeysSection />
      <PasswordSection />
    {/if}

    {#if activeSection === 'costs' && isServerMode}
      <section class="card">
        <div class="card-label">{copy.spendCostsTitle}</div>
        <p class="hint-box" style="margin:0">{copy.spendCostsIntro}</p>
        <SpendSettings />
      </section>
    {/if}

    {#if activeSection === 'providers' && isServerMode}
      <ProvidersSection />
      <!-- One panel per llama-server slots of THIS house: a provider that lives
           on this machine or on the local network, and that is switched on. A
           cloud endpoint's slots are not ours to place, and neither is an Ollama's. -->
      {#each slotProviderPanels(selectableProviders(conn.backend?.providers)) as provider (provider.id)}
        <LocalSlotsSection {provider} />
      {/each}
    {/if}

    {#if activeSection === 'routing' && isServerMode}
      <RoutingSection />
    {/if}

    {#if activeSection === 'research' && isServerMode}
      <ResearchSection />
    {/if}

    {#if activeSection === 'capabilities' && isServerMode}
      <CapabilitiesSection />
    {/if}

    {#if activeSection === 'generation' && isServerMode}
      <GenerationSection />
    {/if}

    {#if activeSection === 'connectors' && isServerMode}
      <ConnectorsSection />
    {/if}

    {#if activeSection === 'permissions' && isServerMode}
      <PermissionsSection />
    {/if}

    {#if activeSection === 'general'}
      <section class="card">
        <div class="card-label">General</div>
        <div class="field">
          <label class="flabel">{copy.settingsTheme}</label>
          <div class="preset-row">
            <button class="preset-btn" class:active-pill={app.theme === 'dark'} onclick={() => setTheme('dark')}>{copy.themeDark}</button>
            <button class="preset-btn" class:active-pill={app.theme === 'light'} onclick={() => setTheme('light')}>{copy.themeLight}</button>
            <button class="preset-btn" class:active-pill={app.theme === 'fenix'} onclick={() => setTheme('fenix')}>{copy.themeFenix}</button>
          </div>
        </div>
        <div class="field">
          <label class="flabel">{copy.settingsLanguage}</label>
          <div class="preset-row">
            <button class="preset-btn" class:active-pill={app.locale === 'es'} onclick={() => app.locale = 'es'}>{copy.settingsLanguageSpanish}</button>
            <button class="preset-btn" class:active-pill={app.locale === 'en'} onclick={() => app.locale = 'en'}>English</button>
          </div>
        </div>
      </section>
    {/if}

    {#if activeSection === 'signature' && isServerMode}
      <CommitSignatureSection />
    {/if}

    {#if activeSection === 'design'}
      <DesignSection />
    {/if}

    {#if activeSection === 'notifications'}
      <NotificationsSection />
    {/if}

    {#if activeSection === 'personalization' && isServerMode}
      <PersonalizationSection />
    {/if}

    {#if activeSection === 'assets' && isServerMode}
      <section class="card">
        <div class="card-label">{copy.settingsNavAssets}</div>
        <p class="hint-box" style="margin:0">{copy.assetsIntro}</p>
        <AssetsSection />
      </section>
    {/if}

    {#if activeSection === 'memory' && isServerMode}
      <section class="card">
        <div class="card-label">{copy.memoryTitle}</div>
        <p class="hint-box" style="margin:0">{copy.memoryIntro}</p>
        <div class="field">
          <label class="flabel">{copy.memoryGroups}</label>
          <!-- «Nueva nota» (lote 206, decisión Memoria 7): una nota nace en la
               general o en un proyecto, y nace vacía para que la escriba quien
               la creó. El sitio se elige con botones, como el resto de la
               pantalla, y el nombre se pregunta antes de escribir nada. -->
          <div class="mem-new-row">
            {#if !memoryNewOpen}
              <button class="preset-btn" type="button" onclick={openNewMemoryNote} disabled={memoryBusy}>
                {copy.memoryNewNote}
              </button>
            {:else}
              <div class="preset-row" role="group" aria-label={copy.memoryGroups}>
                {#each memoryDestinations as scope (scope)}
                  <button
                    class="preset-btn"
                    class:active-pill={memoryNewScope === scope}
                    type="button"
                    onclick={() => (memoryNewScope = scope)}
                    disabled={memoryBusy}
                  >
                    {scopeLabel(scope)}
                  </button>
                {/each}
              </div>
              <input
                class="finput"
                bind:value={memoryNewName}
                placeholder={copy.memoryNoteNamePlaceholder}
                aria-label={copy.memoryNoteName}
                disabled={memoryBusy}
                onkeydown={(event) => {
                  if (event.key === 'Enter') {
                    event.preventDefault();
                    void createMemoryNote();
                  }
                }}
              />
              <button class="preset-btn" type="button" onclick={createMemoryNote} disabled={memoryBusy}>
                {copy.memoryCreate}
              </button>
              <button
                class="preset-btn"
                type="button"
                onclick={() => { memoryNewOpen = false; memoryNewName = ''; }}
                disabled={memoryBusy}
              >
                {copy.cancel}
              </button>
            {/if}
          </div>
          <!-- Lo que dijo la creación, o el nombre que no vale: la nota nueva
               todavía no tiene editor donde contarlo. -->
          {#if memoryMsg && !memoryOpen}<div class="conn-status">{memoryMsg}</div>{/if}
          {#if settingsData.memoryLoading}
            <div class="hint-box">{copy.loading}</div>
          {:else if settingsData.memoryError}
            <div class="hint-box" style="color:var(--red)">{copy.memoryLoadError.replace('{error}', String(settingsData.memoryError))}</div>
          {:else if memoryByScope.length === 0}
            <div class="hint-box" style="font-style:italic;color:var(--text-3)">{copy.memoryEmpty}</div>
          {:else}
            <nav class="mem-crumbs" aria-label={copy.memoryPath}>
              <button
                class="mem-crumb"
                class:active={!memoryScope}
                onclick={() => enterMemoryScope(null)}
              >
                {copy.memoryAll}
              </button>
              {#if memoryScope}
                <span class="mem-sep">›</span>
                <span class="mem-crumb active">{scopeLabel(memoryScope)}</span>
              {/if}
            </nav>

            <ul class="mem-list">
              {#if !memoryScope}
                <!-- A scope is a folder: how many notes are in it, and a way in. -->
                {#each memoryByScope as [scope, entries] (scope)}
                  <li class="mem-row">
                    <button class="mem-main" onclick={() => enterMemoryScope(scope)}>
                      <span class="mem-icon" aria-hidden="true"><Icon name="folder" size={13} /></span>
                      <span class="mem-body">
                        <span class="mem-name">{scopeLabel(scope)}</span>
                        <span class="mem-meta">
                          {memoryFileCount(entries.length, copy)}
                        </span>
                      </span>
                      <span class="mem-chev" aria-hidden="true">›</span>
                    </button>
                  </li>
                {/each}
              {:else}
                {@const entries = memoryByScope.find(([s]) => s === memoryScope)?.[1] ?? []}
                {#each entries as entry (entry.name)}
                  <li class="mem-row">
                    <button
                      class="mem-main"
                      class:open={memoryOpen?.name === entry.name}
                      onclick={() => openMemoryFile(memoryScope!, entry.name)}
                    >
                      <span class="mem-icon" aria-hidden="true"><Icon name="file" size={13} /></span>
                      <span class="mem-body">
                        <span class="mem-name">{entry.name}</span>
                        {#if entry.title}<span class="mem-meta">{entry.title}</span>{/if}
                        {#if entry.description}<span class="mem-meta">{entry.description}</span>{/if}
                      </span>
                      <span class="mem-chev" aria-hidden="true">›</span>
                    </button>
                  </li>
                {/each}
              {/if}
            </ul>
          {/if}
        </div>

        {#if memoryOpen}
          <div class="field mem-editor">
            <label class="flabel" for="memory-editor">
              {scopeLabel(memoryOpen.scope)} / {memoryOpen.name}
            </label>
            {#if memoryLoadFailed}
              <!-- A failed read and an empty file are identical in a textarea,
                   and saving over the first would destroy it. Say so, and do
                   not offer the button. -->
              <div class="hint-box" style="color:var(--red)">
                {copy.memoryReadFailed}
              </div>
            {:else}
              <textarea
                id="memory-editor"
                class="finput mem-textarea"
                bind:value={memoryDraft}
                disabled={memoryBusy}
                spellcheck="false"
              ></textarea>
            {/if}
            <div class="input-row">
              <button class="preset-btn" onclick={saveOpenMemoryFile} disabled={memoryBusy || memoryLoadFailed}>
                {memoryBusy ? '…' : copy.save}
              </button>
              <button class="preset-btn" type="button" onclick={closeMemoryFile}>{copy.memoryClose}</button>
              {#if memoryConfirmDelete}
                <button class="btn-danger" type="button" onclick={deleteOpenMemoryFile} disabled={memoryBusy}>
                  {copy.memoryConfirmDelete}
                </button>
                <button class="preset-btn" type="button" onclick={() => (memoryConfirmDelete = false)}>
                  {copy.cancel}
                </button>
              {:else}
                <button class="btn-danger" type="button" onclick={() => (memoryConfirmDelete = true)} disabled={memoryBusy}>
                  {copy.memoryDelete}
                </button>
              {/if}
            </div>
            <!-- «Mover a…»: General ↔ un proyecto. La nota se guarda en el
                 destino y solo después se borra del origen; el destino se elige
                 con un botón, y mover es una acción más. -->
            {#if memoryMoveOptions.length > 0}
              <div class="input-row mem-move-row" role="group" aria-label={copy.memoryMoveTo}>
                <span class="mem-move-label">{copy.memoryMoveTo}</span>
                {#each memoryMoveOptions as scope (scope)}
                  <button
                    class="preset-btn"
                    type="button"
                    onclick={() => moveOpenMemoryFile(scope)}
                    disabled={memoryBusy}
                  >
                    {scopeLabel(scope)}
                  </button>
                {/each}
              </div>
            {/if}
            {#if memoryMsg}
              <div class="conn-status">
                {memoryMsg}
                {#if memoryMovedFrom && memoryOpen && memoryMovedFrom.name === memoryOpen.name}
                  <!-- «Movida» con su manera de volver: mover es un clic, y el
                       aviso breve trae el «Deshacer» al lado. -->
                  <button class="preset-btn" type="button" onclick={undoMemoryMove} disabled={memoryBusy}>
                    {copy.memoryUndo}
                  </button>
                {/if}
              </div>
            {/if}
          </div>
        {/if}
      </section>
    {/if}

    {#if activeSection === 'skills' && isServerMode}
      <section class="card">
        <div class="card-label">Skills</div>
        <p class="hint-box" style="margin:0">{copy.skillsIntro}</p>

        <div class="field">
          <label class="flabel skills-switch">
            <input
              type="checkbox"
              checked={settingsData.skillsEnabled}
              disabled={settingsData.skillsSettingsBusy}
              onchange={(e) => toggleSkills(e.currentTarget)}
            />
            {copy.skillsSwitchLabel}
          </label>
          <!-- The point of this copy: "off" is not a filter. It is the agent
               not knowing skills exist. Anything vaguer and the user would
               reasonably expect the skills to still be there, just unused. -->
          <div class="hint-box" style="margin-top:4px">
            {#if settingsData.skillsEnabled}
              {copy.skillsOnHint}
            {:else}
              {copy.skillsOffHintBefore} <strong>{copy.skillsOffHintStrong}</strong> {copy.skillsOffHintAfter}
            {/if}
            {copy.skillsSavedOnServer}
          </div>
          {#if settingsData.skillsSettingsError}
            <div class="hint-box" style="color:var(--red);margin-top:4px">
              {copy.skillsSwitchError.replace('{error}', String(settingsData.skillsSettingsError))}
            </div>
          {/if}
        </div>

        <div class="field">
          <label class="flabel">{copy.skillsAvailable}</label>
          {#if settingsData.skillsLoading}
            <div class="hint-box">{copy.loading}</div>
          {:else if settingsData.skillsError}
            <div class="hint-box" style="color:var(--red)">{copy.skillsLoadError.replace('{error}', String(settingsData.skillsError))}</div>
          {:else if skillsByCategory.length === 0}
            <div class="hint-box" style="font-style:italic;color:var(--text-3)">{copy.skillsEmpty}</div>
          {:else}
            <nav class="mem-crumbs" aria-label={copy.memoryPath}>
              <button
                class="mem-crumb"
                class:active={!skillCategory}
                onclick={() => (skillCategory = null)}
              >
                {copy.skillsCategories}
              </button>
              {#if skillCategory}
                <span class="mem-sep">›</span>
                <span class="mem-crumb active">{skillCategory}</span>
              {/if}
            </nav>

            <ul class="mem-list">
              {#if !skillCategory}
                {#each skillsByCategory as [category, entries] (category)}
                  <li class="mem-row">
                    <button class="mem-main" onclick={() => (skillCategory = category)}>
                      <span class="mem-icon" aria-hidden="true"><Icon name="folder" size={13} /></span>
                      <span class="mem-body">
                        <span class="mem-name">{category}</span>
                        <span class="mem-meta">
                          {entries.length}
                          {entries.length === 1 ? copy.skillsCountOne : copy.skillsCountMany}
                        </span>
                      </span>
                      <span class="mem-chev" aria-hidden="true">›</span>
                    </button>
                  </li>
                {/each}
              {:else}
                {@const entries = skillsByCategory.find(([c]) => c === skillCategory)?.[1] ?? []}
                {#each entries as entry (entry.scope + '/' + entry.name)}
                  <li class="mem-row">
                    <!-- Not a button: nothing opens yet. -->
                    <div class="mem-main static">
                      <span class="mem-icon" aria-hidden="true"><Icon name="file" size={13} /></span>
                      <span class="mem-body">
                        <span class="mem-name">{entry.name}</span>
                        <span class="mem-meta">{entry.description}</span>
                      </span>
                      <span class="skill-scope-tag">
                        {SKILL_SCOPE_LABELS[entry.scope] ?? entry.scope}
                      </span>
                    </div>
                  </li>
                {/each}
              {/if}
            </ul>
          {/if}
        </div>
      </section>
    {/if}

    {#if activeSection === 'mcp' && isServerMode}
      <section class="card">
        <div class="card-label">MCP</div>
        <p class="hint-box" style="margin:0">{copy.mcpIntro}</p>
        <div class="field">
          <label class="flabel">{copy.mcpServers}</label>
          {#if settingsData.mcpLoading}
            <div class="hint-box">{copy.loading}</div>
          {:else if settingsData.mcpError}
            <div class="hint-box" style="color:var(--red)">{copy.mcpLoadError.replace('{error}', String(settingsData.mcpError))}</div>
          {:else if !settingsData.mcpOverview?.servers?.length}
            <div class="hint-box" style="font-style:italic;color:var(--text-3)">{copy.mcpEmpty}</div>
          {:else}
            <div class="mcp-servers">
              {#each settingsData.mcpOverview.servers as server (server.name)}
                <div class="mcp-server-row">
                  <span class="mcp-dot" class:mcp-on={server.connected} class:mcp-off={!server.connected}></span>
                  <span class="mcp-server-name">{server.name}</span>
                  <span class="mcp-server-status">{server.display}</span>
                  <span class="mcp-server-tools">{copy.mcpToolCount.replace('{count}', String(server.toolCount))}</span>
                  {#if server.connected}
                    <button
                      class="preset-btn"
                      onclick={() => runMcpAction('restart', server.name)}
                      disabled={mcpBusy !== null}
                    >{copy.mcpRestart}</button>
                    <button
                      class="preset-btn"
                      onclick={() => runMcpAction('disconnect', server.name)}
                      disabled={mcpBusy !== null}
                    >{copy.mcpDisconnect}</button>
                  {:else}
                    {#if mcpNeedsLogin(server.oauth)}
                      <!-- The 401 itself says which connector wants a person: a
                           token on disk that the server refuses is not a
                           logged-in connector (lote 119). -->
                      <span class="mcp-needs-login">{copy.mcpSignInRow}</span>
                      <button
                        class="preset-btn"
                        onclick={() => logInMcpServer(server.name)}
                        disabled={mcpBusy !== null}
                      >{copy.mcpConnectLogin}</button>
                    {/if}
                    <button
                      class="preset-btn"
                      onclick={() => runMcpAction('connect', server.name)}
                      disabled={mcpBusy !== null}
                    >{copy.mcpConnect}</button>
                  {/if}
                  <button
                    class="btn-danger"
                    onclick={() => dropMcpServer(server.name)}
                    disabled={mcpBusy !== null}
                  >{copy.remove}</button>
                </div>
                {#if server.lastError}
                  <div class="conn-status s-err">{server.lastError}</div>
                {/if}
              {/each}
            </div>
          {/if}
        </div>

        <div class="field">
          <label class="flabel" for="mcp-name">{copy.mcpAddServer}</label>
          <div class="input-row">
            <input id="mcp-name" class="finput" bind:value={mcpName} placeholder={copy.mcpNamePlaceholder} />
          </div>
          <div class="input-row">
            <!-- `--token …` rides here often enough: keep password managers and
                 form autofill out of both, since neither is a credential input
                 they should fill or remember. -->
            <input
              class="finput"
              bind:value={mcpCommand}
              placeholder={copy.mcpCommandPlaceholder}
              autocomplete="off"
              data-1p-ignore="true"
              data-lpignore="true"
              data-bwignore="true"
              data-protonpass-ignore="true"
            />
            <input
              class="finput"
              bind:value={mcpArgs}
              placeholder={copy.mcpArgsPlaceholder}
              autocomplete="off"
              data-1p-ignore="true"
              data-lpignore="true"
              data-bwignore="true"
              data-protonpass-ignore="true"
            />
          </div>
          <div class="input-row">
            <!-- A remote server: the url of one that is already running. With
                 one written, the command above is left out of what is saved. -->
            <input
              class="finput"
              bind:value={mcpUrl}
              placeholder={copy.mcpUrlPlaceholder}
              autocomplete="off"
              data-1p-ignore="true"
              data-lpignore="true"
              data-bwignore="true"
              data-protonpass-ignore="true"
            />
            <!-- The name of the variable, never the key: a key typed into a
                 form ends up in the browser's history and in this page's. -->
            <input
              class="finput"
              bind:value={mcpTokenEnv}
              placeholder={copy.mcpTokenEnvPlaceholder}
              autocomplete="off"
              data-1p-ignore="true"
              data-lpignore="true"
              data-bwignore="true"
              data-protonpass-ignore="true"
            />
          </div>
          <div class="input-row">
            <button class="preset-btn" onclick={addMcpServer} disabled={mcpBusy !== null || !mcpName.trim()}>
              {mcpBusy === 'add' ? '…' : copy.permissionsAdd}
            </button>
            <button class="preset-btn" onclick={searchMcpCatalogue} disabled={mcpBusy !== null}>
              {copy.providerCatalog}
            </button>
          </div>
          <!-- Decision of 11-12, question 23.4: a server saying a tool «only
               reads» is a hint, and believing it is the person's call. Off by
               default: a checkbox nobody touched asks. -->
          <label class="mcp-trust">
            <input
              type="checkbox"
              bind:checked={mcpTrustReadOnlyHints}
              autocomplete="off"
              data-1p-ignore="true"
              data-lpignore="true"
              data-bwignore="true"
              data-protonpass-ignore="true"
            />
            <span>{copy.mcpTrustReadOnlyHints}</span>
          </label>
          <p class="hint-box" style="margin:0">{copy.mcpTrustReadOnlyHintsHint}</p>
          <p class="hint-box" style="margin:0">
            {copy.mcpJailHint}
          </p>
          <p class="hint-box" style="margin:0">{copy.mcpRemoteHint}</p>
          {#if mcpMsg}<div class="conn-status">{mcpMsg}</div>{/if}
        </div>

        {#if mcpCatalogueOpen}
          <div class="field">
            <label class="flabel" for="mcp-query">{copy.providerCatalog}</label>
            <div class="input-row">
              <input
                id="mcp-query"
                class="finput"
                bind:value={mcpQuery}
                placeholder={copy.mcpFilterPlaceholder}
                onkeydown={(e) => e.key === 'Enter' && searchMcpCatalogue()}
              />
              <button class="preset-btn" onclick={searchMcpCatalogue}>{copy.searchButton}</button>
              <button class="preset-btn" onclick={() => (mcpCatalogueOpen = false)}>{copy.libraryClose}</button>
            </div>
            <ul class="mem-list">
              {#each mcpCatalogue as entry (entry.name)}
                <li class="mem-row">
                  <!-- Fills the form; it never adds by itself. The install
                       command runs a process on the server. -->
                  <button class="mem-main" onclick={() => useCatalogueEntry(entry)}>
                    <span class="mem-icon" aria-hidden="true"><Icon name="plug" size={13} /></span>
                    <span class="mem-body">
                      <span class="mem-name">{entry.name}</span>
                      <span class="mem-meta">{entry.description}</span>
                    </span>
                    <span class="mem-chev" aria-hidden="true">›</span>
                  </button>
                </li>
              {/each}
            </ul>
          </div>
        {/if}
      </section>
    {/if}

    </SectionBoundary>
    {/key}

    </div>
  </div>
</div>

<style>
.settings-view {
  display: flex; flex-direction: column;
  height: 100%; overflow: hidden;
  background: var(--bg);
  /* `.modal-body` is a ROW flex container and this is its only child. Without
     an explicit grow it stays at content width, so a narrow active section
     (Conexión, Memoria) shrinks the whole view and leaves the modal's right
     side empty. Fill the body; `min-width: 0` allows the inner grid to size
     from the container, not from content. This is the real cause of the gap. */
  flex: 1; width: 100%; min-width: 0;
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
.s-nav-group {
  font-size: 11px; font-weight: 600; color: var(--text-3);
  padding: 14px 12px 4px;
}
.s-nav-group:first-child { padding-top: 2px; }
.s-nav-item:hover { background: var(--bg-hover); color: var(--text); }
.s-nav-item.active { background: var(--accent-soft, var(--bg-hover)); color: var(--text); font-weight: 600; }
.s-panel {
  overflow-y: auto;
  padding: 24px; display: flex; flex-direction: column; gap: 16px;
  /* Fill the grid's content column. `min-width: 0` lets a flex/grid item
     shrink below its content's intrinsic size instead of the column
     collapsing to fit narrow sections (Conexión, Memoria) and leaving a gap
     on the right; the old `max-width: 720px` was never reachable inside the
     ~700px column and only caused that shrink. Children stretch to the panel
     via the default `align-items: stretch`. */
  width: 100%; min-width: 0;
  /* A single over-wide child (a long URL, a wide row) must scroll or wrap
     inside the panel rather than widening it — on mobile that showed up as the
     Routing tab being clipped on BOTH sides with no way to reach either edge. */
  max-width: 100%; overflow-x: hidden;
}

/* Long unbroken strings — endpoints, model ids, tokens — are the usual reason
   a panel grows past the viewport. */
.s-panel :global(input),
.s-panel :global(select),
.s-panel :global(code) { max-width: 100%; min-width: 0; }

/* Shared section styles. The section cards now live in child components
   (ConnectionSection, ProvidersSection, RoutingSection, CapabilitiesSection),
   which render inside .s-panel. Svelte scopes styles per-component, so these
   are wrapped in `.s-panel :global(...)` to reach the children without
   globalizing generic names like .card (which JobForm/SwarmAgentPanel also
   define locally). .s-panel is unique to settings, so there is no leakage. */
/* A section is a title and its rows, not a box: the panel is already the
   surface, and a bordered card inside it, holding bordered hint boxes, made
   three nested frames (decided 02-11: «cajas dentro de cajas, feotes»).
   Sections are separated by one hairline instead. */
.s-panel :global(.card) {
  background: transparent; border: none; border-radius: 0;
  padding: 0;
  display: flex; flex-direction: column; gap: 14px;
  /* Rows read better at a sane width than stretched across a wide screen. */
  max-width: 760px;
}
.s-panel :global(.card + .card) {
  border-top: 1px solid var(--border);
  padding-top: 22px;
  margin-top: 6px;
}
.s-panel :global(.card-label) {
  font-size: 14px; font-weight: 600; letter-spacing: 0;
  text-transform: none; color: var(--text);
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
.s-panel :global(.mode-card:hover) { border-color: color-mix(in srgb, var(--accent) 35%, transparent); }
.s-panel :global(.mode-card.active) {
  border-color: var(--accent); background: var(--accent-soft);
  box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 6%, transparent);
}
.s-panel :global(.mc-label) { font-size: 12.5px; font-weight: 500; color: var(--text); margin-bottom: 2px; }
.s-panel :global(.mc-desc)  { font-size: 11px; color: var(--text-3); }
.s-panel :global(.mode-card.active .mc-label) { color: var(--accent); }

/* Fields */
.s-panel :global(.field) { display: flex; flex-direction: column; gap: 5px; }
.s-panel :global(.flabel) { font-size: 11.5px; color: var(--text-2); font-weight: 500; }
/* A label whose control is a checkbox: the box and the text read as one row,
   and the text is normal-weight so it reads as a statement about the agent
   rather than as a field name. */
.s-panel :global(.skills-switch) {
  display: flex; align-items: center; gap: 8px;
  font-size: 12.5px; color: var(--text); font-weight: 400; cursor: pointer;
}
.s-panel :global(.skills-switch input) { cursor: pointer; margin: 0; }
.s-panel :global(.mcp-trust) {
  display: flex; align-items: center; gap: 8px;
  font-size: 12.5px; color: var(--text); font-weight: 400; cursor: pointer;
}
.s-panel :global(.mcp-trust input) { cursor: pointer; margin: 0; }
.s-panel :global(.finput) {
  background: var(--bg); border: 1px solid var(--border-2);
  color: var(--text); padding: 0 12px; min-height: var(--ctl-h);
  border-radius: var(--r-sm);
  font-size: 13px; font-family: inherit; outline: none;
  transition: border-color 0.2s, box-shadow 0.2s; appearance: none; flex: 1;
  /* force text color on <select> in all browsers */
  color-scheme: dark;
}
:root.light .s-panel :global(.finput) { color-scheme: light; }
.s-panel :global(.finput:focus) {
  border-color: color-mix(in srgb, var(--accent) 50%, transparent);
  box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 6%, transparent);
}
.s-panel :global(.finput::placeholder) { color: var(--text-3); }
.s-panel :global(textarea.finput) { padding: 9px 12px; line-height: 1.5; }
.s-panel :global(.select-wrap) {
  position: relative;
}
/* The arrow is for a bare native <select> only: <Dropdown> draws its own
   chevron, and wrapping one in .select-wrap used to show two arrows. */
.s-panel :global(.select-wrap:has(> select)::after) {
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
/* The settings sections were written with their own button names. They keep
   them, but each is now one of the app's buttons (see "Controls" in app.css)
   and shares its sizes: `.preset-btn` is a small button, `.test-btn` a normal
   one, `.test-btn.primary` the form's main action. */
.s-panel :global(.preset-btn) {
  display: inline-flex; align-items: center; justify-content: center;
  height: var(--ctl-h-sm); padding: 0 11px;
  background: var(--surface-2);
  border: 1px solid var(--border-2);
  color: var(--text);
  border-radius: var(--r-sm);
  cursor: pointer;
  font: 500 12.5px/1 var(--font);
  white-space: nowrap;
  transition: background 0.15s, border-color 0.15s, color 0.15s;
}
.s-panel :global(.preset-btn:hover) {
  background: var(--surface-3);
  border-color: color-mix(in srgb, var(--accent) 45%, var(--border-2));
}
/* A row where one button is the chosen one is not a row of actions, it is one
   setting with a value (theme, language, key or no key). It is drawn as a
   single segmented box — same look as `.seg` in app.css — so it cannot be
   mistaken for the action buttons that share the screen. Keyed on the row
   holding a chosen button, so every such row in every section gets it.
   Wraps, like the row of actions below: «Favoritos en el cuadro de texto |
   Píldora» measures 326 px and on a 360 phone the box around it measures 260,
   so without wrapping it sliced the card on the right (lot 172, 10-12). */
.s-panel :global(.preset-row:has(> .active-pill)) {
  display: inline-flex; flex-wrap: wrap; gap: 2px; padding: 3px;
  width: fit-content; max-width: 100%;
  background: var(--bg); border: 1px solid var(--border-2);
  border-radius: var(--r-sm);
}
.s-panel :global(.preset-row:has(> .active-pill) > .preset-btn) {
  height: calc(var(--ctl-h-sm) - 2px); padding: 0 13px;
  background: transparent; border-color: transparent;
  border-radius: calc(var(--r-sm) - 3px);
  color: var(--text-2);
}
.s-panel :global(.preset-row:has(> .active-pill) > .preset-btn:hover) {
  background: transparent; border-color: transparent; color: var(--text);
}
.s-panel :global(.preset-row:has(> .active-pill) > .preset-btn.active-pill) {
  background: var(--surface-3); color: var(--text);
  border-color: var(--border-2);
}
/* Wraps, unlike before. This row is "a field plus a button" and on a phone
   there is no width for both: without wrapping the button simply left the
   screen — Mostrar, Crear and the three Guardar buttons were all unreachable
   on mobile (reported live 2026-08-18). `min-width: 0` on the children lets
   the input shrink instead of pushing its neighbour out. */
.s-panel :global(.input-row) { display: flex; flex-wrap: wrap; gap: 6px; }
.s-panel :global(.input-row) > :global(*) { min-width: 0; }
/* A button beside a field is as tall as the field, whatever its own size is
   elsewhere: "Guardar" one step shorter than its input looked misaligned. */
.s-panel :global(.input-row > .preset-btn),
.s-panel :global(.input-row > .btn-danger),
.s-panel :global(.preset-row:has(> .finput, > .select-wrap) > .preset-btn) {
  height: var(--ctl-h); min-width: var(--ctl-h); padding: 0 14px; font-size: 13px;
}
.s-panel :global(.preset-row:has(> .finput, > .select-wrap)) { align-items: center; }
/* Has a height of its own. It used to have none and relied on stretching
   beside an input; alone under a form ("Añadir provider") it collapsed to the
   height of its text and was the smallest thing on the screen. */
.s-panel :global(.test-btn) {
  display: inline-flex; align-items: center; justify-content: center;
  min-height: var(--ctl-h); padding: 0 14px; background: var(--surface-2);
  border: 1px solid var(--border-2); color: var(--text);
  border-radius: var(--r-sm); cursor: pointer;
  font: 500 13px/1 var(--font); white-space: nowrap; flex-shrink: 0;
  transition: background 0.15s, border-color 0.15s, color 0.15s;
}
.s-panel :global(.test-btn:hover:not(:disabled)) {
  background: var(--surface-3);
  border-color: color-mix(in srgb, var(--accent) 45%, var(--border-2));
}
.s-panel :global(.test-btn:disabled) { opacity: .45; cursor: default; }
.s-panel :global(.test-btn.primary) {
  background: var(--accent); border-color: transparent;
  color: #14121f; font-weight: 600; padding: 0 18px;
}
:root.light .s-panel :global(.test-btn.primary) { color: #fff; }
.s-panel :global(.test-btn.primary:hover:not(:disabled)) {
  background: color-mix(in srgb, var(--accent) 88%, white);
  border-color: transparent;
}
/* Holds an icon and nothing else. Text does not fit in it: "Mostrar" used to
   be put in one and spilled out of both sides. */
.s-panel :global(.icon-btn) {
  width: var(--ctl-h); min-height: var(--ctl-h);
  background: var(--surface-2); border: 1px solid var(--border-2);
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
  /* Plain explanatory text: the line under a title or a field, not a box. */
  font-size: 12px;
  color: var(--text-3);
  line-height: 1.5;
  background: none;
  border: none;
  padding: 0;
}

/* Capabilities */
.s-panel :global(.caps-grid) {
  display: grid; grid-template-columns: 1fr 1fr 1fr; gap: 6px;
}
.s-panel :global(.cap-item) {
  display: flex; align-items: center; gap: 6px;
  font-size: 12px; padding: 4px 0;
}
.s-panel :global(.cap-dot) {
  width: 6px; height: 6px; border-radius: 50%; flex-shrink: 0;
  transition: all 0.2s;
}
.s-panel :global(.cap-on .cap-dot) { background: var(--green); }
.s-panel :global(.cap-off .cap-dot) { background: var(--text-3); }
.s-panel :global(.cap-on)  { color: var(--text-2); }
.s-panel :global(.cap-off) { color: var(--text-3); }

/* Memory scopes (Settings > Memoria) */
.s-panel :global(.skill-scope-tag) {
  margin-left: auto; color: var(--text-3); font-size: 10.5px;
  text-transform: uppercase; letter-spacing: 0.04em; flex-shrink: 0;
}

/* MCP servers (Settings > MCP) */
.s-panel :global(.mcp-servers) {
  display: flex; flex-direction: column; gap: 6px;
}
.s-panel :global(.mcp-server-row) {
  display: flex; align-items: center; gap: 8px;
  padding: 6px 8px; background: var(--bg); border: 1px solid var(--border);
  border-radius: var(--r-sm); font-size: 12px;
}
.s-panel :global(.mcp-dot) {
  width: 6px; height: 6px; border-radius: 50%; flex-shrink: 0;
}
.s-panel :global(.mcp-dot.mcp-on)  { background: var(--green); box-shadow: 0 0 6px rgba(74,222,128,0.5); }
.s-panel :global(.mcp-dot.mcp-off) { background: var(--text-3); }
.s-panel :global(.mcp-server-name) { font-weight: 600; color: var(--text); }
.s-panel :global(.mcp-server-status) { color: var(--text-3); }
.s-panel :global(.mcp-server-tools) { margin-left: auto; color: var(--text-3); font-size: 11px; }
/* A connector waiting for a person, in the row itself: the warning colour
   is the same one the tool cards use for "this needs you". */
.s-panel :global(.mcp-needs-login) { color: var(--warning, #d08770); font-size: 11px; }

.s-panel :global(.backend-grid) {
  display: grid;
  grid-template-columns: 1fr;
  gap: 6px;
}
.s-panel :global(.backend-chip) {
  /* A key/value row, not a box: name on the left, value on the right. */
  display: flex;
  justify-content: space-between;
  align-items: baseline;
  gap: 16px;
  padding: 7px 0;
  border-bottom: 1px solid var(--border);
}
.s-panel :global(.backend-chip:last-child) { border-bottom: none; }
.s-panel :global(.chip-k) {
  color: var(--text-3);
  font-size: 12px;
  flex-shrink: 0;
}
.s-panel :global(.chip-v) {
  color: var(--text-2);
  font-size: 12px;
  word-break: break-word;
  text-align: right;
  min-width: 0;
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
  display: inline-flex; align-items: center; justify-content: center;
  height: var(--ctl-h-sm); padding: 0 11px; flex-shrink: 0;
  border-radius: var(--r-sm);
  border: 1px solid color-mix(in srgb, var(--red) 35%, transparent);
  background: var(--red-soft);
  color: var(--red);
  font: 500 12.5px/1 var(--font);
  white-space: nowrap;
  cursor: pointer;
  transition: background 0.15s, border-color 0.15s;
}
.s-panel :global(.btn-danger:hover) {
  background: color-mix(in srgb, var(--red) 16%, transparent);
  border-color: color-mix(in srgb, var(--red) 60%, transparent);
}

/* The min-width:auto trap.
   A flex child will not shrink below its own content, so one long string —
   an endpoint URL, a file path, a model id, none of which have spaces to
   break at — sets the width of its whole row and pushes everything after it
   off the right edge. That is the "buttons escaping to the right" on a phone.
   Opting out has to happen at every level of the chain (.provider-row holds
   .prov-id-cell holds a div holds the URL); fixing only the outer row does
   nothing.
   `.model-k` is deliberately excluded: its min-width is what aligns the label
   column, and it carries no long strings. */
.s-panel :global(.provider-row) > :global(*),
.s-panel :global(.prov-id-cell),
.s-panel :global(.prov-id-cell) > :global(*),
.s-panel :global(.mcp-server-row) > :global(*),
.s-panel :global(.cap-item) > :global(*),
.s-panel :global(.model-v) {
  min-width: 0;
}
/* And once they may shrink, the unbreakable strings need somewhere to break. */
.s-panel :global(.prov-endpoint),
.s-panel :global(.model-v) {
  overflow-wrap: anywhere;
}

@media (max-width: 720px) {
  .s-layout {
    grid-template-columns: 1fr;
    grid-template-rows: auto 1fr;
  }
  /* One horizontal row of tabs on a phone: group headings would sit in it. */
  .s-nav-group { display: none; }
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
  /* A provider row is a name, its endpoint and a switch with its button: on a
     360 phone they do not fit on one line, and squeezing them leaves the name
     at 21 px — one letter per line, and the URL vertical (lot 172). It breaks
     in two: the identity above, the actions below and to the right. */
  .s-panel :global(.provider-row) { flex-wrap: wrap; }
  .s-panel :global(.prov-id-cell) { flex: 1 1 100%; }
  .s-panel :global(.prov-row-actions) { margin-left: auto; }
}
/* Deliberately the same language as Archivos: breadcrumbs, then rows of
   icon + body + chevron. Duplicated rather than shared because AssetsSection
   scopes its own styles; extracting one list component for Archivos, Memoria
   and Skills is the right end state and wants someone watching a screen. */
.s-panel :global(.mem-crumbs) {
  display: flex; align-items: center; gap: 6px; font-size: 12px; margin-bottom: 8px;
  flex-wrap: wrap;
}.s-panel :global(.mem-crumbs) > :global(*) { min-width: 0; }
.s-panel :global(.mem-crumb) {
  background: none; border: none; padding: 2px 4px; cursor: pointer;
  color: var(--text-3); font-size: 12px; border-radius: 4px; font-family: inherit;
  overflow-wrap: anywhere;
}
.s-panel :global(.mem-crumb:hover) { color: var(--text-2); }
.s-panel :global(.mem-crumb.active) { color: var(--text); cursor: default; }
.s-panel :global(.mem-sep) { color: var(--text-3); }

/* «Nueva nota» y «Mover a…»: una fila de campo más botón, la misma forma que
   el resto de la pantalla. Envolvente, porque en el móvil no caben. */
.s-panel :global(.mem-new-row),
.s-panel :global(.mem-move-row) {
  display: flex; flex-wrap: wrap; align-items: center; gap: 6px;
  margin-bottom: 10px;
}
.s-panel :global(.mem-move-row) { margin-top: 8px; margin-bottom: 0; }
.s-panel :global(.mem-new-scope),
.s-panel :global(.mem-move-target) { flex: 0 1 200px; min-width: 140px; }

.s-panel :global(.mem-list) {
  list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 2px;
}
.s-panel :global(.mem-main) {
  width: 100%; display: flex; align-items: center; gap: 10px;
  padding: 7px 10px; border-radius: var(--r-sm);
  background: none; border: none; color: inherit; text-align: left;
  cursor: pointer; font-family: inherit;
}
.s-panel :global(.mem-main:hover),
.s-panel :global(.mem-main.open) { background: var(--surface); }
/* A leaf with nothing behind it: no pointer, no hover. An affordance that
   promises a click the code never makes is worse than a plain row. */
.s-panel :global(.mem-main.static) { cursor: default; }
.s-panel :global(.mem-main.static:hover) { background: none; }
.s-panel :global(.mem-main) > :global(*) { min-width: 0; }
.s-panel :global(.mem-icon) { flex-shrink: 0; font-size: 13px; }
.s-panel :global(.mem-body) {
  display: flex; flex-direction: column; gap: 1px; min-width: 0; flex: 1;
}
.s-panel :global(.mem-name) {
  font-size: 13px; color: var(--text);
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.s-panel :global(.mem-meta) {
  font-size: 11px; color: var(--text-3);
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.s-panel :global(.mem-chev) { color: var(--text-3); flex-shrink: 0; }

.mem-editor { margin-top: 12px; }
.mem-textarea {
  min-height: 260px;
  resize: vertical;
  font-family: var(--font-mono, ui-monospace, monospace);
  font-size: 12px;
  line-height: 1.5;
  white-space: pre;
  overflow-wrap: normal;
  overflow-x: auto;
}
</style>
