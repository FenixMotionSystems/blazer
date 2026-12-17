<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { modelsOfKind } from '$lib/modelCatalog';
  import { cardName } from '$lib/settings/modelCards';
  import { roleProviders, roleSelectValue } from '$lib/researchRoles';
  import { uniqueStrings } from '$lib/unique';
  import { app } from '$lib/stores/app.svelte';
  import {
    conn,
    fetchResearchSettings,
    updateResearchSettings,
    updateBackendRoutes,
    type ResearchSettingsPayload,
  } from '$lib/stores/connection.svelte';
  import { selectableProviders } from '$lib/providerEnabled';

  const copy = $derived(copyFor(app.locale));

  let loaded = $state(false);
  let busy = $state(false);
  let msg = $state('');
  let msgKind = $state<'idle' | 'ok' | 'error'>('idle');

  let research = $state<ResearchSettingsPayload['research']>({
    searcher_model: 'session',
    curator_model: 'session',
    reviewer_model: 'session',
    reviewer_enabled: true,
    max_tool_calls: 40,
    max_searches_per_topic: 5,
    snapshot_context_pct: 85,
    retention_hours: 24,
  });
  let toolsWeb = $state<ResearchSettingsPayload['toolsWeb']>({
    search_filter_enabled: false,
    filter_min_results: 8,
    filter_keep: 8,
    fetch_mode: 'context',
  });

  // web_filter workload (Zone A): dedicated route → active provider.
  let webFilterProviderDraft = $state('');
  let webFilterModelDraft = $state('');

  const SESSION_SPEC = 'session';

  // Only chat providers can be a research role, and the default must select
  // the "Sesión (por defecto)" option instead of a value no option carries.
  // A provider that is switched off is not offered either (lote 163): its route
  // already fell back, so no role can point at it.
  const providers = $derived(
    roleProviders(selectableProviders(conn.backend?.providers), conn.backend?.activeProviderId)
  );

  /** The models a role may name: one row per model, because the picker draws
   *  each one with its id as the key and `providers.json` is hand-editable.
   *  A research role holds a conversation, so only chat models are offered: an
   *  embedding, a TTS or an ear cannot be the searcher. */
  function modelsFor(providerId: string): string[] {
    const provider = providers.find((p) => p.id === providerId);
    if (!provider) return [];
    return modelsOfKind(provider, uniqueStrings(provider.models), 'chat');
  }

  // A role spec is either "session", a bare provider id, or "provider/model".
  function specParts(spec: string): { provider: string; model: string } {
    if (!spec || spec === SESSION_SPEC) return { provider: '', model: '' };
    const [provider, model] = spec.split('/');
    return { provider, model: model ?? '' };
  }

  function joinSpec(provider: string, model: string): string {
    if (!provider) return SESSION_SPEC;
    return model ? `${provider}/${model}` : provider;
  }

  function roleProvider(spec: string): string {
    return specParts(spec).provider;
  }
  function roleModel(spec: string): string {
    return specParts(spec).model;
  }
  function setRoleProvider(field: 'searcher_model' | 'curator_model' | 'reviewer_model', providerId: string) {
    const spec = joinSpec(providerId, roleModel(research[field]));
    research = { ...research, [field]: spec };
  }
  function setRoleModel(field: 'searcher_model' | 'curator_model' | 'reviewer_model', model: string) {
    const spec = joinSpec(roleProvider(research[field]), model);
    research = { ...research, [field]: spec };
  }

  $effect(() => {
    if (!loaded) {
      loaded = true;
      void fetchResearchSettings().then((data) => {
        if (data) {
          research = { ...research, ...data.research };
          toolsWeb = { ...toolsWeb, ...data.toolsWeb };
        }
      });
    }
  });

  $effect(() => {
    const configured = conn.backend?.configuredWebFilterProviderId;
    webFilterProviderDraft = configured ?? '';
    webFilterModelDraft = conn.backend?.configuredWebFilterModel ?? '';
  });

  async function save(): Promise<void> {
    busy = true;
    msg = '';
    msgKind = 'idle';
    try {
      const saved = await updateResearchSettings({ research, toolsWeb });
      if (saved) {
        research = { ...research, ...saved.research };
        toolsWeb = { ...toolsWeb, ...saved.toolsWeb };
      }
      msg = copy.settingsSaved;
      msgKind = 'ok';
    } catch (error) {
      msg = (error as Error).message;
      msgKind = 'error';
    } finally {
      busy = false;
    }
  }

  async function saveWebFilterRoute(): Promise<void> {
    busy = true;
    msg = '';
    msgKind = 'idle';
    try {
      // Empty string, not `undefined`: `undefined` is dropped from the JSON
      // body entirely, so the server reads "field not sent" as "leave it alone"
      // and the route could be set but never cleared. `''` is what
      // RoutingSection sends to mean "unset this". Same server contract.
      await updateBackendRoutes({
        webFilterProviderId: webFilterProviderDraft || '',
        webFilterModel: webFilterModelDraft || '',
      });
      msg = copy.settingsSaved;
      msgKind = 'ok';
    } catch (error) {
      msg = (error as Error).message;
      msgKind = 'error';
    } finally {
      busy = false;
    }
  }

  function num(value: string, fallback: number): number {
    const parsed = Number(value);
    return Number.isFinite(parsed) && parsed > 0 ? Math.round(parsed) : fallback;
  }
  const ROLES = $derived([
    { field: 'searcher_model' as const, label: copy.searcherRole, desc: copy.searcherRoleDesc },
    { field: 'curator_model' as const, label: copy.curatorRole, desc: copy.curatorRoleDesc },
    { field: 'reviewer_model' as const, label: copy.reviewerRole, desc: copy.reviewerRoleDesc },
  ]);
</script>

<section class="card">
  <div class="card-label">{copy.researchSettingsTitle}</div>
  <p class="hint-box" style="margin:0">{copy.researchSettingsHint}</p>

  <div class="field">
    <label class="flabel">{copy.researchRoles}</label>
    {#each ROLES as role (role.field)}
      <div class="role-row">
        <span class="role-name">{role.label}</span>
        <select
          value={roleSelectValue(research[role.field])}
          onchange={(e) => setRoleProvider(role.field, (e.target as HTMLSelectElement).value)}
        >
          <option value={SESSION_SPEC}>{copy.sessionModelOption}</option>
          {#each providers as provider (provider.id)}
            <option value={provider.id}>{provider.label || provider.id}</option>
          {/each}
        </select>
        {#if roleProvider(research[role.field])}
          <select
            value={roleModel(research[role.field])}
            onchange={(e) => setRoleModel(role.field, (e.target as HTMLSelectElement).value)}
          >
            <option value="">{copy.providerDefaultModel}</option>
            {#each modelsFor(roleProvider(research[role.field])) as model (model)}
              <option value={model}>{cardName(providers, roleProvider(research[role.field]), model) ?? model}</option>
            {/each}
          </select>
        {/if}
        <span class="role-desc">{role.desc}</span>
      </div>
    {/each}
  </div>

  <div class="field">
    <label class="flabel">
      <input
        type="checkbox"
        bind:checked={research.reviewer_enabled}
      />
      {copy.reviewerEnabled}
    </label>
    <div class="hint-box" style="margin-top:4px">{copy.reviewerEnabledHint}</div>
  </div>

  <div class="field">
    <label class="flabel">{copy.researchBudgets}</label>
    <div class="num-grid">
      <label class="num-cell">
        <span>{copy.maxToolCalls}</span>
        <input type="number" min="1" value={research.max_tool_calls}
          onchange={(e) => research = { ...research, max_tool_calls: num((e.target as HTMLInputElement).value, research.max_tool_calls) }} />
      </label>
      <label class="num-cell">
        <span>{copy.maxSearchesPerTopic}</span>
        <input type="number" min="1" value={research.max_searches_per_topic}
          onchange={(e) => research = { ...research, max_searches_per_topic: num((e.target as HTMLInputElement).value, research.max_searches_per_topic) }} />
      </label>
      <label class="num-cell">
        <span>{copy.snapshotContextPct}</span>
        <input type="number" min="50" max="99" value={research.snapshot_context_pct}
          onchange={(e) => research = { ...research, snapshot_context_pct: num((e.target as HTMLInputElement).value, research.snapshot_context_pct) }} />
      </label>
      <label class="num-cell">
        <span>{copy.retentionHours}</span>
        <input type="number" min="1" value={research.retention_hours}
          onchange={(e) => research = { ...research, retention_hours: num((e.target as HTMLInputElement).value, research.retention_hours) }} />
      </label>
    </div>
  </div>

  <div class="field">
    <label class="flabel">{copy.webToolsZoneA}</label>
    <div class="hint-box" style="margin:0 0 8px">{copy.webToolsZoneAHint}</div>
    <div class="toggle-row">
      <label>
        <input type="checkbox" bind:checked={toolsWeb.search_filter_enabled} />
        {copy.searchFilterEnabled}
      </label>
    </div>
    <div class="num-grid">
      <label class="num-cell">
        <span>{copy.filterMinResults}</span>
        <input type="number" min="1" value={toolsWeb.filter_min_results}
          onchange={(e) => toolsWeb = { ...toolsWeb, filter_min_results: num((e.target as HTMLInputElement).value, toolsWeb.filter_min_results) }} />
      </label>
      <label class="num-cell">
        <span>{copy.filterKeep}</span>
        <input type="number" min="1" value={toolsWeb.filter_keep}
          onchange={(e) => toolsWeb = { ...toolsWeb, filter_keep: num((e.target as HTMLInputElement).value, toolsWeb.filter_keep) }} />
      </label>
    </div>
    <div class="toggle-row">
      <label>{copy.fetchMode}</label>
      <select value={toolsWeb.fetch_mode} onchange={(e) => toolsWeb = { ...toolsWeb, fetch_mode: (e.target as HTMLSelectElement).value }}>
        <option value="context">{copy.fetchModeContext}</option>
        <option value="auto">{copy.fetchModeAuto}</option>
        <option value="file">{copy.fetchModeFile}</option>
      </select>
    </div>
  </div>

  <div class="field">
    <label class="flabel">{copy.webFilterWorkload}</label>
    <div class="hint-box" style="margin:0 0 8px">{copy.webFilterWorkloadHint}</div>
    <div class="toggle-row">
      <select value={webFilterProviderDraft}
        onchange={(e) => { webFilterProviderDraft = (e.target as HTMLSelectElement).value; webFilterModelDraft = ''; }}>
        <option value="">{copy.activeProviderFallback}</option>
        {#each providers as provider (provider.id)}
          <option value={provider.id}>{provider.label || provider.id}</option>
        {/each}
      </select>
      {#if webFilterProviderDraft}
        <select value={webFilterModelDraft} onchange={(e) => (webFilterModelDraft = (e.target as HTMLSelectElement).value)}>
          <option value="">{copy.providerDefaultModel}</option>
          {#each modelsFor(webFilterProviderDraft) as model (model)}
            <option value={model}>{cardName(providers, webFilterProviderDraft, model) ?? model}</option>
          {/each}
        </select>
      {/if}
      <button class="preset-btn" disabled={busy} onclick={saveWebFilterRoute}>{copy.save}</button>
    </div>
  </div>

  <div class="save-row">
    <button class="preset-btn primary" disabled={busy} onclick={save}>{copy.saveSettings}</button>
    {#if msg}
      <span class="save-msg" class:error={msgKind === 'error'}>{msg}</span>
    {/if}
  </div>
</section>

<style>
.hint-box {
  font-size: 12px; color: var(--text-3); margin: 6px 0 12px; line-height: 1.5;
}
.role-row {
  display: flex; align-items: center; gap: 8px; flex-wrap: wrap;
  padding: 6px 0; border-top: 1px solid var(--border);
}
.role-row:first-of-type { border-top: none; }
.role-name { min-width: 110px; font-weight: 600; font-size: 13px; }
.role-desc { color: var(--text-3); font-size: 11.5px; }
select, input[type='number'] {
  background: var(--surface-2); border: 1px solid var(--border-2);
  border-radius: 8px; padding: 6px 9px; color: var(--text);
  font-size: 13px; font-family: inherit; min-width: 150px;
}
input[type='number'] { min-width: 90px; }
.num-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(140px, 1fr)); gap: 10px; }
.num-cell { display: flex; flex-direction: column; gap: 5px; font-size: 12px; color: var(--text-2); }
.toggle-row { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; margin-bottom: 10px; font-size: 13px; }
.toggle-row label { display: inline-flex; align-items: center; gap: 7px; }
.save-row { display: flex; align-items: center; gap: 12px; margin-top: 14px; }
.save-msg { font-size: 12px; color: var(--green); }
.save-msg.error { color: var(--red); }
.preset-btn.primary {
  background: color-mix(in srgb, var(--accent) 16%, transparent); border-color: color-mix(in srgb, var(--accent) 45%, transparent); color: var(--accent);
}

  .save-row { flex-wrap: wrap; }
  .save-row > * { min-width: 0; }
</style>
