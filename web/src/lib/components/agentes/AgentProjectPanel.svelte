<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import { onMount } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app, fetchProjects, deleteProject, confirmModal } from '$lib/stores/app.svelte';
  import { serverFetch, conn } from '$lib/stores/connection.svelte';
  import { ws, sendBuilderChatMessage, approveTool, rejectTool, stopGeneration } from '$lib/stores/ws.svelte';
  import ChatPane from '$lib/components/chat/ChatPane.svelte';
  import Dropdown from '$lib/components/ui/Dropdown.svelte';
  import { createBuilderDesignerController, createBuilderPreviewController } from '$lib/chat/builderController.svelte';
  import {
    defaultAgentTab,
    designerOpeners,
    diffAgentFields,
    draftHasContent,
    familyBlockState,
    familyLabel,
    formatVersionDate,
    instructionTokenEstimate,
    linkedFolderLabel,
    permissionModeOptions,
    probeMetaLine,
    thinkingChoice,
    thinkingFromChoice,
    unknownBlockedTools,
    withFamilyEnabled,
    type AgentFieldDiff,
    type AgentTab,
    type AgentToolFamily,
    type LinkedFolder,
    type ProbeReport,
  } from '$lib/agentProjectPanel';
  import type { ChatMessage } from '$lib/types';

  let { slug }: { slug: string } = $props();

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
    // No `mcp`: the form stopped offering it in DA3 (nothing read an agent's
    // MCP list, and a field nobody applies is what P12 is about). The file may
    // still carry one and the server keeps it across a save; this form just
    // does not pretend to edit it.
    generation: { temperature: number | null; enable_thinking: boolean | null };
  }

  const copy = $derived(copyFor(app.locale));
  const project = $derived(app.projects.find((p) => p.slug === slug) ?? null);

  interface AgentListEntry { slug: string; name: string; description: string }
  let agentList = $state<AgentListEntry[]>([]);
  let selectedAgentSlug = $state<string>('default');

  let selectedTab = $state<AgentTab>({ kind: 'project' });
  let builderSubTab = $state<'create' | 'configure' | 'preview'>('create');
  let hasUserNavigated = $state(false);

  let deleteConfirmName = $state('');

  async function confirmDeleteProject() {
    const ok = await deleteProject(slug);
    if (!ok) {
      error = copy.deleteProjectFailed;
    } else {
      app.modal = null; // Close modal on success
    }
  }

  let loading = $state(true);
  let saving = $state(false);
  let dirty = $state(false);
  let error = $state<string | null>(null);

  function emptyAgentDef(): AgentDef {
    return {
      // Not the project's name: a draft is its own thing, and a new agent used
      // to arrive called like the project it lives in (review lote D4).
      name: '',
      description: '',
      system_prompt: '',
      permission_mode: 'default',
      max_iterations: null,
      recommended_model: null,
      tools_blocked: [],
      conversation_starters: [],
      knowledge: [],
      generation: { temperature: null, enable_thinking: null },
    };
  }

  let form = $state<AgentDef>(emptyAgentDef());

  // --- The tools, as the server names them (DA4) ----------------------------
  // The form used to hold its own list of fifteen names, six of which are not
  // tools at all, so blocking them blocked nothing (P10). The families come
  // from `GET /api/agent-tools`, the same table the designer reads with
  // `list_tools`: one name, one meaning, in both places.
  let toolFamilies = $state<AgentToolFamily[]>([]);
  let toolFamiliesError = $state(false);

  async function loadToolFamilies(): Promise<void> {
    try {
      const res = await serverFetch('/api/agent-tools');
      if (!res.ok) {
        toolFamiliesError = true;
        return;
      }
      const body = await res.json();
      const families = Array.isArray(body?.families) ? body.families : [];
      toolFamilies = families
        .filter((family: any) => family && typeof family.key === 'string')
        .map((family: any) => ({
          key: family.key,
          label: String(family.label ?? family.key),
          label_es: String(family.label_es ?? family.label ?? family.key),
          paid: Boolean(family.paid),
          reaches_outside: Boolean(family.reaches_outside),
          tools: Array.isArray(family.tools) ? family.tools.filter((t: any) => typeof t === 'string') : [],
        }));
      toolFamiliesError = false;
    } catch {
      toolFamiliesError = true;
    }
  }

  /** The blocks that belong to no family: the old fake names can only leave. */
  const strayBlocks = $derived(unknownBlockedTools(form.tools_blocked, toolFamilies));

  function toggleFamily(family: AgentToolFamily): void {
    // A family that is half blocked turns fully off on the first click: turning
    // it off never grants anything, turning it on does.
    const state = familyBlockState(family, form.tools_blocked);
    form.tools_blocked = withFamilyEnabled(family, form.tools_blocked, state === 'off');
    markDirty();
  }

  function dropStrayBlocks(): void {
    form.tools_blocked = form.tools_blocked.filter((tool) => !strayBlocks.includes(tool));
    markDirty();
  }

  const permissionOptions = $derived(permissionModeOptions({
    // Plain labels the app already ships, so the two lists cannot drift.
    modeDefault: copy.agentModeDefault,
    modeAsk: copy.remoteModeAsk,
    modeEdit: copy.remoteModeEdit,
    modeAuto: copy.remoteModeAuto,
    modePlan: copy.remoteModePlan,
    modeYolo: copy.remoteModeYolo,
  }));

  const thinkingOptions = $derived([
    { value: '', label: copy.agentThinkingAny },
    { value: 'on', label: copy.agentThinkingOn },
    { value: 'off', label: copy.agentThinkingOff },
  ]);

  let newStarter = $state('');

  /**
   * The models this server serves, as the form offers them.
   *
   * The value is `provider/model` when the server lists the bare model under one
   * provider — the same shape the server resolves and the same one the pill will
   * read. "No model" is the first option: an agent that recommends nothing is
   * the normal case, not an empty box to fill.
   */
  const modelOptions = $derived.by(() => {
    const options: { value: string; label: string }[] = [
      { value: '', label: copy.agentModelAny },
    ];
    for (const provider of conn.backend?.providers ?? []) {
      for (const model of provider.models ?? []) {
        const value = `${provider.id}/${model}`;
        options.push({ value, label: `${model} · ${provider.label}` });
      }
    }
    return options;
  });

  // --- The draft lives on the server (DA2) ----------------------------------
  // The panel no longer applies the model's patch itself: the server runs
  // `update_agent_draft`, validates it and sends the draft back in an
  // `agent_draft` frame. This is the one place that frame becomes form state.
  function applyServerDraft(draft: any): void {
    if (!draft || typeof draft !== 'object') return;
    const next: AgentDef = {
      ...form,
      // A field the frame does not carry is a field the draft does not have:
      // clearing it in the designer must clear it here too.
      name: typeof draft.name === 'string' ? draft.name : '',
      description: typeof draft.description === 'string' ? draft.description : '',
      system_prompt: typeof draft.instructions === 'string' ? draft.instructions : '',
      recommended_model: typeof draft.recommended_model === 'string' ? draft.recommended_model : null,
      tools_blocked: Array.isArray(draft.tools_blocked)
        ? draft.tools_blocked.filter((t: any) => typeof t === 'string')
        : [],
      conversation_starters: Array.isArray(draft.conversation_starters)
        ? draft.conversation_starters.filter((t: any) => typeof t === 'string')
        : [],
      // The draft calls it `max_steps`, the agent file `max_iterations`: one
      // translation, here, next to the one for the instructions (DA3, task 4).
      max_iterations: typeof draft.max_steps === 'number' && draft.max_steps > 0
        ? draft.max_steps
        : null,
    };
    form = next;
    dirty = true;
    ws.agentDraft = $state.snapshot(next);
  }

  /** The designer session id for this project, so a reload reads its draft back. */
  function storedSessionId(): string | null {
    try {
      return localStorage.getItem(`blazer.designer-session.${slug}`);
    } catch {
      return null;
    }
  }

  function rememberSession(id: string | null): void {
    try {
      if (id) localStorage.setItem(`blazer.designer-session.${slug}`, id);
      else localStorage.removeItem(`blazer.designer-session.${slug}`);
    } catch {
      // A browser with no storage still gets the in-memory draft.
    }
  }

  let draftSaveTimer: ReturnType<typeof setTimeout> | null = null;

  /** What the person types in the form is the newest word on a field. */
  function scheduleDraftSave(): void {
    if (draftSaveTimer) clearTimeout(draftSaveTimer);
    draftSaveTimer = setTimeout(() => {
      void saveDraftNow();
    }, 400);
  }

  /**
   * Save the form's draft right now. The trial run reads the server's copy, so
   * a keystroke 300 ms before «Probar» has to be there: the debounced save is
   * flushed instead of waited for.
   */
  async function saveDraftNow(): Promise<void> {
    const sessionId = ws.builderSessionId;
    if (!sessionId) return;
    try {
      await serverFetch(`/api/designer-sessions/${sessionId}/draft`, {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify($state.snapshot(form)),
      });
    } catch {
      // The server keeps the last good copy; the next keystroke retries.
    }
  }

  async function restoreDraft(sessionId: string): Promise<void> {
    try {
      const res = await serverFetch(`/api/designer-sessions/${sessionId}/draft`);
      if (!res.ok) return;
      const body = await res.json();
      const draft = body?.draft ?? {};
      if (!draft || Object.keys(draft).length === 0) return;
      const id = crypto.randomUUID().slice(0, 8);
      ws.agentDrafts.push({
        id,
        form: { ...emptyAgentDef() },
        messages: [],
        sessionId,
      });
      hasUserNavigated = true;
      selectedTab = { kind: 'draft', id };
      selectedAgentSlug = id;
      builderSubTab = 'create';
      applyServerDraft(draft);
    } catch {
      // No draft yet is the normal first visit, not an error to show.
    }
  }

  $effect(() => {
    // Fresh builder state only when a DIFFERENT project's builder opens.
    // Remounting the same project's panel (user visited another tab and came
    // back) must RESUME: the draft form and designer chat used to die with
    // the component ("el borrador se ha perdido", 2026-07-08).
    if (slug && ws.builderSlug !== slug) {
      ws.builderSlug = slug;
      // Reloading the page used to lose the agent with the tab (P17): the
      // session id is kept per project, and its draft is read back from the
      // server below.
      const stored = storedSessionId();
      ws.builderSessionId = stored ?? crypto.randomUUID();
      rememberSession(ws.builderSessionId);
      ws.builderMessages = [];
      ws.builderGenerating = false;
      ws.agentDraft = null;
      ws.agentDrafts = []; // a different project's drafts don't carry over
      if (stored) void restoreDraft(stored);
    } else if (slug && !hasUserNavigated) {
      // Same project remount → resume the draft that was active (matched by its
      // chat session), so leaving a tab and coming back doesn't lose it.
      const active = ws.agentDrafts.find((d) => d.sessionId === ws.builderSessionId);
      if (active) {
        hasUserNavigated = true;
        selectedTab = { kind: 'draft', id: active.id };
        form = { ...emptyAgentDef(), ...(ws.agentDraft ?? active.form) };
        selectedAgentSlug = active.id;
        builderSubTab = 'create';
        dirty = draftHasContent(form, ws.builderMessages.length);
      }
    }
  });

  // Picking an example is the same as typing it: one real turn, on purpose.
  // Nothing here runs on open any more — the old $effect greeted the designer
  // with "Hola, quiero crear un nuevo agente" by itself and spent a whole turn
  // (~5,500 prompt tokens) before anybody typed (30-11, "el saludo sin turno").
  // agentProjectPanel.test.ts reads this file to keep it that way.
  function sendDesignerOpener(text: string) {
    if (!ws.builderSessionId || ws.builderGenerating) return;
    sendBuilderChatMessage(text, slug);
  }

  onMount(() => {
    if (app.projects.length === 0) fetchProjects();
    loadAgentList();
    void loadToolFamilies();
    void loadProjectExtras();

    ws.onAgentDraft = (draft, _warnings, source) => {
      // The person's own edit already drew the form; repainting it from the
      // echo would fight the cursor.
      if (source === 'person') return;
      applyServerDraft(draft);
    };

    return () => {
      // Leaving the panel mid-generation must CANCEL the designer's stream:
      // orphaned builder chunks used to fall through the router and print
      // into the normal chat view (live finding 2026-07-08).
      if (ws.builderGenerating) stopGeneration();
      // Detach the callback but PRESERVE the builder session, chat and drafts
      // in the global store — the panel resumes them on remount (the reset
      // happens only when a different project's builder opens). Snapshot the
      // active draft so its parked copy is current when the user comes back.
      ws.onAgentDraft = null;
      parkActiveDraft();
      ws.agentDraft = $state.snapshot(form);
    };
  });

  $effect(() => {
    if (slug) loadAgent();
  });

  $effect(() => {
    if (app.pendingAgentCreate) {
      app.pendingAgentCreate = false;
      hasUserNavigated = true;
      createNewDraft();
      return;
    }
    if (!hasUserNavigated) {
      selectedTab = defaultAgentTab(agentList);
    }
  });

  async function loadAgentList() {
    try {
      const res = await serverFetch(`/api/projects/${slug}/agents`);
      agentList = res.ok ? await res.json() : [];
    } catch {
      agentList = [];
    }
  }

  async function loadAgent() {
    loading = true;
    error = null;
    try {
      const url = selectedAgentSlug === 'default'
        ? `/api/projects/${slug}/agent`
        : `/api/projects/${slug}/agents/${selectedAgentSlug}`;
      const res = await serverFetch(url);
      if (res.status === 404) {
        form = emptyAgentDef();
        builderSubTab = 'create';
      } else if (res.ok) {
        const def = await res.json();
        form = { ...form, ...def };
        builderSubTab = 'configure';
      }
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }

  function selectTab(tab: AgentTab) {
    hasUserNavigated = true;
    if (tab.kind === 'draft') {
      selectDraft(tab.id);
      return;
    }
    // Leaving a draft for the project/an agent: snapshot it so it survives.
    parkActiveDraft();
    selectedTab = tab;
    if (tab.kind === 'agent') {
      selectAgent(tab.slug);
    } else if (tab.kind === 'project') {
      // Coming back to the project tab re-reads what lives in the project
      // (name, memory binding, documents): another tab may have changed it.
      projectFieldsLoaded = false;
      void loadProjectExtras();
    }
  }

  function selectAgent(agentSlug: string) {
    selectedAgentSlug = agentSlug;
    loadAgent();
    if (showVersions) void loadVersions();
  }

  // --- Multi-draft management -----------------------------------------------
  // "+ Nuevo agente" opens a DRAFT tab (pre-confirmation), each discardable
  // with an X. The ACTIVE draft's live state is `form` + ws.builderMessages/
  // builderSessionId (so the WS router is untouched); parked drafts are
  // snapshots in ws.agentDrafts. The active draft is identified by matching
  // ws.builderSessionId to a draft's sessionId, so it survives panel remounts.
  function activeDraftId(): string | null {
    return selectedTab.kind === 'draft' ? selectedTab.id : null;
  }

  // The active draft's live name lives in `form` (its parked snapshot is stale
  // until the user switches away), so read from `form` for the active tab.
  function draftTabLabel(draft: { id: string; form: any }): string {
    const name = (activeDraftId() === draft.id ? form.name : draft.form?.name) ?? '';
    return name.trim() || copy.draftUnnamed;
  }

  // Snapshot the currently-active draft's live form/chat back into its parked
  // entry, so switching away never loses edits (this is the bug: the old
  // "Nuevo agente" wiped the form outright).
  function parkActiveDraft() {
    const id = activeDraftId();
    if (!id) return;
    const entry = ws.agentDrafts.find((d) => d.id === id);
    if (entry) {
      entry.form = $state.snapshot(form);
      entry.messages = [...ws.builderMessages];
      entry.sessionId = ws.builderSessionId ?? entry.sessionId;
    }
  }

  function loadDraftIntoActive(draft: { id: string; form: any; messages: ChatMessage[]; sessionId: string }) {
    form = { ...emptyAgentDef(), ...draft.form };
    ws.builderMessages = [...draft.messages];
    ws.builderSessionId = draft.sessionId;
    rememberSession(draft.sessionId);
    ws.agentDraft = $state.snapshot(form);
    selectedAgentSlug = draft.id;
    builderSubTab = 'create';
    dirty = draftHasContent(form, ws.builderMessages.length);
  }

  function createNewDraft() {
    if (ws.builderGenerating) stopGeneration();
    parkActiveDraft();
    const draft = {
      id: crypto.randomUUID().slice(0, 8),
      form: emptyAgentDef(),
      messages: [] as ChatMessage[],
      sessionId: crypto.randomUUID(),
    };
    ws.agentDrafts.push(draft);
    selectedTab = { kind: 'draft', id: draft.id };
    loadDraftIntoActive(draft);
    rememberSession(draft.sessionId);
  }

  function selectDraft(id: string) {
    if (id === activeDraftId()) return;
    if (ws.builderGenerating) stopGeneration();
    parkActiveDraft();
    const draft = ws.agentDrafts.find((d) => d.id === id);
    if (!draft) return;
    selectedTab = { kind: 'draft', id };
    loadDraftIntoActive(draft);
  }

  function discardDraft(id: string) {
    const draft = ws.agentDrafts.find((d) => d.id === id);
    if (!draft) return;
    const isActive = id === activeDraftId();
    const hasContent = isActive
      ? draftHasContent(form, ws.builderMessages.length)
      : draftHasContent(draft.form, draft.messages.length);
    if (hasContent) {
      confirmModal(copy.discardDraftConfirm, () => discardDraftNow(id));
      return;
    }
    discardDraftNow(id);
  }

  /** The discard itself, once the person has answered the modal. */
  function discardDraftNow(id: string): void {
    const isActive = id === activeDraftId();
    if (isActive && ws.builderGenerating) stopGeneration();
    ws.agentDrafts = ws.agentDrafts.filter((d) => d.id !== id);
    if (isActive) {
      const next = ws.agentDrafts[0];
      if (next) {
        selectedTab = { kind: 'draft', id: next.id };
        loadDraftIntoActive(next);
      } else {
        selectedTab = { kind: 'project' };
        ws.agentDraft = null;
        ws.builderMessages = [];
        ws.builderSessionId = null;
      }
    }
  }

  async function saveAgent() {
    const draftId = activeDraftId();
    const isDraft = selectedTab.kind === 'draft';
    saving = true;
    error = null;
    try {
      // A draft is a NEW agent, so it is created through the collection and the
      // server names it: it owns `slugify` (the one that knows «Diseñador» is
      // `disenador`) and it is the one that can tell whether the name is taken.
      // An existing agent keeps its slug for life, so editing it is a PUT.
      const url = isDraft
        ? `/api/projects/${slug}/agents`
        : selectedAgentSlug === 'default'
          ? `/api/projects/${slug}/agent`
          : `/api/projects/${slug}/agents/${selectedAgentSlug}`;
      const res = await serverFetch(url, {
        method: isDraft ? 'POST' : 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(form),
      });
      if (!res.ok) {
        const body = await res.json().catch(() => ({}));
        if (res.status === 409) {
          error = copy.agentNameTaken.replace('{name}', body.name ?? body.slug ?? '');
        } else if (res.status === 400 && body.reason === 'no-name') {
          error = copy.agentNameRequired;
        } else {
          error = body.error ?? `HTTP ${res.status}`;
        }
        return;
      }
      const saved = await res.json().catch(() => ({}));
      if (isDraft && typeof saved.slug === 'string' && saved.slug) {
        selectedAgentSlug = saved.slug;
      }
      dirty = false;
      ws.agentDraft = null; // saved — nothing left to resume
      rememberSession(null);
      await fetchProjects();
      await loadAgentList();
      if (isDraft) {
        // Promote: drop the draft tab, land on the new agent's tab.
        if (draftId) ws.agentDrafts = ws.agentDrafts.filter((d) => d.id !== draftId);
        selectedTab = { kind: 'agent', slug: selectedAgentSlug };
      }
      await loadVersions();
    } catch (e) {
      error = String(e);
    } finally {
      saving = false;
    }
  }

  // --- Versions (DA4, task 5) -----------------------------------------------
  // Saving used to overwrite the file: a designer that spoiled a good set of
  // instructions left no way back and no way to see what it changed (P18). The
  // server keeps the last twenty saves next to the agent, and this is the list.
  interface AgentVersionEntry { id: string; saved_at: string; name: string }

  let versions = $state<AgentVersionEntry[]>([]);
  let showVersions = $state(false);
  let versionsLoading = $state(false);
  let versionsError = $state<string | null>(null);
  let versionDiff = $state<AgentFieldDiff[] | null>(null);

  async function loadVersions(): Promise<void> {
    if (selectedTab.kind !== 'agent') return;
    versionsLoading = true;
    try {
      const res = await serverFetch(`/api/projects/${slug}/agents/${selectedAgentSlug}/history`);
      if (!res.ok) {
        versions = [];
        versionsError = copy.agentVersionsFailed.replace('{status}', String(res.status));
        return;
      }
      const body = await res.json().catch(() => ({}));
      versions = Array.isArray(body?.versions) ? body.versions : [];
      versionsError = null;
    } catch (e) {
      versionsError = String(e);
    } finally {
      versionsLoading = false;
    }
  }

  function toggleVersions(): void {
    showVersions = !showVersions;
    versionDiff = null;
    if (showVersions) void loadVersions();
  }

  // The permission modes as this branch names them. DA4's panel branch turns
  // this map into `permissionModeOptions` in `agentProjectPanel.ts`; the keys are
  // the same so the two merge into one.
  const permissionLabels = $derived<Record<string, string>>({
    default: copy.agentModeDefault,
    ask: copy.remoteModeAsk,
    accept_edits: copy.remoteModeEdit,
    bypass_permissions: copy.remoteModeAuto,
    plan: copy.remoteModePlan,
    yolo: copy.remoteModeYolo,
  });

  /** The copy `diffAgentFields` reads, with the labels the form already shows. */
  function diffCopy() {
    return {
      name: copy.name,
      description: copy.description,
      instructions: copy.instructions,
      model: copy.recommendedModel,
      tools: copy.tools,
      starters: copy.conversationStarters,
      maxSteps: copy.maxSteps,
      permissions: copy.agentPermissions,
      temperature: copy.agentTemperature,
      thinking: copy.agentThinking,
      on: copy.agentThinkingOn,
      off: copy.agentThinkingOff,
      empty: copy.agentEmptyValue,
      permissionLabel: (value: string) => permissionLabels[value] ?? value,
    };
  }

  async function readVersion(versionId: string): Promise<AgentDef | null> {
    try {
      const res = await serverFetch(
        `/api/projects/${slug}/agents/${selectedAgentSlug}/history/${encodeURIComponent(versionId)}`,
      );
      if (!res.ok) {
        error = copy.agentVersionFailed.replace('{status}', String(res.status));
        return null;
      }
      return (await res.json()) as AgentDef;
    } catch (e) {
      error = String(e);
      return null;
    }
  }

  /** What changed between the version and what the form holds right now. */
  async function showVersionDiff(versionId: string): Promise<void> {
    versionDiff = null;
    const version = await readVersion(versionId);
    if (!version) return;
    versionDiff = diffAgentFields(form, version, diffCopy());
  }

  function restoreVersion(version: AgentVersionEntry): void {
    confirmModal(
      copy.agentRestoreConfirm.replace('{date}', formatVersionDate(version.saved_at, app.locale)),
      () => { void restoreVersionNow(version.id); },
    );
  }

  /**
   * Going back is a save of the old definition: the server keeps what is there
   * now as one more version, so a wrong step back is another step forward.
   */
  async function restoreVersionNow(versionId: string): Promise<void> {
    const version = await readVersion(versionId);
    if (!version) return;
    saving = true;
    error = null;
    try {
      const url = selectedAgentSlug === 'default'
        ? `/api/projects/${slug}/agent`
        : `/api/projects/${slug}/agents/${selectedAgentSlug}`;
      const res = await serverFetch(url, {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(version),
      });
      if (!res.ok) {
        error = copy.agentRestoreFailed.replace('{status}', String(res.status));
        return;
      }
      form = { ...form, ...version };
      dirty = false;
      versionDiff = null;
      await loadVersions();
      await loadAgent();
      await loadAgentList();
    } catch (e) {
      error = String(e);
    } finally {
      saving = false;
    }
  }

  function markDirty() {
    dirty = true;
    // Manual edits survive panel remounts too, same as designer patches.
    ws.agentDraft = $state.snapshot(form);
    // And they reach the server, so the designer reads them as the newest word
    // on those fields instead of writing over them from memory (DA2, task 5).
    scheduleDraftSave();
  }

  function deleteAgent(agentSlug: string, name: string) {
    confirmModal(copy.deleteAgentConfirm.replace('{name}', name), () => {
      void deleteAgentNow(agentSlug);
    });
  }

  async function deleteAgentNow(agentSlug: string): Promise<void> {
    try {
      const res = await serverFetch(`/api/projects/${slug}/agents/${agentSlug}`, {
        method: 'DELETE'
      });
      if (res.ok || res.status === 404) {
        await loadAgentList();
        if (selectedTab.kind === 'agent' && selectedTab.slug === agentSlug) {
          selectTab({ kind: 'project' });
        }
      } else {
        error = copy.deleteAgentFailed.replace('{status}', String(res.status));
      }
    } catch (e) {
      error = String(e);
    }
  }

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

  let testMessages = $state<Array<{ role: 'user' | 'assistant'; content: string; thinkingContent?: string }>>([]);
  let testInput = $state('');
  let testGenerating = $state(false);
  /** What the last trial used, on which model and what it cost (DA3). */
  let testReport = $state<ProbeReport | null>(null);
  let testError = $state<string | null>(null);

  function splitThinkBlock(raw: string): { content: string; thinkingContent?: string } {
    const match = raw.match(/^\s*<think>([\s\S]*?)<\/think>\s*([\s\S]*)$/);
    if (!match) return { content: raw };
    return { thinkingContent: match[1].trim(), content: match[2].trim() };
  }

  /**
   * «Probar» runs the agent being built, on the server: its own instructions,
   * its model, its tools and the project's documents. What only reads goes
   * through; what writes outside is simulated there, so a trial never sends a
   * mail or pays for a video (DA3, task 1). The old preview posted the form to
   * the plain completion endpoint with a made-up "preview mode" system prompt:
   * another prompt, no tools, the active model (P16).
   */
  async function sendTestMessage() {
    const text = testInput.trim();
    if (!text || testGenerating) return;
    const sessionId = ws.builderSessionId;
    if (!sessionId) return;
    testInput = '';
    testMessages = [...testMessages, { role: 'user', content: text }];
    testGenerating = true;
    testError = null;
    testReport = null;

    try {
      // The trial reads the server's draft: flush what was typed a moment ago.
      await saveDraftNow();
      const res = await serverFetch(`/api/designer-sessions/${sessionId}/test-agent`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ message: text, project: slug }),
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        testError = data?.error ?? `HTTP ${res.status}`;
        testMessages = [
          ...testMessages,
          { role: 'assistant', content: `${copy.probeTrialFailed}: ${testError}` },
        ];
        return;
      }
      const report = data as ProbeReport;
      testReport = report;
      testMessages = [
        ...testMessages,
        { role: 'assistant', ...splitThinkBlock(report.answer ?? '') },
      ];
    } catch (e) {
      testError = String(e);
      testMessages = [
        ...testMessages,
        { role: 'assistant', content: `${copy.probeTrialFailed}: ${testError}` },
      ];
    } finally {
      testGenerating = false;
    }
  }

  const designerController = createBuilderDesignerController(() => slug);

  const previewController = createBuilderPreviewController({
    getMessages: () => testMessages.map((m, idx) => ({
      id: `preview-${idx}`,
      role: m.role,
      content: m.content,
      thinkingContent: m.thinkingContent,
      isThinking: Boolean(m.thinkingContent),
      isThinkingDone: true,
      done: true,
    })),
    getStatus: () => testGenerating ? 'running' : 'idle',
    send: (text) => { testInput = text; sendTestMessage(); },
  });

  // --- The project itself (DA5) ---------------------------------------------
  // The project's name is its own now (`.blazer/project.toml`), not the folder
  // slug: «Diseño Web» no longer comes back as «diseno web». Renaming moves the
  // name, never the folder, so `slug` keeps addressing everything.
  let projectNameDraft = $state('');
  let projectDescriptionDraft = $state('');
  // The text every chat in the project carries, agent or not (answer 4).
  let projectInstructionsDraft = $state('');
  let projectSaving = $state(false);
  let projectSaved = $state(false);
  let projectError = $state<string | null>(null);
  let projectFieldsLoaded = $state(false);

  interface MemoryBinding {
    own: boolean;
    bound_to: string | null;
    bound_to_name: string | null;
  }
  let memoryBinding = $state<MemoryBinding>({ own: true, bound_to: null, bound_to_name: null });

  // The knowledge is the project's: one list, shared by every agent (P20/P21).
  // The agent file may still carry a `knowledge` list from before; nothing
  // reads it and this panel no longer offers it.
  // The folders of this project: one per machine, announced by each TUI that
  // has a `link.toml` pointing here (DA6). Read-only on this side — a machine
  // says where it works, the web does not guess it.
  let linkedFolders = $state<LinkedFolder[]>([]);

  let knowledgeFiles = $state<string[]>([]);
  let knowledgeError = $state<string | null>(null);
  let knowledgeBusy = $state(false);

  $effect(() => {
    // Fill the fields once the project list has arrived, and never while the
    // person is typing over them.
    if (!project || projectFieldsLoaded) return;
    projectNameDraft = project.name;
    projectDescriptionDraft = project.description ?? '';
    projectInstructionsDraft = project.instructions ?? '';
    projectFieldsLoaded = true;
  });

  async function loadProjectExtras(): Promise<void> {
    await Promise.all([loadMemoryBinding(), loadKnowledge(), loadLinkedFolders()]);
  }

  async function loadLinkedFolders(): Promise<void> {
    try {
      const res = await serverFetch(`/api/projects/${slug}/folders`);
      if (!res.ok) return;
      const body = await res.json();
      linkedFolders = Array.isArray(body) ? body : [];
    } catch {
      // The tab says "none yet", which is also what a server that cannot
      // answer shows: the list is a convenience, never a blocker.
    }
  }

  async function loadMemoryBinding(): Promise<void> {
    try {
      const res = await serverFetch(`/api/projects/${slug}/memory/binding`);
      if (!res.ok) return;
      const body = await res.json();
      memoryBinding = {
        own: Boolean(body.own),
        bound_to: body.boundTo ?? body.bound_to ?? null,
        bound_to_name: body.boundToName ?? body.bound_to_name ?? null,
      };
    } catch {
      // A panel that cannot read the binding says nothing rather than lying.
    }
  }

  async function loadKnowledge(): Promise<void> {
    try {
      const res = await serverFetch(`/api/projects/${slug}/knowledge`);
      if (!res.ok) return;
      const body = await res.json();
      knowledgeFiles = Array.isArray(body?.files) ? body.files : [];
    } catch {
      knowledgeFiles = [];
    }
  }

  async function saveProjectMeta(): Promise<void> {
    const name = projectNameDraft.trim();
    if (!name) {
      projectError = copy.projectNameRequired;
      return;
    }
    projectSaving = true;
    projectError = null;
    projectSaved = false;
    try {
      const res = await serverFetch(`/api/projects/${slug}`, {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({
          name,
          description: projectDescriptionDraft.trim(),
          instructions: projectInstructionsDraft.trim(),
        }),
      });
      if (!res.ok) {
        projectError = copy.projectRenameFailed.replace('{status}', String(res.status));
        return;
      }
      // What the server stored is what the fields show. Refilling them from the
      // list answered an older `app.projects`, so a saved name came back as the
      // old one until a reload.
      const saved = await res.json().catch(() => null);
      if (saved && typeof saved.name === 'string') projectNameDraft = saved.name;
      if (saved && typeof saved.description === 'string') {
        projectDescriptionDraft = saved.description;
      }
      if (saved && typeof saved.instructions === 'string') {
        projectInstructionsDraft = saved.instructions;
      }
      await fetchProjects();
      projectFieldsLoaded = true;
      projectSaved = true;
    } catch (e) {
      projectError = String(e);
    } finally {
      projectSaving = false;
    }
  }

  let showMemoryPicker = $state(false);
  let memoryTargets = $state<string[]>([]);
  let memoryChoice = $state<string>('own');
  let memoryLoading = $state(false);
  let memoryBindMsg = $state('');

  async function toggleMemoryPicker() {
    if (showMemoryPicker) { showMemoryPicker = false; return; }
    memoryLoading = true;
    showMemoryPicker = true;
    memoryChoice = memoryBinding.bound_to ?? 'own';
    memoryBindMsg = '';
    try {
      const res = await serverFetch('/api/projects/memory-targets');
      memoryTargets = res.ok ? (await res.json()).filter((s: string) => s !== slug) : [];
    } catch {
      memoryTargets = [];
    } finally {
      memoryLoading = false;
    }
  }

  async function confirmMemoryBind() {
    try {
      // Choosing its own memory again is how a shared one is let go: removing
      // the marker, not writing a note in the owner's folder.
      if (memoryChoice === 'own') {
        if (memoryBinding.own) {
          showMemoryPicker = false;
          return;
        }
        const res = await serverFetch(`/api/projects/${slug}/memory/bind`, { method: 'DELETE' });
        if (!res.ok && res.status !== 404) {
          const body = await res.json().catch(() => ({}));
          memoryBindMsg = body.error ?? `HTTP ${res.status}`;
          return;
        }
      } else {
        const res = await serverFetch(`/api/projects/${slug}/memory/bind`, {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ target: memoryChoice }),
        });
        if (!res.ok) {
          const body = await res.json().catch(() => ({}));
          memoryBindMsg = body.error ?? `HTTP ${res.status}`;
          return;
        }
      }
      showMemoryPicker = false;
      await loadMemoryBinding();
      await fetchProjects();
    } catch (e) {
      memoryBindMsg = String(e);
    }
  }

  /** The error a refused upload carries, in the person's language. */
  function knowledgeUploadError(status: number, body: any, file: string): string {
    const reason = body?.reason;
    if (reason === 'unsupported-format') return copy.projectKnowledgeUnsupported.replace('{file}', file);
    if (reason === 'no-vision') return copy.projectKnowledgeNoVision.replace('{file}', file);
    const detail = body?.error ?? `HTTP ${status}`;
    return copy.projectKnowledgeUploadFailed.replace('{file}', file).replace('{error}', detail);
  }

  async function handleKnowledgeUpload(e: Event) {
    const input = e.target as HTMLInputElement;
    const files = input.files;
    if (!files || files.length === 0) return;

    const formData = new FormData();
    for (const file of files) formData.append('file', file);

    knowledgeBusy = true;
    knowledgeError = null;
    try {
      const res = await serverFetch(`/api/projects/${slug}/knowledge`, { method: 'POST', body: formData });
      if (!res.ok) {
        const body = await res.json().catch(() => ({}));
        const file = body?.file ?? input.value.split(/[\\/]/).pop() ?? '';
        knowledgeError = knowledgeUploadError(res.status, body, file);
        return;
      }
      await loadKnowledge();
    } catch (e) {
      knowledgeError = String(e);
    } finally {
      knowledgeBusy = false;
      input.value = '';
    }
  }

  function removeProjectKnowledge(file: string) {
    confirmModal(copy.projectKnowledgeRemoveWarn.replace('{file}', file), () => {
      void removeProjectKnowledgeNow(file);
    });
  }

  async function removeProjectKnowledgeNow(file: string): Promise<void> {
    knowledgeBusy = true;
    knowledgeError = null;
    try {
      const res = await serverFetch(
        `/api/projects/${slug}/knowledge/${encodeURIComponent(file)}`,
        { method: 'DELETE' },
      );
      if (!res.ok && res.status !== 404) {
        knowledgeError = copy.removeKnowledgeFailed.replace('{status}', String(res.status));
        return;
      }
      await loadKnowledge();
    } catch (e) {
      knowledgeError = String(e);
    } finally {
      knowledgeBusy = false;
    }
  }
</script>

<div class="agent-project-panel">
  <div class="agent-tab-strip">
    <button
      class="strip-tab"
      class:active={selectedTab.kind === 'project'}
      onclick={() => selectTab({ kind: 'project' })}
    >
      {copy.projectTabLabel}
    </button>
    {#each agentList as agent}
      <span class="strip-tab strip-tab-agent" class:active={selectedTab.kind === 'agent' && selectedTab.slug === agent.slug}>
        <button type="button" class="agent-label" onclick={() => selectTab({ kind: 'agent', slug: agent.slug })}>
          {agent.name}
        </button>
        <button type="button" class="agent-x" title={copy.deleteAgentTitle} aria-label={copy.deleteAgentTitle} onclick={() => deleteAgent(agent.slug, agent.name)}>×</button>
      </span>
    {/each}
    {#each ws.agentDrafts as draft (draft.id)}
      <span class="strip-tab strip-tab-draft" class:active={selectedTab.kind === 'draft' && selectedTab.id === draft.id}>
        <button type="button" class="draft-label" onclick={() => selectTab({ kind: 'draft', id: draft.id })}>
          {draftTabLabel(draft)}
        </button>
        <button type="button" class="draft-x" title={copy.discardDraft} aria-label={copy.discardDraft} onclick={() => discardDraft(draft.id)}>×</button>
      </span>
    {/each}
    <button
      class="strip-tab strip-tab-new"
      onclick={createNewDraft}
    >
      + {copy.newAgentSpecialist}
    </button>
  </div>

  {#if selectedTab.kind === 'project'}
    <div class="project-settings-tab">
      <div class="project-identity">
        <label class="field-label">
          {copy.projectName}
          <input
            type="text"
            bind:value={projectNameDraft}
            placeholder={slug}
            oninput={() => { projectSaved = false; projectError = null; }}
          />
        </label>
        <label class="field-label">
          {copy.projectDescription}
          <textarea
            rows="2"
            bind:value={projectDescriptionDraft}
            placeholder={copy.projectDescriptionPlaceholder}
            oninput={() => { projectSaved = false; projectError = null; }}
          ></textarea>
        </label>
        <label class="field-label">
          {copy.projectInstructions}
          <textarea
            rows="3"
            bind:value={projectInstructionsDraft}
            placeholder={copy.projectInstructionsPlaceholder}
            oninput={() => { projectSaved = false; projectError = null; }}
          ></textarea>
        </label>
        <p class="project-hint">{copy.projectInstructionsHint}</p>
        {#if projectError}<div class="form-error">{projectError}</div>{/if}
        {#if projectSaved}<div class="form-ok">{copy.projectSaved}</div>{/if}
        <button class="project-save-btn" disabled={projectSaving} onclick={saveProjectMeta}>
          {projectSaving ? copy.saving : copy.projectSave}
        </button>
        <p class="project-hint">{copy.projectRenameHint}</p>
      </div>

      <div class="project-memory-row">
        <span class="memory-label">
          {#if memoryBinding.own}
            {copy.memoryOwn}
          {:else}
            {copy.memorySharedWith.replace('{project}', memoryBinding.bound_to_name ?? memoryBinding.bound_to ?? '')}
          {/if}
        </span>
        <button class="memory-btn" onclick={toggleMemoryPicker}>
          {showMemoryPicker ? copy.cancel : copy.configure}
        </button>
      </div>
      {#if showMemoryPicker}
        <div class="memory-picker">
          {#if memoryLoading}
            <span>{copy.loading}</span>
          {:else}
            {#if memoryBindMsg}<div class="form-error">{memoryBindMsg}</div>{/if}
            <Dropdown
              options={[
                { value: 'own', label: copy.memoryOwnShort },
                ...memoryTargets.map((t) => ({
                  value: t,
                  label: app.projects.find((p) => p.slug === t)?.name ?? t,
                })),
              ]}
              value={memoryChoice}
              onchange={(v) => (memoryChoice = v)}
            />
            <button class="memory-confirm" onclick={confirmMemoryBind}>{copy.accept}</button>
          {/if}
        </div>
      {/if}

      <div class="project-folders">
        <span class="field-label">{copy.projectFolders}</span>
        <p class="project-hint">{copy.projectFoldersHint}</p>
        {#if linkedFolders.length > 0}
          <div class="knowledge-list">
            {#each linkedFolders as folder}
              <div class="knowledge-chip">
                <span>{linkedFolderLabel(folder)}</span>
              </div>
            {/each}
          </div>
        {:else}
          <div class="empty-knowledge">{copy.projectFoldersEmpty}</div>
        {/if}
      </div>

      <div class="project-knowledge">
        <span class="field-label">{copy.projectKnowledge}</span>
        <p class="project-hint">{copy.projectKnowledgeHint}</p>
        {#if knowledgeFiles.length > 0}
          <div class="knowledge-list">
            {#each knowledgeFiles as file}
              <div class="knowledge-chip">
                <span>{file}</span>
                <button type="button" onclick={() => removeProjectKnowledge(file)} title={copy.remove}>×</button>
              </div>
            {/each}
          </div>
        {:else}
          <div class="empty-knowledge">{copy.noFilesYet}</div>
        {/if}
        <div class="knowledge-upload">
          <label class="upload-btn" class:disabled={knowledgeBusy}>
            <svg viewBox="0 0 16 16" fill="currentColor"><path d="M.5 9.9a.5.5 0 0 1 .5.5v2.5a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-2.5a.5.5 0 0 1 1 0v2.5a2 2 0 0 1-2 2H2a2 2 0 0 1-2-2v-2.5a.5.5 0 0 1 .5-.5z"/><path d="M7.646 1.146a.5.5 0 0 1 .708 0l3 3a.5.5 0 0 1-.708.708L8.5 2.707V11.5a.5.5 0 0 1-1 0V2.707L5.354 4.854a.5.5 0 1 1-.708-.708l3-3z"/></svg>
            {copy.uploadFiles}
            <input type="file" multiple accept=".md,.txt,.pdf,.docx,.xlsx,.xls,.ods,.csv,.png,.jpg,.jpeg,.webp,.gif" hidden onchange={handleKnowledgeUpload} />
          </label>
        </div>
        {#if knowledgeError}<div class="form-error">{knowledgeError}</div>{/if}
      </div>

      <div class="project-delete-zone">
        <p class="delete-warning">{copy.deleteProjectWarning}</p>
        <input
          type="text"
          bind:value={deleteConfirmName}
          placeholder={project?.name ?? slug}
        />
        <button
          class="delete-project-btn"
          disabled={deleteConfirmName.trim() !== (project?.name ?? slug)}
          onclick={confirmDeleteProject}
        >
          {copy.deleteProjectButton}
        </button>
      </div>
    </div>
  {:else if agentList.length === 0 && selectedTab.kind !== 'draft'}
    <div class="panel-empty-state">
      <div class="empty-icon"><Icon name="bot" size={32} /></div>
      <p class="empty-title">{copy.noAgentConfigured}</p>
      <p class="empty-hint">{copy.noAgentConfiguredHint}</p>
      <button class="create-agent-btn" onclick={createNewDraft}>
        + {copy.createAgent}
      </button>
    </div>
  {:else}
    <div class="agent-builder">
      <div class="builder-tabs">
        <button type="button" class="tab-btn" class:active={builderSubTab === 'create'} onclick={() => builderSubTab = 'create'}>{copy.create}</button>
        <button type="button" class="tab-btn" class:active={builderSubTab === 'configure'} onclick={() => builderSubTab = 'configure'}>{copy.configureTab}</button>
        <button type="button" class="tab-btn" class:active={builderSubTab === 'preview'} onclick={() => builderSubTab = 'preview'}>{copy.testAgent}</button>
      </div>

      <div class="builder-create" class:hidden-mobile={builderSubTab !== 'create'} class:hidden-desktop={builderSubTab !== 'create' && builderSubTab !== 'preview'}>
        <div class="left-pane-header">
          <button type="button" class="left-tab-btn" class:active={builderSubTab === 'create'} onclick={() => builderSubTab = 'create'}>{copy.create}</button>
          <button type="button" class="left-tab-btn" class:active={builderSubTab === 'configure'} onclick={() => builderSubTab = 'configure'}>{copy.configureTab}</button>
        </div>
        <div class="creator-chat">
          <div class="chat-header">
            <h3>{copy.createAgent}</h3>
            <span class="chat-subtitle">{copy.agentBuilderSubtitle}</span>
          </div>
          <ChatPane controller={designerController} showAttachments={false} onapprove={approveTool} onreject={rejectTool}>
            <!-- The fixed greeting ("el saludo sin turno"): text, not a turn.
                 It goes away with the first message the person sends. -->
            <div slot="header">
              {#if ws.builderMessages.length === 0}
                <div class="chat-empty designer-greeting">
                  <p class="designer-greeting-text">
                    {project?.hasAgent ? copy.agentEditHello : copy.agentCreateHello}
                  </p>
                  <div class="designer-openers">
                    {#each designerOpeners(copy) as opener (opener)}
                      <button type="button" class="designer-opener" onclick={() => sendDesignerOpener(opener)}>{opener}</button>
                    {/each}
                  </div>
                </div>
              {/if}
            </div>
          </ChatPane>
        </div>
      </div>

      <div class="builder-form" class:hidden-mobile={builderSubTab !== 'configure'} class:hidden-desktop={builderSubTab !== 'configure'}>
        <div class="left-pane-header">
          <button type="button" class="left-tab-btn" class:active={builderSubTab === 'create'} onclick={() => builderSubTab = 'create'}>{copy.create}</button>
          <button type="button" class="left-tab-btn" class:active={builderSubTab === 'configure'} onclick={() => builderSubTab = 'configure'}>{copy.configureTab}</button>
        </div>
        <div class="form-header">
          <h3>{copy.configureTab}</h3>
          <div class="form-actions">
            {#if selectedTab.kind === 'agent'}
              <button type="button" class="ghost-btn" onclick={toggleVersions}>
                {showVersions ? copy.cancel : copy.agentSeeChanges}
              </button>
            {/if}
            {#if dirty}
              <button class="save-btn" onclick={saveAgent} disabled={saving}>{saving ? copy.saving : copy.save}</button>
            {/if}
          </div>
        </div>

        <!-- The versions of this agent: what each save left behind, what it
             changed, and the way back (DA4, task 5). -->
        {#if showVersions && selectedTab.kind === 'agent'}
          <div class="versions">
            <div class="versions-title">{copy.agentVersions}</div>
            {#if versionsLoading}
              <div class="tools-hint">{copy.loading}</div>
            {:else if versionsError}
              <div class="form-error">{versionsError}</div>
            {:else if versions.length === 0}
              <div class="tools-hint">{copy.agentVersionsEmpty}</div>
            {:else}
              <div class="versions-list">
                {#each versions as version (version.id)}
                  <div class="version-row">
                    <span class="version-date">{formatVersionDate(version.saved_at, app.locale)}</span>
                    <button type="button" class="link-btn" onclick={() => showVersionDiff(version.id)}>{copy.agentSeeChanges}</button>
                    <button type="button" class="link-btn" onclick={() => restoreVersion(version)}>{copy.agentRestore}</button>
                  </div>
                {/each}
              </div>
              {#if versionDiff}
                {#if versionDiff.length === 0}
                  <div class="tools-hint">{copy.agentVersionDiffEmpty}</div>
                {:else}
                  <div class="version-diff">
                    {#each versionDiff as row (row.field)}
                      <div class="diff-row">
                        <span class="diff-field">{row.label}</span>
                        <span class="diff-before">{row.before}</span>
                        <span class="diff-arrow">→</span>
                        <span class="diff-after">{row.after}</span>
                      </div>
                    {/each}
                  </div>
                {/if}
              {/if}
            {/if}
          </div>
        {/if}

        {#if loading}
          <div class="loading">{copy.loading}</div>
        {:else}
          <div class="form-body">
            {#if error}<div class="form-error">{error}</div>{/if}

            <label class="field-label">{copy.name}
              <input type="text" bind:value={form.name} oninput={markDirty} placeholder={copy.agentNamePlaceholder} />
            </label>
            <label class="field-label">{copy.description}
              <input type="text" bind:value={form.description} oninput={markDirty} placeholder={copy.agentDescriptionPlaceholder} />
            </label>
            <label class="field-label">{copy.instructions}
              <textarea rows="6" bind:value={form.system_prompt} oninput={markDirty} placeholder={copy.agentInstructionsPlaceholder}></textarea>
              <!-- What the instructions cost, in every message of this agent
                   (DA4, task 4). Characters ÷ 4, the server's own estimate; the
                   point is the order of magnitude, not the digit. -->
              <span class="field-hint">
                {copy.agentInstructionsWeight.replace('{tokens}', String(instructionTokenEstimate(form.system_prompt)))}
              </span>
            </label>

            <div class="field-label">
              {copy.conversationStarters}
              <div class="starters-list">
                {#each form.conversation_starters as starter, i}
                  <div class="starter-chip">
                    <span>{starter}</span>
                    <button onclick={() => removeConversationStarter(i)} title={copy.remove}>×</button>
                  </div>
                {/each}
              </div>
              <div class="starter-add">
                <input type="text" bind:value={newStarter} placeholder={copy.newStarterPlaceholder} onkeydown={(e) => { if (e.key === 'Enter') addConversationStarter(); }} />
                <button onclick={addConversationStarter}>+</button>
              </div>
            </div>

            <div class="field-label">
              {copy.tools}
              {#if toolFamiliesError}
                <div class="form-error">{copy.agentToolsLoadError}</div>
              {:else}
                <div class="families-list">
                  {#each toolFamilies as family (family.key)}
                    {@const state = familyBlockState(family, form.tools_blocked)}
                    <button
                      type="button"
                      class="family-toggle"
                      class:on={state === 'on'}
                      class:mixed={state === 'mixed'}
                      aria-pressed={state !== 'off'}
                      onclick={() => toggleFamily(family)}
                    >
                      <span class="family-switch" aria-hidden="true"></span>
                      <span class="family-name">{familyLabel(family, app.locale)}</span>
                      {#if family.paid}<span class="family-tag">{copy.agentFamilyPaid}</span>{/if}
                      {#if state === 'mixed'}<span class="family-tag">{copy.agentToolsMixed}</span>{/if}
                    </button>
                  {/each}
                </div>
              {/if}
              <div class="tools-hint">{copy.agentToolsHint}</div>
              {#if strayBlocks.length > 0}
                <div class="tools-hint">
                  {copy.agentUnknownBlocks.replace('{tools}', strayBlocks.join(', '))}
                  <button type="button" class="link-btn" onclick={dropStrayBlocks}>{copy.agentUnknownBlocksDrop}</button>
                </div>
              {/if}
            </div>

            <div class="field-label">{copy.recommendedModel}
              <!-- The models the server actually serves, by family of provider.
                   A free-text field was how an agent ended up recommending
                   «gemma2» for a year (P6, P11); what is written here is what
                   the pill goes to when the chat is opened with this agent. -->
              <Dropdown
                options={modelOptions}
                value={form.recommended_model ?? ''}
                onchange={(value) => { form.recommended_model = value || null; markDirty(); }}
                placeholder={copy.agentModelAny}
              />
              <div class="tools-hint">{copy.agentModelHint}</div>
            </div>

            <!-- P13: permissions, temperature and thinking DO apply and used to
                 travel hidden inside the file. P12: the step ceiling was saved
                 and ran nothing until DA3. All four are here, folded, because
                 they are the settings a person touches once. -->
            <details class="advanced-section">
              <summary>{copy.agentAdvanced}</summary>
              <div class="advanced-body">
                <div class="tools-hint">{copy.agentAdvancedHint}</div>

                <label class="field-label">{copy.maxSteps}
                  <input
                    type="number"
                    min="1"
                    max="200"
                    value={form.max_iterations ?? ''}
                    oninput={(e) => {
                      const raw = (e.currentTarget as HTMLInputElement).value.trim();
                      const parsed = Number.parseInt(raw, 10);
                      form.max_iterations = Number.isFinite(parsed) && parsed > 0 ? parsed : null;
                      markDirty();
                    }}
                    placeholder={copy.maxStepsPlaceholder}
                  />
                </label>

                <div class="field-label">{copy.agentPermissions}
                  <Dropdown
                    options={permissionOptions}
                    value={form.permission_mode}
                    onchange={(value) => { form.permission_mode = value; markDirty(); }}
                  />
                </div>

                <label class="field-label">{copy.agentTemperature}
                  <input
                    type="number"
                    min="0"
                    max="2"
                    step="0.05"
                    value={form.generation.temperature ?? ''}
                    oninput={(e) => {
                      const raw = (e.currentTarget as HTMLInputElement).value.trim();
                      const parsed = Number.parseFloat(raw);
                      form.generation.temperature = Number.isFinite(parsed) ? parsed : null;
                      markDirty();
                    }}
                    placeholder={copy.agentTemperatureAny}
                  />
                </label>

                <div class="field-label">{copy.agentThinking}
                  <Dropdown
                    options={thinkingOptions}
                    value={thinkingChoice(form.generation.enable_thinking)}
                    onchange={(value) => {
                      form.generation.enable_thinking = thinkingFromChoice(value);
                      markDirty();
                    }}
                  />
                </div>
              </div>
            </details>
          </div>
        {/if}
      </div>

      <div class="builder-chat" class:hidden-mobile={builderSubTab !== 'preview'}>
        <div class="chat-header">
          <h3>{copy.probeTrialTitle}</h3>
          <span class="preview-badge">{copy.probeTrialHint}</span>
        </div>
        <ChatPane controller={previewController} showAttachments={false}>
          <div slot="header">
            {#if testMessages.length === 0}
              <div class="chat-empty">{copy.probeTrialEmpty}</div>
            {/if}
          </div>
        </ChatPane>
        {#if testGenerating}
          <div class="probe-meta">{copy.probeTrialRunning}</div>
        {:else if testReport}
          <!-- What the trial used and cost: a real turn spends tokens, and the
               person has to see what it touched (DA3). -->
          <div class="probe-meta">
            {probeMetaLine(testReport, copy, (value) => value.toLocaleString(app.locale === 'en' ? 'en-US' : 'es-ES'))}
          </div>
        {/if}
      </div>
    </div>
  {/if}
</div>

<style>
  /* The modal body lays this out as a flex ROW item. Without flex:1 +
     min-width:0 it cannot shrink below the sum of both panes' unbreakable
     lines (input hints, code), so it grew past the modal: the preview was cut
     on the right and the modal scrolled sideways. */
  .agent-project-panel {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-width: 0;
    height: 100%;
    min-height: 400px;
  }
  .panel-empty-state {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 10px;
    padding: 40px 24px;
    text-align: center;
  }
  .empty-icon { font-size: 32px; opacity: 0.6; }
  .empty-title { font-size: 15px; font-weight: 600; color: var(--text); margin: 0; }
  .empty-hint { font-size: 13px; color: var(--text-3); max-width: 360px; margin: 0; line-height: 1.5; }
  .create-agent-btn {
    margin-top: 10px;
    padding: 9px 20px;
    border-radius: var(--r-sm);
    background: var(--accent);
    color: #fff;
    border: none;
    font-size: 13px;
    font-weight: 600;
    cursor: pointer;
    font-family: inherit;
  }
  .create-agent-btn:hover { filter: brightness(1.1); }

  .project-memory-row {
    display: flex; align-items: center; justify-content: space-between;
    padding: 12px 20px; border-bottom: 1px solid var(--border);
    font-size: 12.5px; font-weight: 600; color: var(--text-2);
  }
  .memory-btn {
    padding: 4px 12px; border-radius: var(--r-sm);
    border: 1px solid var(--border); background: var(--surface-2);
    color: var(--text); font-size: 12px; cursor: pointer; font-family: inherit;
  }
  .memory-picker {
    padding: 12px 20px; border-bottom: 1px solid var(--border);
    display: flex; flex-direction: column; gap: 8px; font-size: 13px;
  }
  .memory-confirm {
    align-self: flex-start; padding: 6px 14px; border-radius: var(--r-sm);
    background: var(--accent); color: #fff; border: none;
    font-size: 12.5px; font-weight: 500; cursor: pointer; font-family: inherit;
  }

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
  .form-actions { display: flex; align-items: center; gap: 8px; }
  .ghost-btn {
    padding: 6px 10px; border-radius: var(--r-sm);
    border: 1px solid var(--border); background: none;
    color: var(--text-2); font-size: 12px; cursor: pointer; font-family: inherit;
  }
  .ghost-btn:hover { border-color: var(--accent); color: var(--accent); }

  /* Versions (DA4): the list and the field-by-field diff of one of them. */
  .versions {
    padding: 10px 20px; border-bottom: 1px solid var(--border);
    background: var(--surface-2); font-size: 12px; flex-shrink: 0;
    max-height: 40%; overflow-y: auto;
  }
  .versions-title { font-size: 12px; font-weight: 600; color: var(--text-2); margin-bottom: 6px; }
  .versions-list { display: flex; flex-direction: column; gap: 2px; }
  .version-row {
    display: flex; align-items: center; gap: 10px;
    padding: 3px 0; border-bottom: 1px dashed var(--border);
  }
  .version-date { flex: 1; color: var(--text-2); font-variant-numeric: tabular-nums; }
  .link-btn {
    background: none; border: none; padding: 0;
    color: var(--accent); font-size: 12px; font-family: inherit;
    cursor: pointer; text-decoration: underline;
  }
  .link-btn:hover { color: var(--text); }
  .version-diff { margin-top: 8px; display: flex; flex-direction: column; gap: 4px; }
  .diff-row {
    display: grid; grid-template-columns: 110px 1fr auto 1fr;
    gap: 6px; align-items: baseline;
  }
  .diff-field { font-weight: 600; color: var(--text-2); }
  .diff-before { color: var(--text-3); text-decoration: line-through; overflow-wrap: anywhere; }
  .diff-arrow { color: var(--text-3); }
  .diff-after { color: var(--text); overflow-wrap: anywhere; }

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

  /* Tools: one switch per family, as the server names them (DA4). */
  .families-list { display: flex; flex-direction: column; gap: 4px; margin-top: 2px; }
  .family-toggle {
    display: flex; align-items: center; gap: 8px; width: 100%;
    padding: 5px 8px; border-radius: var(--r-sm);
    border: 1px solid transparent; background: none;
    color: var(--text-3); font-size: 12px; cursor: pointer;
    font-family: inherit; text-align: left; transition: all 0.15s;
  }
  .family-toggle:hover { border-color: var(--border); }
  .family-toggle.on { color: var(--text); }
  .family-toggle.mixed { color: var(--text-2); }
  .family-switch {
    position: relative; flex: 0 0 24px; width: 24px; height: 13px;
    border-radius: 7px; background: var(--surface-3, var(--border));
    transition: background 0.15s;
  }
  .family-switch::after {
    content: ''; position: absolute; top: 2px; left: 2px;
    width: 9px; height: 9px; border-radius: 50%;
    background: var(--text-3); transition: transform 0.15s, background 0.15s;
  }
  .family-toggle.on .family-switch {
    background: color-mix(in srgb, var(--accent) 30%, transparent);
  }
  .family-toggle.on .family-switch::after {
    transform: translateX(11px); background: var(--accent);
  }
  .family-toggle.mixed .family-switch {
    background: color-mix(in srgb, var(--text-3) 25%, transparent);
  }
  .family-toggle.mixed .family-switch::after {
    transform: translateX(5px); background: var(--text-2);
  }
  .family-name { flex: 1; }
  .family-tag {
    padding: 1px 6px; border-radius: 4px; font-size: 10px;
    background: var(--surface-2); color: var(--text-3);
  }
  .link-btn {
    background: none; border: none; padding: 0 0 0 4px;
    color: var(--accent); font-size: inherit; font-family: inherit;
    cursor: pointer; text-decoration: underline;
  }
  .designer-opener {
    padding: 5px 10px; border-radius: var(--r-sm);
    border: 1px solid var(--border); background: var(--bg);
    color: var(--text-3); font-size: 11.5px; cursor: pointer;
    font-family: inherit; transition: all 0.15s;
  }
  .designer-opener:hover { border-color: var(--accent); color: var(--accent); }
  .tools-hint { font-size: 11px; color: var(--text-3); font-weight: 400; }
  /* The weight of the instructions, right under the field (DA4). */
  .field-hint { font-size: 11px; color: var(--text-3); font-weight: 400; }

  /* Advanced: the settings that do apply and used to be invisible (P13). */
  .advanced-section {
    border: 1px solid var(--border); border-radius: var(--r-sm);
    padding: 6px 10px; background: var(--surface-2);
  }
  .advanced-section summary {
    cursor: pointer; font-size: 12px; font-weight: 600;
    color: var(--text-2); list-style: none;
  }
  .advanced-section summary::-webkit-details-marker { display: none; }
  .advanced-section summary::before { content: '▸ '; }
  .advanced-section[open] summary::before { content: '▾ '; }
  .advanced-body { display: flex; flex-direction: column; gap: 10px; padding-top: 10px; }

  /* Knowledge */
  .knowledge-list { display: flex; flex-wrap: wrap; gap: 6px; }
  .knowledge-chip {
    display: inline-flex; align-items: center; gap: 6px;
    padding: 4px 8px; background: var(--surface-2); border-radius: var(--r-sm);
    font-size: 12px; color: var(--text-2);
  }
  .knowledge-chip button {
    background: none; border: none; color: var(--text-3); cursor: pointer;
    font-size: 14px; line-height: 1; padding: 0;
  }
  .knowledge-chip button:hover { color: var(--red); }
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
    overflow: hidden;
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
    /* The hint is a sentence now, not a two-word badge: it explains that a
       trial is real except for what leaves Blazer. */
    max-width: 34rem; white-space: normal; line-height: 1.35;
  }

  /* What the trial used, on which model and what it cost. */
  .probe-meta {
    padding: 6px 12px; font-size: 11px;
    color: var(--text-3); border-top: 1px solid var(--border);
  }

  .chat-messages {
    flex: 1; overflow-y: auto; padding: 16px 20px;
    display: flex; flex-direction: column; gap: 12px;
  }
  .chat-empty {
    flex: 1; display: flex; align-items: center; justify-content: center;
    color: var(--text-3); font-size: 13px; text-align: center; padding: 40px;
  }
  /* The designer's fixed greeting, with the examples under it: the same empty
     box as the preview pane, laid out as a column. */
  .designer-greeting { flex-direction: column; gap: 14px; }
  .designer-greeting-text {
    margin: 0; max-width: 340px; font-size: 14px;
    color: var(--text-2); line-height: 1.5;
  }
  .designer-openers { display: flex; flex-wrap: wrap; gap: 6px; justify-content: center; }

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
  .msg-content :global(code) {
    background: color-mix(in srgb, var(--accent) 10%, transparent); color: var(--accent);
    padding: 2px 5px; border-radius: 4px; font-family: var(--font-mono); font-size: 0.88em;
  }
  .msg-content :global(pre) {
    background: var(--bg); border: 1px solid var(--border);
    border-radius: 0 0 var(--r-sm) var(--r-sm);
    padding: 12px; font-family: var(--font-mono); font-size: 12.5px;
    overflow-x: auto; line-height: 1.5;
  }
  .msg-content :global(pre code) {
    background: transparent; color: var(--text-2); padding: 0; border-radius: 0;
  }
  .msg-content :global(.pre-lang) {
    background: var(--surface); border: 1px solid var(--border); border-bottom: none;
    border-radius: var(--r-sm) var(--r-sm) 0 0;
    padding: 4px 8px 4px 12px; font-size: 11px; font-family: var(--font-mono); color: var(--text-3);
    text-transform: uppercase; font-weight: 600; letter-spacing: 0.05em;
    margin-top: 10px; width: 100%;
    display: flex; align-items: center; justify-content: space-between; gap: 8px;
  }
  .msg-content :global(.code-copy) {
    display: inline-flex; align-items: center; gap: 5px;
    background: transparent; border: 1px solid var(--border); border-radius: 6px;
    padding: 2px 8px; cursor: pointer; color: var(--text-3);
    font-family: var(--font-mono); font-size: 10px; font-weight: 600;
    text-transform: none; letter-spacing: 0; line-height: 1.4;
  }
  .msg-content :global(.code-copy:hover) {
    color: var(--text); border-color: var(--accent); background: color-mix(in srgb, var(--accent) 8%, transparent);
  }
  .msg-content :global(.code-copy svg) { flex-shrink: 0; }
  .msg-content :global(ul), .msg-content :global(ol) { padding-left: 24px; margin: 4px 0; }
  .msg-content :global(li) { margin-bottom: 3px; line-height: 1.55; }
  .msg-content :global(blockquote) {
    border-left: 3px solid color-mix(in srgb, var(--accent) 40%, transparent);
    padding-left: 12px; margin: 6px 0; color: var(--text-3); font-style: italic;
  }
  .msg-content :global(h1), .msg-content :global(h2), .msg-content :global(h3) {
    margin: 10px 0 5px; color: var(--text); font-weight: 600;
  }
  .msg-content :global(h1) { font-size: 1.25em; }
  .msg-content :global(h2) { font-size: 1.15em; }
  .msg-content :global(h3) { font-size: 1.05em; }
  .msg-content :global(.table-wrap) {
    overflow-x: auto; margin: 8px 0; border-radius: var(--r-sm); border: 1px solid var(--border);
  }
  .msg-content :global(table) { width: 100%; border-collapse: collapse; font-size: 13px; }
  .msg-content :global(th), .msg-content :global(td) {
    padding: 8px 12px; border: 1px solid var(--border); text-align: left;
  }
  .msg-content :global(th) { background: var(--surface); font-weight: 600; color: var(--text-2); }
  .msg-content :global(a) { color: var(--accent); text-decoration: none; }
  .msg-content :global(a:hover) { text-decoration: underline; }
  .chat-msg.user .msg-content :global(code) { background: rgba(255, 255, 255, 0.18); color: #fff; }
  .chat-msg.user .msg-content :global(a) { color: #fff; }
  .thinking-content :global(strong) { font-style: normal; }
  .thinking-content :global(code) { font-style: normal; }
  .typing { color: var(--text-3); font-style: italic; }

  .chat-input-wrap {
    display: flex; gap: 8px; padding: 12px 20px;
    border-top: 1px solid var(--border); flex-shrink: 0;
    align-items: flex-end;
  }
  .chat-input-wrap textarea {
    flex: 1; padding: 9px 14px; border-radius: var(--r-sm);
    border: 1px solid var(--border); background: var(--bg);
    color: var(--text); font-size: 13px; font-family: inherit;
    line-height: 1.4; resize: none; box-sizing: border-box;
    field-sizing: content;
    min-height: 38px; max-height: 84px;
    overflow-y: auto; overflow-x: hidden;
    white-space: pre-wrap; word-break: break-word;
  }
  .chat-input-wrap textarea:focus { outline: none; border-color: var(--accent); }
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
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    color: var(--accent);
  }

  /* Creator Chat Styles */
  .builder-create {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    border-right: 1px solid var(--border);
    background: var(--bg);
  }
  .creator-chat {
    flex: 1;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .chat-subtitle {
    font-size: 11px;
    color: var(--text-3);
    font-weight: 400;
    margin-top: 2px;
  }
  .thinking-box {
    margin-bottom: 8px;
    padding: 8px 12px;
    border-radius: 8px;
    background: color-mix(in srgb, var(--accent) 4%, transparent);
    border-left: 2px solid color-mix(in srgb, var(--accent) 40%, transparent);
    max-width: 85%;
    align-self: flex-start;
  }
  .thinking-header {
    font-size: 10.5px;
    font-weight: 600;
    color: var(--accent);
    margin-bottom: 4px;
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .thinking-content {
    font-size: 12px;
    color: var(--text-2);
    font-style: italic;
    line-height: 1.4;
    white-space: normal;
  }
  .tool-calls-box {
    margin-bottom: 8px;
    display: flex;
    flex-direction: column;
    gap: 4px;
    align-self: flex-start;
  }
  .tool-call-status {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 11.5px;
    color: var(--text-3);
    background: var(--surface-2);
    padding: 4px 8px;
    border-radius: 6px;
    border: 1px solid var(--border);
    max-width: max-content;
  }
  .tool-call-status.running {
    border-color: var(--accent-soft);
    color: var(--accent);
  }
  .tool-call-status.done {
    border-color: rgba(34, 197, 94, 0.2);
    color: rgb(34, 197, 94);
  }
  .tool-icon {
    font-size: 12px;
  }
  .msg-content.error {
    background: rgba(239, 68, 68, 0.1) !important;
    border: 1px solid rgba(239, 68, 68, 0.2);
    color: rgb(239, 68, 68) !important;
  }

  @media (min-width: 901px) {
    .left-pane-header {
      display: flex;
      border-bottom: 1px solid var(--border);
      padding: 10px 20px;
      gap: 12px;
      background: var(--surface);
      flex-shrink: 0;
      align-items: center;
    }
    .left-tab-btn {
      padding: 6px 12px;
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
    .left-tab-btn.active {
      background: color-mix(in srgb, var(--accent) 12%, transparent);
      color: var(--accent);
    }

    /* On desktop, right preview pane is always visible */
    .builder-chat {
      display: flex !important;
    }

    /* Desktop visibility based on class settings */
    .builder-create.hidden-desktop,
    .builder-form.hidden-desktop {
      display: none !important;
    }
  }

  @media (max-width: 900px) {
    .agent-builder {
      flex-direction: column;
    }
    .builder-tabs {
      display: flex;
    }

    .left-pane-header {
      display: none !important;
    }

    .builder-create.hidden-mobile,
    .builder-form.hidden-mobile,
    .builder-chat.hidden-mobile {
      display: none !important;
    }

    .builder-create, .builder-form, .builder-chat {
      flex: 1;
      width: 100%;
      height: 100%;
      border-right: none;
    }
  }

  .agent-list { display: flex; flex-direction: column; height: 100%; overflow-y: auto; }
  .agent-list-header {
    display: flex; align-items: center; justify-content: space-between;
    padding: 16px 20px; border-bottom: 1px solid var(--border);
  }
  .agent-list-header h3 { font-size: 15px; font-weight: 600; color: var(--text); margin: 0; }
  .agent-list-row {
    display: flex; flex-direction: column; gap: 3px; text-align: left;
    padding: 14px 20px; border: none; border-bottom: 1px solid var(--border);
    background: transparent; cursor: pointer; font-family: inherit;
  }
  .agent-list-row:hover { background: var(--surface-2); }
  .agent-row-name { font-size: 13.5px; font-weight: 600; color: var(--text); }
  .agent-row-desc { font-size: 12px; color: var(--text-3); }

  /* Tab strip */
  .agent-tab-strip {
    display: flex;
    gap: 8px;
    padding: 12px 20px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
    overflow-x: auto;
    white-space: nowrap;
  }
  .strip-tab {
    padding: 6px 12px;
    border: 1px solid var(--border);
    border-radius: var(--r-sm, 6px);
    background: var(--surface-2);
    color: var(--text-2);
    font-size: 13px;
    cursor: pointer;
    font-weight: 500;
    transition: all 0.15s ease;
  }
  .strip-tab:hover {
    background: var(--surface-3);
    color: var(--text);
    border-color: var(--border-2);
  }
  .strip-tab.active {
    background: var(--accent);
    color: white;
    border-color: var(--accent);
  }
  .strip-tab-new {
    border-style: dashed;
  }

  /* A draft tab: a label button + a discard "×", styled as one pill so it
     matches the other strip tabs while carrying its own close affordance. */
  .strip-tab-draft {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    padding: 0 4px 0 0;
    border-style: dashed;
  }
  .strip-tab-draft .draft-label {
    padding: 6px 4px 6px 12px;
    background: none;
    border: none;
    color: inherit;
    font-size: 13px;
    font-weight: 500;
    cursor: pointer;
    max-width: 160px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .strip-tab-draft .draft-x {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 18px;
    height: 18px;
    border: none;
    border-radius: 4px;
    background: none;
    color: inherit;
    font-size: 15px;
    line-height: 1;
    cursor: pointer;
    opacity: 0.6;
  }
  .strip-tab-draft .draft-x:hover {
    opacity: 1;
    background: rgba(255, 255, 255, 0.15);
  }
  .strip-tab-draft.active {
    background: var(--accent);
    color: white;
    border-color: var(--accent);
  }

  /* Agent tabs get a delete (×), same shape as the draft discard button. */
  .strip-tab-agent {
    display: inline-flex;
    align-items: center;
    padding: 0 4px 0 0;
  }
  .strip-tab-agent .agent-label {
    padding: 6px 4px 6px 12px;
    background: none;
    border: none;
    color: inherit;
    font-size: 13px;
    font-weight: 500;
    cursor: pointer;
    max-width: 180px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .strip-tab-agent .agent-x {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 18px;
    height: 18px;
    border: none;
    border-radius: 4px;
    background: none;
    color: inherit;
    font-size: 15px;
    line-height: 1;
    cursor: pointer;
    opacity: 0.45;
  }
  .strip-tab-agent .agent-x:hover {
    opacity: 1;
    background: rgba(255, 80, 80, 0.25);
  }
  .strip-tab-agent.active {
    background: var(--accent);
    color: white;
    border-color: var(--accent);
  }

  /* Project settings tab */
  .project-settings-tab {
    padding: 20px;
    display: flex;
    flex-direction: column;
    gap: 24px;
    height: 100%;
    overflow-y: auto;
  }

  /* The project's own name and description (DA5) */
  .project-identity {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .project-identity input,
  .project-identity textarea {
    padding: 8px 12px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: 6px;
    color: var(--text);
    font-size: 13px;
    font-family: inherit;
    resize: vertical;
  }
  .project-save-btn {
    align-self: flex-start;
    padding: 8px 16px;
    background: var(--accent);
    color: #14121f;
    border: none;
    border-radius: 6px;
    font-size: 13px;
    font-weight: 500;
    cursor: pointer;
  }
  .project-save-btn:disabled { opacity: 0.5; cursor: not-allowed; }
  .project-hint {
    margin: 0;
    font-size: 12px;
    color: var(--text-3);
    font-weight: 400;
  }
  .form-ok {
    padding: 8px 12px; background: rgba(74,222,128,0.08); border: 1px solid rgba(74,222,128,0.25);
    border-radius: var(--r-sm); color: var(--green); font-size: 12px;
  }
  .project-knowledge {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .upload-btn.disabled { opacity: 0.5; pointer-events: none; }

  /* Project deletion zone */
  .project-delete-zone {
    margin-top: auto;
    padding: 16px;
    background: rgba(239, 68, 68, 0.05);
    border: 1px dashed rgba(239, 68, 68, 0.3);
    border-radius: 8px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .delete-warning {
    font-size: 13px;
    color: var(--text-2);
    line-height: 1.5;
    margin: 0;
  }
  .project-delete-zone input {
    padding: 8px 12px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: 6px;
    color: var(--text);
    font-size: 13px;
  }
  .delete-project-btn {
    padding: 8px 16px;
    background: var(--red);
    color: white;
    border: none;
    border-radius: 6px;
    font-size: 13px;
    font-weight: 500;
    cursor: pointer;
    align-self: flex-start;
    transition: opacity 0.15s;
  }
  .delete-project-btn:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
</style>
