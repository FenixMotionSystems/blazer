<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import {
    addGenerationModel,
    fetchGenerationModels,
    settingsData,
  } from '$lib/stores/settingsData.svelte';
  import { falIdProblem, GENERATION_OPERATIONS, type GenerationFamily } from '$lib/generationModels';
  import ConfigDesignerPanel from '$lib/components/settings/ConfigDesignerPanel.svelte';

  const copy = $derived(copyFor(app.locale));

  let falId = $state('');
  /// «Añadir con ayuda»: the designer panel, in its generation mode.
  let designerOpen = $state(false);
  /** What the last attempt said, in the person's language, under the box. */
  let problem = $state<string | null>(null);

  const generations = $derived(settingsData.generationModels);

  /** The families grouped by kind, in the order the section shows them: the
   *  type is said once, in a group header, instead of glued to every name
   *  (lote 248 — the badge's styles never reached this component, so «Imagen»
   *  was painted in bold right against the name). */
  const kindGroups = $derived.by(() => {
    const groups: { kind: 'image' | 'video'; label: string; families: GenerationFamily[] }[] = [
      { kind: 'image', label: copy.generationKindImage, families: [] },
      { kind: 'video', label: copy.generationKindVideo, families: [] },
    ];
    for (const family of generations.families) {
      groups[family.kind === 'video' ? 1 : 0].families.push(family);
    }
    return groups.filter((group) => group.families.length > 0);
  });

  function operationLabel(operation: string): string {
    const key = `genOp_${operation}` as keyof typeof copy;
    return (copy[key] as string | undefined) ?? operation;
  }

  function operationsOf(family: GenerationFamily): string {
    const named = family.operations.filter((operation) =>
      (GENERATION_OPERATIONS as readonly string[]).includes(operation),
    );
    if (named.length === 0) return copy.generationNoOperations;
    return named.map(operationLabel).join(' · ');
  }

  function problemText(reason: 'empty' | 'spaces' | 'no-slash'): string {
    if (reason === 'empty') return copy.generationProblemEmpty;
    if (reason === 'spaces') return copy.generationProblemSpaces;
    return copy.generationProblemNoSlash;
  }

  async function add() {
    const reason = falIdProblem(falId);
    if (reason) {
      problem = problemText(reason);
      return;
    }
    problem = null;
    const added = await addGenerationModel(falId, app.locale);
    if (added) falId = '';
  }

  function reload() {
    void fetchGenerationModels();
  }
</script>

<section class="card">
  <div class="card-label">{copy.generationSettingsTitle}</div>
  <p class="hint-box" style="margin:0">{copy.generationIntro}</p>

  <div class="field">
    <label class="flabel" for="generation-fal-id">{copy.generationFalIdLabel}</label>
    <div class="fal-row">
      <input
        id="generation-fal-id"
        class="finput"
        type="text"
        spellcheck="false"
        autocomplete="off"
        bind:value={falId}
        placeholder={copy.generationFalIdPlaceholder}
        disabled={settingsData.generationBusy}
        onkeydown={(event) => {
          if (event.key === 'Enter') void add();
        }}
      />
      <button
        class="preset-btn"
        type="button"
        disabled={settingsData.generationBusy}
        onclick={() => void add()}
      >
        {settingsData.generationBusy ? copy.generationAdding : copy.generationAdd}
      </button>
    </div>
    <div class="hint-box" style="margin-top:4px">{copy.generationAddHint}</div>
    <!-- The same job by talking: the designer reads the schema and proposes
         the family, and the panel shows the diff before anything is written. -->
    <div class="designer-open-row">
      <button class="preset-btn" type="button" onclick={() => (designerOpen = true)}>
        {copy.configDesignerAdd}
      </button>
      <span class="designer-open-hint">{copy.configDesignerAddHint}</span>
    </div>
    {#if problem}
      <div class="conn-status s-err">{problem}</div>
    {/if}
    {#if settingsData.generationAddError}
      <div class="conn-status s-err">
        {copy.generationAddFailed.replace('{error}', settingsData.generationAddError)}
      </div>
    {/if}
    {#if settingsData.generationAdded && !settingsData.generationAddError}
      <div class="conn-status s-ok">
        {copy.generationAdded.replace('{id}', settingsData.generationAdded)}
      </div>
    {/if}
  </div>

  {#if settingsData.generationLoading && !settingsData.generationFetched}
    <div class="conn-status">{copy.connectorsLoading}</div>
  {:else if settingsData.generationError && generations.families.length === 0}
    <div class="conn-status s-err">
      {copy.generationLoadError}: {settingsData.generationError}
    </div>
  {:else if generations.families.length === 0}
    <div class="conn-status">{copy.generationEmpty}</div>
  {:else}
    {#each kindGroups as group (group.kind)}
      <div class="gen-kind">{group.label}</div>
      <div class="provider-list">
        {#each group.families as family (family.id)}
          <div class="provider-row">
            <div class="prov-id-cell">
              <div>
                <div class="prov-name">{family.displayName}</div>
                <div class="prov-endpoint">{family.id}</div>
                <div class="gen-ops">{operationsOf(family)}</div>
              </div>
            </div>
          </div>
        {/each}
      </div>
    {/each}
  {/if}

  <div class="field">
    <button class="preset-btn" type="button" disabled={settingsData.generationBusy} onclick={reload}>
      {settingsData.generationLoading ? copy.connectorsLoading : copy.spendReload}
    </button>
  </div>

  {#if generations.warnings.length > 0}
    <div class="field">
      <span class="flabel">{copy.generationWarnings}</span>
      {#each generations.warnings as warning}
        <div class="gen-warn">{warning}</div>
      {/each}
    </div>
  {/if}

  {#if designerOpen}
    <ConfigDesignerPanel kind="generation_model" onclose={() => (designerOpen = false)} />
  {/if}

  {#if generations.file}
    <div class="hint-box" style="margin:0">
      {copy.generationFiles
        .replace('{file}', generations.file)
        .replace('{cacheDir}', generations.cacheDir ?? '-')}
    </div>
  {/if}
</section>

<style>
  .fal-row {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .fal-row .finput {
    flex: 1;
  }
  /* The type, said once per group (lote 248): a small header, not a badge
     glued to every name. */
  .gen-kind {
    margin: 14px 0 6px;
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--muted, #98a2b3);
  }
  /* What the family can do: information, not a warning — muted, and it wraps
     instead of pushing the row wide. */
  .gen-ops {
    margin-top: 3px;
    font-size: 11px;
    line-height: 1.45;
    color: var(--muted, #98a2b3);
    overflow-wrap: anywhere;
  }
  /* The server's own warnings about the file: these ones ARE warnings. */
  .gen-warn {
    margin-top: 3px;
    font-size: 10.5px;
    line-height: 1.4;
    color: var(--yellow, #fbbf24);
    overflow-wrap: anywhere;
  }
  .designer-open-row {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
    margin-top: 8px;
  }
  .designer-open-hint {
    font-size: 11.5px;
    line-height: 1.45;
    color: var(--muted, #98a2b3);
    flex: 1;
    min-width: 200px;
  }
</style>
