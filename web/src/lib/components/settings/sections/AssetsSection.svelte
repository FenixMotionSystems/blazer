<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  /**
   * The asset manager: what is stored, how much it weighs, and how to remove it.
   *
   * Two shapes in one list. Loose files show individually; a project is a single
   * collapsed row that competes with them for position, so activity inside a
   * project lifts its row without expanding the list. That is what keeps hard
   * per-project isolation from leaving you blind about the total — the global
   * view never hides that there is more inside, it just does not spill it.
   *
   * Clicking a project row drills in **within the modal**, with a breadcrumb
   * back. It deliberately does not change the app's active project: you came
   * here to see what is filling the disk, and coming out somewhere else is a
   * heavy side effect for a look.
   */
  import {
    settingsData,
    fetchAssets,
    fetchProjectAssets,
    fetchAssetReferences,
    deleteAsset,
  } from '$lib/stores/settingsData.svelte';
  import { app } from '$lib/stores/app.svelte';
  import {
    assetSessionLabel,
    buildAssetRows,
    describeDeleteImpact,
    describeProject,
    formatSize,
    type AssetFile,
    type AssetSort,
  } from '$lib/assetManager';

  let sort = $state<AssetSort>('recent');
  let pending = $state<{ file: AssetFile; impact: string } | null>(null);
  let busy = $state(false);

  // id → title for the loose rows' subtitle. The client already lists the
  // sessions it knows; an asset from a session it does not (a project-scoped
  // one) keeps its id, which is the only identifier left.
  const sessionTitles = $derived(
    Object.fromEntries(
      (app.chatSessions ?? []).map((s: { id: string; title: string }) => [s.id, s.title]),
    ),
  );

  const rows = $derived(
    buildAssetRows(settingsData.assetsShared, settingsData.assetsProjects, sort),
  );

  const scopeRows = $derived(
    buildAssetRows(
      [...settingsData.assetsScopeFiles, ...settingsData.assetsScopeArtifacts],
      [],
      sort,
    ),
  );

  function shortDate(value: string): string {
    if (!value) return '';
    const d = new Date(value);
    return Number.isNaN(d.getTime()) ? '' : d.toLocaleDateString();
  }

  /** Never delete before showing who else holds the bytes. */
  async function askToDelete(file: AssetFile) {
    try {
      const references = await fetchAssetReferences(file.id, settingsData.assetsScope);
      pending = { file, impact: describeDeleteImpact(references, file.id) };
    } catch {
      // If the references cannot be read we still offer the delete, but say so
      // rather than implying the consequences are known.
      pending = { file, impact: 'No se ha podido comprobar qué sesiones lo enlazan.' };
    }
  }

  async function confirmDelete() {
    if (!pending) return;
    busy = true;
    try {
      await deleteAsset(pending.file.id, settingsData.assetsScope);
      pending = null;
    } finally {
      busy = false;
    }
  }
</script>

<div class="assets">
  <div class="head">
    <nav class="crumbs" aria-label="Ruta">
      <button class="crumb" class:active={!settingsData.assetsScope} onclick={() => fetchAssets()}>
        Compartidos
      </button>
      {#if settingsData.assetsScope}
        <span class="sep">›</span>
        <span class="crumb active">{settingsData.assetsScope}</span>
      {/if}
    </nav>

    <div class="sorts">
      <button class:on={sort === 'recent'} onclick={() => (sort = 'recent')}>Recientes</button>
      <button class:on={sort === 'largest'} onclick={() => (sort = 'largest')}>Tamaño</button>
    </div>
  </div>

  {#if settingsData.assetsError}
    <p class="error">{settingsData.assetsError}</p>
  {:else if settingsData.assetsLoading}
    <p class="muted">Cargando…</p>
  {:else}
    {@const shown = settingsData.assetsScope ? scopeRows : rows}
    {#if shown.length === 0}
      <p class="muted">Nada guardado todavía.</p>
    {:else}
      <ul class="list">
        {#each shown as row (row.key)}
          <li class="row" class:group={row.type === 'project'}>
            {#if row.type === 'project'}
              <button class="main" onclick={() => fetchProjectAssets(row.summary.slug)}>
                <span class="icon" aria-hidden="true"><Icon name="folder" size={13} /></span>
                <span class="body">
                  <span class="name">{row.name}</span>
                  <span class="meta">{describeProject(row.summary)}</span>
                </span>
                <span class="size">{formatSize(row.sizeBytes)}</span>
                <span class="when">{shortDate(row.at)}</span>
                <span class="chev" aria-hidden="true">›</span>
              </button>
            {:else}
              <div class="main">
                <span class="icon" aria-hidden="true"><Icon name="file" size={13} /></span>
                <span class="body">
                  <span class="name">{row.name}</span>
                  <span class="meta">{assetSessionLabel(row.file.sessionId, sessionTitles)}</span>
                </span>
                <span class="size">{formatSize(row.sizeBytes)}</span>
                <span class="when">{shortDate(row.at)}</span>
                <button class="del" onclick={() => askToDelete(row.file)}>Borrar</button>
              </div>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  {/if}

  {#if pending}
    <div class="confirm">
      <p class="what">Borrar <strong>{pending.file.originalName || pending.file.id}</strong></p>
      <p class="impact">{pending.impact}</p>
      <div class="actions">
        <button class="cancel" onclick={() => (pending = null)} disabled={busy}>Cancelar</button>
        <button class="go" onclick={confirmDelete} disabled={busy}>
          {busy ? 'Borrando…' : 'Borrar'}
        </button>
      </div>
    </div>
  {/if}
</div>

<style>
  .assets { display: flex; flex-direction: column; gap: 10px; }

  .head { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
  .crumbs { display: flex; align-items: center; gap: 6px; font-size: 12px; }
  .crumb {
    background: none; border: none; padding: 2px 4px; cursor: pointer;
    color: var(--text-3); font-size: 12px; border-radius: 4px;
  }
  .crumb:hover { color: var(--text-2); }
  .crumb.active { color: var(--text); cursor: default; }
  .sep { color: var(--text-3); }

  .sorts { display: flex; gap: 4px; }
  .sorts button {
    background: none; border: 1px solid var(--border); color: var(--text-3);
    padding: 3px 9px; border-radius: var(--r-sm); font-size: 11px; cursor: pointer;
  }
  .sorts button.on { color: var(--text); border-color: var(--border-2); background: var(--surface); }

  .list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 2px; }

  .main {
    width: 100%; display: flex; align-items: center; gap: 10px;
    padding: 7px 10px; border-radius: var(--r-sm);
    background: none; border: none; color: inherit; text-align: left;
    font: inherit;
  }
  .row.group .main { cursor: pointer; }
  .main:hover { background: var(--surface); }

  .icon { flex-shrink: 0; font-size: 13px; }
  .body { display: flex; flex-direction: column; gap: 1px; min-width: 0; flex: 1; }
  .name { font-size: 13px; color: var(--text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .meta { font-size: 11px; color: var(--text-3); }
  .size { font-size: 12px; color: var(--text-2); font-family: var(--font-mono); flex-shrink: 0; }
  .when { font-size: 11px; color: var(--text-3); flex-shrink: 0; min-width: 74px; text-align: right; }
  .chev { color: var(--text-3); flex-shrink: 0; }

  .del {
    background: none; border: 1px solid var(--border); color: var(--text-3);
    padding: 2px 8px; border-radius: var(--r-sm); font-size: 11px; cursor: pointer;
    flex-shrink: 0;
  }
  .del:hover { color: var(--red); border-color: var(--red); }

  .confirm {
    margin-top: 6px; padding: 10px 12px;
    border: 1px solid var(--border-2); border-radius: var(--r-sm);
    background: var(--surface);
  }
  .what { margin: 0 0 4px; font-size: 13px; color: var(--text); }
  .impact { margin: 0 0 10px; font-size: 12px; color: var(--text-2); }
  .actions { display: flex; gap: 6px; justify-content: flex-end; }
  .actions button {
    padding: 4px 12px; border-radius: var(--r-sm); font-size: 12px; cursor: pointer;
    border: 1px solid var(--border);
  }
  .cancel { background: none; color: var(--text-2); }
  .go { background: rgba(248, 113, 113, 0.12); border-color: rgba(248, 113, 113, 0.4); color: var(--red); }
  .actions button:disabled { opacity: 0.6; cursor: default; }

  .muted { color: var(--text-3); font-size: 12px; margin: 4px 0; }
  .error { color: var(--red); font-size: 12px; margin: 4px 0; }

  /* Paths and file names have no spaces to break at, so on a phone they set
     the row width and everything after them leaves the screen. */
  .head, .crumbs, .sorts, .actions { flex-wrap: wrap; }
  .main > *, .crumbs > * { min-width: 0; }
  .crumb { overflow-wrap: anywhere; }
</style>
