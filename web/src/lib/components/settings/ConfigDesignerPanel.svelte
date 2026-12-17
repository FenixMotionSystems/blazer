<script lang="ts">
  /**
   * «Añádeme este modelo» (lote 40, fase 1): the two-column panel behind the
   * settings buttons.
   *
   * Left is a chat with the configuration designer; right is what it proposes:
   * the diff against the file as it is now, the problems the strict reader
   * found, the secret field and «Guardar». The panel decides nothing itself —
   * `$lib/configDesigner` reads the draft, the server writes the files — so a
   * reload of this component loses no state that matters.
   *
   * The key is the component's own secret: it goes from the password input to
   * the server, is never read back into the input, and never passes through the
   * chat. The model sees the notice the server leaves where the key was.
   */
  import { onMount } from 'svelte';
  import ChatPane from '$lib/components/chat/ChatPane.svelte';
  import SecretInput from './SecretInput.svelte';
  import Dropdown from '$lib/components/ui/Dropdown.svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import {
    conn,
    fetchBackendState,
    serverFetch,
    updateBackendRoutes,
  } from '$lib/stores/connection.svelte';
  import { selectableProviders } from '$lib/providerEnabled';
  import { fetchGenerationModels } from '$lib/stores/settingsData.svelte';
  import {
    approveTool,
    openConfigDesignerSession,
    rejectTool,
    stopGeneration,
    ws,
    sendConfigChatMessage,
  } from '$lib/stores/ws.svelte';
  import { createConfigDesignerController } from '$lib/chat/builderController.svelte';
  import {
    applySummary,
    designerGreeting,
    designerOpeners,
    diffConfigEntry,
    draftHeadline,
    saveState,
    type ConfigDraft,
    type ConfigDraftEnvelope,
    type ConfigKind,
  } from '$lib/configDesigner';

  let { kind, onclose }: { kind: ConfigKind; onclose: () => void } = $props();

  const copy = $derived(copyFor(app.locale));
  const locale = $derived(app.locale === 'en' ? 'en' : 'es');

  const controller = createConfigDesignerController();

  let sessionId = $state<string | null>(null);
  let draft = $state<ConfigDraft | null>(null);
  let before = $state<Record<string, unknown> | null>(null);
  let opening = $state(true);
  let openError = $state<string | null>(null);
  /// A typed key is kept here, in the browser, only until it is sent. Nothing
  /// ever writes it back into the input.
  let typedKey = $state('');
  let keyPresent = $state(false);
  let keyBusy = $state(false);
  let keyError = $state<string | null>(null);
  let saveBusy = $state(false);
  let saveError = $state<string | null>(null);
  let savedText = $state<string | null>(null);
  /// What the saved notice is about. A later draft for another entry retires
  /// it: «local guardado» must not sit under a proposal for groq.
  let savedTarget = $state<string | null>(null);

  const intro = $derived(
    kind === 'generation_model' ? copy.configDesignerIntroGeneration : copy.configDesignerIntroProvider,
  );
  const rows = $derived(diffConfigEntry(before, draft?.entry ?? null, kind, locale));
  const save = $derived(saveState(draft, locale));
  const headline = $derived(draftHeadline(draft, before, locale));
  const problems = $derived(draft?.problems ?? []);

  async function readDraft(id: string): Promise<void> {
    try {
      const res = await serverFetch(`/api/config-designer-sessions/${id}/draft`);
      if (!res.ok) return;
      const body = (await res.json()) as ConfigDraftEnvelope;
      draft = body.draft ?? null;
      before = body.before ?? null;
      keyPresent = Boolean(body.key_present);
      if (savedText && (draft?.target ?? null) !== savedTarget) {
        savedText = null;
        savedTarget = null;
      }
    } catch {
      // A read that fails leaves what is painted: the next poll tries again.
    }
  }

  async function start(): Promise<void> {
    opening = true;
    openError = null;
    const id = await openConfigDesignerSession();
    opening = false;
    if (!id) {
      openError = copy.configDesignerOpenFailed.replace('{error}', 'HTTP');
      return;
    }
    sessionId = id;
    await readDraft(id);
  }

  onMount(() => {
    void start();
  });

  // The designer writes the draft as it talks, so the panel polls while a turn
  // runs and once when it ends. No websocket of its own: the draft is a file
  // behind a GET, and the chat is the one the rest of the app already has.
  $effect(() => {
    const id = sessionId;
    if (!id) return;
    if (!ws.configGenerating) {
      const settle = setTimeout(() => void readDraft(id), 250);
      return () => clearTimeout(settle);
    }
    const timer = setInterval(() => void readDraft(id), 900);
    return () => clearInterval(timer);
  });

  async function sendKey(): Promise<void> {
    const id = sessionId;
    const key = typedKey.trim();
    if (!id || !key) return;
    keyBusy = true;
    keyError = null;
    try {
      const res = await serverFetch(`/api/config-designer-sessions/${id}/key`, {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ key }),
      });
      const body = await res.json().catch(() => ({}));
      if (!res.ok) {
        keyError = copy.configDesignerKeyFailed.replace(
          '{error}',
          String(body?.error ?? `HTTP ${res.status}`),
        );
        return;
      }
      keyPresent = Boolean(body?.key_present);
      // Never painted again: the server answers whether it has it, not what.
      typedKey = '';
    } catch (e) {
      keyError = copy.configDesignerKeyFailed.replace('{error}', String(e));
    } finally {
      keyBusy = false;
    }
  }

  async function forgetKey(): Promise<void> {
    const id = sessionId;
    if (!id) return;
    keyBusy = true;
    keyError = null;
    try {
      await serverFetch(`/api/config-designer-sessions/${id}/key`, { method: 'DELETE' });
      keyPresent = false;
      typedKey = '';
    } catch (e) {
      keyError = copy.configDesignerKeyFailed.replace('{error}', String(e));
    } finally {
      keyBusy = false;
    }
  }

  async function apply(): Promise<void> {
    const id = sessionId;
    if (!id || !save.enabled || saveBusy) return;
    saveBusy = true;
    saveError = null;
    savedText = null;
    try {
      const res = await serverFetch(`/api/config-designer-sessions/${id}/apply`, {
        method: 'POST',
      });
      const body = await res.json().catch(() => ({}));
      if (!res.ok) {
        saveError = copy.configDesignerSaveFailed.replace(
          '{error}',
          String(body?.error ?? `HTTP ${res.status}`),
        );
        return;
      }
      savedText = applySummary(body, locale);
      savedTarget = (body?.target as string | undefined) ?? (draft?.target ?? null);
      keyPresent = Boolean(body?.key_stored) || keyPresent;
      // The files changed: the lists the person came from have to say so.
      await Promise.all([fetchBackendState(), fetchGenerationModels()]);
      await readDraft(id);
    } catch (e) {
      saveError = copy.configDesignerSaveFailed.replace('{error}', String(e));
    } finally {
      saveBusy = false;
    }
  }

  function close(): void {
    stopGeneration();
    // The session id names a draft on the server; dropping it here means a
    // later open starts a new conversation instead of resuming a forgotten one.
    ws.configSessionId = null;
    onclose();
  }

  function sendOpener(text: string): void {
    sendConfigChatMessage(text);
  }

  // ── Who answers (lote 222, punto 3) ────────────────────────────────────────
  //
  // The choice stays the server's (`designer_provider_handle`: the route, else
  // the local model, else the active provider). The panel says which pair that
  // resolved to — a local model could answer without the person knowing which
  // one — and the two fields move the route without a trip to Settings.
  let routeProviderDraft = $state('');
  let routeModelDraft = $state('');
  let routeBusy = $state(false);
  let routeMsg = $state<string | null>(null);
  let routeMsgKind = $state<'ok' | 'error'>('ok');

  /** The pair the server resolved. Not always what the file says: a route that
   *  is unset falls back to the local model, else the active provider, and the
   *  person has to see THAT pair. */
  const routeNow = $derived(conn.backend?.routes?.designer ?? null);
  const routeProviders = $derived(
    selectableProviders(conn.backend?.providers).filter(
      (provider) =>
        provider.configured !== false || provider.id === conn.backend?.activeProviderId,
    ),
  );
  const routeProvider = $derived(
    routeProviders.find((provider) => provider.id === routeProviderDraft) ?? null,
  );

  /** The stored route's provider, in whatever state it is: the panel has to
   *  name it even when it is not selectable (switched off, gone), because
   *  that is the route the person is looking at. */
  const storedProvider = $derived(
    (conn.backend?.providers ?? []).find(
      (provider) => provider.id === (conn.backend?.configuredDesignerProviderId ?? ''),
    ) ?? null,
  );

  /** Why the stored route is not the pair that answers, in the person's
   *  language; null when they agree or no route is stored («Automático»
   *  already says what that means). The header shows the pair that answers;
   *  this line says why it is not the one the fields show (lote 248). */
  const routeGap = $derived.by((): string | null => {
    const now = routeNow;
    const storedId = conn.backend?.configuredDesignerProviderId ?? '';
    if (!now || !storedId || now.providerId === storedId) return null;
    if (!storedProvider) {
      return copy.configDesignerRouteGapGone.replace('{provider}', storedId);
    }
    if (storedProvider.enabled === false) {
      return copy.configDesignerRouteGapOff.replace('{provider}', storedProvider.label);
    }
    return copy.configDesignerRouteGapOther.replace('{provider}', storedProvider.label);
  });

  /** What the provider field shows when the draft is not one of the offered
   *  rows: the stored route, named with the state it is in — never a blank
   *  field that says nothing (lote 248). */
  const routeProviderPlaceholder = $derived.by((): string => {
    const draft = routeProviderDraft;
    if (!draft || routeProviders.some((provider) => provider.id === draft)) return '';
    const stored = (conn.backend?.providers ?? []).find((provider) => provider.id === draft);
    if (!stored) return copy.configDesignerRouteStoredGone.replace('{provider}', draft);
    if (stored.enabled === false) {
      return copy.configDesignerRouteStoredOff.replace('{provider}', stored.label);
    }
    return stored.label;
  });

  /** The model field's rows: the provider's own model first (the route stores
   *  no override then, and the field must not render blank), then its models. */
  const routeModelOptions = $derived.by(() => {
    const provider = routeProvider;
    if (!provider) return [];
    const own = provider.activeModel ?? provider.models[0] ?? '';
    return [
      { value: '', label: copy.configDesignerRouteOwnModel.replace('{model}', own) },
      ...provider.models.map((model) => ({ value: model, label: model })),
    ];
  });

  // The drafts start from what routes.json says, like the Routing section's: a
  // change begins at the stored route, not at the fallback that happens to be
  // answering. They follow the stored route when it CHANGES (a save lands
  // here), not on every refresh of `conn.backend`: a background reload that
  // carried the same route used to wipe a half-made choice (lote 248).
  let lastSyncedRoute: string | null = null;
  $effect(() => {
    const providerId = conn.backend?.configuredDesignerProviderId ?? '';
    const model = conn.backend?.configuredDesignerModel ?? '';
    const pair = `${providerId}${model}`;
    if (pair === lastSyncedRoute) return;
    lastSyncedRoute = pair;
    routeProviderDraft = providerId;
    routeModelDraft = model;
  });

  function routeProviderPicked(id: string): void {
    routeProviderDraft = id;
    routeMsg = null;
    // A different provider makes the old model id point nowhere.
    routeModelDraft = routeProviders.find((provider) => provider.id === id)?.activeModel ?? '';
  }

  async function applyRoute(): Promise<void> {
    routeBusy = true;
    routeMsg = null;
    const pickedProvider = routeProviderDraft;
    const pickedModel = pickedProvider ? routeModelDraft : '';
    try {
      await updateBackendRoutes({
        designerProviderId: pickedProvider,
        designerModel: pickedModel,
      });
      // The header says who answers NOW. If it is not the pair just picked,
      // the save did not take: the message says so instead of claiming
      // «the one you picked answers now» (lote 248).
      const now = conn.backend?.routes?.designer ?? null;
      const resolved = now ? `${now.providerLabel} · ${now.model}` : '';
      if (!now) {
        routeMsg = copy.configDesignerRouteSaved;
        routeMsgKind = 'ok';
      } else if (pickedProvider === '') {
        routeMsg = copy.configDesignerRouteSavedAuto.replace('{resolved}', resolved);
        routeMsgKind = 'ok';
      } else if (
        now.providerId === pickedProvider &&
        (pickedModel === '' || now.model === pickedModel)
      ) {
        routeMsg = copy.configDesignerRouteSaved;
        routeMsgKind = 'ok';
      } else {
        routeMsg = copy.configDesignerRouteSavedFallback.replace('{resolved}', resolved);
        routeMsgKind = 'error';
      }
    } catch (e) {
      routeMsg = copy.configDesignerRouteFailed.replace('{error}', String(e));
      routeMsgKind = 'error';
    } finally {
      routeBusy = false;
    }
  }
</script>

<svelte:window
  onkeydown={(event) => {
    if (event.key === 'Escape') close();
  }}
/>

<div class="designer-backdrop">
  <!-- The backdrop is a button, not a click on a div: closing by clicking
       outside is a real action and has to be reachable from the keyboard. -->
  <button
    type="button"
    class="designer-backdrop-close"
    aria-label={copy.configDesignerClose}
    onclick={close}
  ></button>
  <div
    class="designer-panel"
    role="dialog"
    aria-modal="true"
    tabindex="-1"
    aria-label={copy.configDesignerTitle}
  >
    <header class="designer-head">
      <div class="designer-head-text">
        <h2>{copy.configDesignerTitle}</h2>
        <p class="designer-intro">{intro}</p>
      </div>
      <button type="button" class="btn btn-quiet btn-sm" onclick={close} aria-label={copy.configDesignerClose}>
        {copy.configDesignerClose}
      </button>
    </header>

    <!-- Who answers this panel (lote 222): the designer's route as the server
         resolved it, and the two fields that move it without leaving. -->
    {#if routeNow}
      <div class="designer-route">
        <div class="route-now">
          <span class="route-k">{copy.configDesignerAnswersWith}</span>
          <span class="route-v">{routeNow.providerLabel} · {routeNow.model}</span>
        </div>
        {#if routeGap}
          <div class="route-gap">{routeGap}</div>
        {/if}
        <div class="route-edit">
          <div class="route-field" data-route-provider>
            <Dropdown
              options={[
                { value: '', label: copy.configDesignerRouteAuto },
                ...routeProviders.map((provider) => ({
                  value: provider.id,
                  label: provider.label,
                })),
              ]}
              value={routeProviderDraft}
              placeholder={routeProviderPlaceholder}
              onchange={routeProviderPicked}
            />
          </div>
          {#if routeProvider}
            <div class="route-field" data-route-model>
              <Dropdown
                options={routeModelOptions}
                value={routeModelDraft}
                onchange={(value) => {
                  routeModelDraft = value;
                  routeMsg = null;
                }}
              />
            </div>
          {/if}
          <button
            type="button"
            class="btn btn-sm"
            data-route-apply
            onclick={() => void applyRoute()}
            disabled={routeBusy}
          >
            {copy.configDesignerRouteApply}
          </button>
          {#if routeMsg}
            <span class="route-msg" class:is-err={routeMsgKind === 'error'}>{routeMsg}</span>
          {/if}
        </div>
      </div>
    {/if}

    {#if openError}
      <div class="designer-broken">{openError}</div>
    {:else}
      <div class="designer-body">
        <section class="designer-chat" aria-label={copy.configDesignerChatTitle}>
          <div class="pane-title">{copy.configDesignerChatTitle}</div>
          <ChatPane
            {controller}
            showAttachments={false}
            showTools={false}
            onapprove={approveTool}
            onreject={rejectTool}
          >
            <div slot="header">
              {#if ws.configMessages.length === 0}
                <div class="chat-empty designer-greeting">
                  <p class="designer-greeting-text">{designerGreeting(kind, locale)}</p>
                  <div class="designer-openers">
                    {#each designerOpeners(kind, locale) as opener (opener)}
                      <button type="button" class="designer-opener" onclick={() => sendOpener(opener)}>
                        {opener}
                      </button>
                    {/each}
                  </div>
                </div>
              {/if}
            </div>
          </ChatPane>
        </section>

        <section class="designer-draft" aria-label={copy.configDesignerDraftTitle}>
          <div class="pane-title">
            {copy.configDesignerDraftTitle}
            {#if draft?.file}
              <span class="draft-file">{draft.file}</span>
            {/if}
          </div>

          <div class="draft-scroll">

          {#if opening}
            <div class="draft-empty">{copy.configDesignerDraftEmpty}</div>
          {:else if !draft?.entry}
            <div class="draft-empty">{copy.configDesignerDraftEmpty}</div>
          {:else}
            <div class="draft-headline">{headline}</div>

            {#if problems.length}
              <div class="draft-problems">
                <div class="problems-title">{copy.configDesignerProblems}</div>
                <ul>
                  {#each problems as problem (problem)}
                    <li>{problem}</li>
                  {/each}
                </ul>
              </div>
            {/if}

            {#if rows.length === 0}
              <div class="draft-empty">{copy.configDesignerDiffEmpty}</div>
            {:else}
              <table class="draft-diff">
                <thead>
                  <tr>
                    <th>{copy.configDesignerField}</th>
                    <th>{copy.configDesignerBefore}</th>
                    <th>{copy.configDesignerAfter}</th>
                  </tr>
                </thead>
                <tbody>
                  {#each rows as row (row.field)}
                    <tr>
                      <th scope="row">{row.label}</th>
                      <td class="was">{row.before}</td>
                      <td class="will">{row.after}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            {/if}
          {/if}

          </div>

          <div class="draft-key">
            <label class="flabel" for="config-designer-key">{copy.configDesignerKeyLabel}</label>
            <!-- Not a login: the same hints the provider form uses, so no
                 password manager offers to save this key as one. -->
            <div class="key-row">
              <SecretInput
                id="config-designer-key"
                placeholder={copy.configDesignerKeyPlaceholder}
                bind:value={typedKey}
                onkeydown={(event) => {
                  if (event.key === 'Enter') void sendKey();
                }}
              />
              <button
                type="button"
                class="btn btn-sm"
                onclick={() => void sendKey()}
                disabled={keyBusy || !typedKey.trim()}
              >
                {copy.configDesignerKeyUse}
              </button>
              {#if keyPresent}
                <button type="button" class="btn btn-quiet btn-sm" onclick={() => void forgetKey()} disabled={keyBusy}>
                  {copy.configDesignerKeyForget}
                </button>
              {/if}
            </div>
            <p class="key-hint">{copy.configDesignerKeyHint}</p>
            {#if keyPresent}
              <div class="key-state s-ok">{copy.configDesignerKeySaved}</div>
            {/if}
            {#if keyError}
              <div class="key-state s-err">{keyError}</div>
            {/if}
          </div>

          <div class="draft-actions">
            <button
              type="button"
              class="btn btn-primary"
              onclick={() => void apply()}
              disabled={!save.enabled || saveBusy}
              title={save.reason ?? ''}
            >
              {saveBusy ? copy.configDesignerSaving : copy.configDesignerSave}
            </button>
            {#if savedText}
              <span class="draft-saved">{savedText}</span>
            {:else if !save.enabled && save.reason}
              <span class="draft-reason">{save.reason}</span>
            {/if}
          </div>
          {#if saveError}
            <div class="key-state s-err">{saveError}</div>
          {/if}
        </section>
      </div>
    {/if}
  </div>
</div>

<style>
  .designer-backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.55);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 60;
    padding: 24px;
  }
  .designer-backdrop-close {
    position: absolute;
    inset: 0;
    border: none;
    background: transparent;
    padding: 0;
    cursor: default;
  }
  .designer-panel {
    position: relative;
  }
  .designer-panel {
    background: var(--bg, #16181d);
    border: 1px solid var(--border, #2a2f3a);
    border-radius: 14px;
    width: min(1180px, 100%);
    /* `dvh`, not `vh`: with the browser bar inside `vh`, the panel runs off
       the top and the bottom on a phone (lot 172). */
    height: min(88vh, 900px);
    height: min(88dvh, 900px);
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .designer-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 16px;
    padding: 16px 20px;
    border-bottom: 1px solid var(--border, #2a2f3a);
  }
  .designer-head h2 {
    margin: 0;
    font-size: 17px;
  }
  .designer-intro {
    margin: 4px 0 0;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--muted, #98a2b3);
    max-width: 78ch;
  }
  /* Who answers (lote 222): one strip under the head — the resolved pair in
     prose, the two fields that move it, the button that saves. */
  .designer-route {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 16px;
    padding: 10px 20px;
    border-bottom: 1px solid var(--border, #2a2f3a);
    font-size: 12.5px;
  }
  .route-now {
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .route-k {
    color: var(--muted, #98a2b3);
  }
  .route-v {
    font-weight: 600;
  }
  /* Why the stored route is not the pair above: a warning, on its own line. */
  .route-gap {
    flex-basis: 100%;
    font-size: 12px;
    line-height: 1.45;
    color: var(--yellow, #fbbf24);
  }
  .route-edit {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-left: auto;
  }
  .route-field {
    min-width: 180px;
  }
  .route-msg {
    color: var(--ok, #66bb6a);
  }
  .route-msg.is-err {
    color: var(--danger, #ef5350);
  }
  .designer-broken {
    padding: 24px;
    color: var(--danger, #ef5350);
  }
  .designer-body {
    display: grid;
    grid-template-columns: 1.05fr 0.95fr;
    min-height: 0;
    flex: 1;
  }
  .designer-chat {
    display: flex;
    flex-direction: column;
    min-height: 0;
    border-right: 1px solid var(--border, #2a2f3a);
  }
  .designer-draft {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-height: 0;
    overflow: hidden;
    padding: 14px 18px 18px;
  }
  /* Only the proposal scrolls: the secret field and «Guardar» stay in view, so
     a long entry never hides the button that saves it. */
  .draft-scroll {
    display: flex;
    flex-direction: column;
    gap: 10px;
    flex: 1;
    min-height: 0;
    overflow: auto;
  }
  .pane-title {
    display: flex;
    align-items: baseline;
    gap: 8px;
    padding: 12px 18px 0;
    font-size: 12px;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--muted, #98a2b3);
  }
  .designer-draft .pane-title {
    padding: 0;
  }
  .draft-file {
    text-transform: none;
    letter-spacing: 0;
    font-family: var(--mono, ui-monospace, monospace);
    font-size: 11.5px;
  }
  .designer-chat :global(.pane) {
    min-height: 0;
  }
  /* The pane's message column has no side padding of its own (its bubbles
     bring theirs), so the greeting needs the same 18px inset as the title. */
  .designer-greeting {
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 14px 18px 8px;
  }
  .designer-greeting-text {
    margin: 0;
    font-size: 13.5px;
    line-height: 1.5;
    color: var(--text, #e6e9ef);
  }
  .designer-openers {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .designer-openers {
    flex-direction: column;
    align-items: flex-start;
  }
  .designer-opener {
    border: 1px solid var(--border, #2a2f3a);
    background: var(--surface-2, rgba(255, 255, 255, 0.03));
    color: var(--muted, #98a2b3);
    border-radius: 10px;
    padding: 8px 12px;
    font-size: 12.5px;
    text-align: left;
    cursor: pointer;
    transition: border-color 0.15s, color 0.15s;
  }
  .designer-opener:hover {
    border-color: var(--accent, #7c9cff);
    color: var(--text, #e6e9ef);
  }
  .draft-empty {
    font-size: 12.5px;
    color: var(--muted, #98a2b3);
    line-height: 1.5;
  }
  .draft-headline {
    font-size: 13px;
    font-weight: 600;
  }
  .draft-problems {
    border: 1px solid var(--danger, #ef5350);
    border-radius: 8px;
    padding: 8px 10px;
    font-size: 12.5px;
  }
  .problems-title {
    font-weight: 600;
    margin-bottom: 4px;
  }
  .draft-problems ul {
    margin: 0;
    padding-left: 18px;
    line-height: 1.45;
  }
  .draft-diff {
    width: 100%;
    border-collapse: collapse;
    font-size: 12.5px;
  }
  .draft-diff th,
  .draft-diff td {
    text-align: left;
    vertical-align: top;
    padding: 5px 8px;
    border-bottom: 1px solid var(--border, #2a2f3a);
  }
  .draft-diff thead th {
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    color: var(--muted, #98a2b3);
    font-weight: 500;
  }
  .draft-diff tbody th {
    font-weight: 500;
    white-space: nowrap;
    color: var(--muted, #c3cad8);
  }
  .draft-diff .was {
    color: var(--muted, #98a2b3);
    text-decoration: line-through;
  }
  .draft-diff .will {
    color: var(--text, #e6e9ef);
    font-family: var(--mono, ui-monospace, monospace);
    word-break: break-word;
  }
  .draft-key {
    display: flex;
    flex-direction: column;
    gap: 6px;
    border-top: 1px solid var(--border, #2a2f3a);
    padding-top: 12px;
    flex-shrink: 0;
  }
  .key-row {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .key-row :global(.finput) {
    flex: 1;
  }
  .key-hint {
    margin: 0;
    font-size: 11.5px;
    line-height: 1.45;
    color: var(--muted, #98a2b3);
  }
  .key-state {
    font-size: 12px;
  }
  .s-ok {
    color: var(--ok, #4caf7d);
  }
  .s-err {
    color: var(--danger, #ef5350);
  }
  .draft-actions {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
  }
  .draft-reason,
  .draft-saved {
    font-size: 12px;
    color: var(--muted, #98a2b3);
  }
  .draft-saved {
    color: var(--ok, #4caf7d);
  }
  @media (max-width: 900px) {
    .designer-backdrop {
      padding: 0;
    }
    /* Two 180px fields plus the button do not fit a phone: let the fields
       share the row and shrink instead of stacking one per line. */
    .route-field {
      min-width: 0;
      flex: 1 1 140px;
    }
    .designer-panel {
      height: 100vh;
      height: 100dvh;
      border-radius: 0;
    }
    .designer-body {
      grid-template-columns: 1fr;
      grid-template-rows: minmax(240px, 1fr) auto;
      overflow: auto;
    }
    .designer-chat {
      border-right: none;
      border-bottom: 1px solid var(--border, #2a2f3a);
      min-height: 320px;
    }
  }
</style>
