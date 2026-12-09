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
  import { copyFor } from '$lib/i18n';
  import { openConversation } from '$lib/navigate';
  import { effectiveServerUrl, serverAssetUrl } from '$lib/stores/connection.svelte';
  import ArtifactLibrary from '$lib/components/library/ArtifactLibrary.svelte';
  import { fetchLibrary, library } from '$lib/stores/library.svelte';
  import type { LibraryChat, LibraryItem } from '$lib/artifactLibrary';
  import { downloadFileName } from '$lib/artifactLinks';
  import {
    assetSessionLabel,
    buildScopeAssetRows,
    chatRowName,
    describeDeleteImpact,
    describeProject,
    formatSize,
    type AssetFile,
    type AssetSort,
    type ChatAssetGroup,
    type ChatAssetItem,
  } from '$lib/assetManager';

  let sort = $state<AssetSort>('recent');
  let pending = $state<{ id: string; name: string; impact: string; scope: string | null } | null>(
    null,
  );
  let busy = $state(false);
  const copy = $derived(copyFor(app.locale));
  // The row and the delete confirmation get their words from here: the module
  // that decides WHAT to say does not own the language it is said in.
  const rowCopy = $derived({
    yours: copy.assetsCountMine,
    agent: copy.assetsCountAgent,
    empty: copy.assetsProjectEmpty,
  });
  const impactCopy = $derived({
    alone: copy.assetsImpactNone,
    keptByOne: copy.assetsImpactOne,
    keptByMany: copy.assetsImpactMany,
  });

  // id → title for the loose rows' subtitle. The client already lists the
  // sessions it knows; an asset from a session it does not (a project-scoped
  // one) keeps its id, which is the only identifier left.
  const sessionTitles = $derived(
    Object.fromEntries(
      (app.chatSessions ?? []).map((s: { id: string; title: string }) => [s.id, s.title]),
    ),
  );

  // Inside a project: the chats carry their files, as the loose ones do, and
  // whatever no chat claims stays a row of its own (an upload from a deleted
  // conversation still has to be deletable from here).
  const scopeRows = $derived(
    buildScopeAssetRows(
      [...settingsData.assetsScopeFiles, ...settingsData.assetsScopeArtifacts],
      settingsData.assetsScopeChats,
      copy.assetUntitled,
      sort,
    ),
  );

  function shortDate(value: string): string {
    if (!value) return '';
    const d = new Date(value);
    return Number.isNaN(d.getTime()) ? '' : d.toLocaleDateString();
  }

  /** A chat row opens the conversation; an item asks its card to reveal
   *  itself. The Settings modal closes: a chat is not a drawer in here. */
  function openChat(sessionId: string, artifactId?: string) {
    app.modal = null;
    app.focusArtifact = artifactId ? { sessionId, artifactId } : null;
    openConversation(sessionId);
  }

  function chatSummary(chat: ChatAssetGroup): string {
    const generated = chat.items.filter((item) => item.origin === 'model').length;
    const uploaded = chat.items.length - generated;
    return copy.assetChatSummary
      .replace('{count}', String(chat.items.length))
      .replace('{generated}', String(generated))
      .replace('{uploaded}', String(uploaded));
  }

  /** Same routes the chat's own cards use: a published artifact lives under
   *  `/api/artifacts`, an upload under `/api/files`. */
  function download(item: ChatAssetItem) {
    const route = item.origin === 'model' ? 'artifacts' : 'files';
    const a = document.createElement('a');
    a.href = serverAssetUrl(`${effectiveServerUrl()}/api/${route}/download/${item.sessionId}/${item.id}`);
    a.download = downloadFileName(item.name);
    a.click();
  }

  /** A library item is downloaded from the route its origin belongs to, in the
   *  chat it lives in: the same URLs the chat's own cards use. */
  function downloadItem(item: LibraryItem) {
    const route = item.origin === 'model' ? 'artifacts' : 'files';
    const a = document.createElement('a');
    a.href = serverAssetUrl(
      `${effectiveServerUrl()}/api/${route}/download/${item.sessionId}/${item.id}`,
    );
    a.download = downloadFileName(item.name);
    a.click();
  }

  /** Never delete before showing who else holds the bytes.
   *
   *  The scope is the one the file lives in, not the one the screen shows: a
   *  library row can be deleted from the whole-library view, where there is no
   *  drill-in to say which pile to look in. */
  async function askToDelete(id: string, name: string, scope: string | null) {
    try {
      const references = await fetchAssetReferences(id, scope);
      pending = { id, name, impact: describeDeleteImpact(references, id, impactCopy), scope };
    } catch {
      // If the references cannot be read we still offer the delete, but say so
      // rather than implying the consequences are known.
      pending = {
        id,
        name,
        impact: copy.assetsRefCheckFailed,
        scope,
      };
    }
  }

  async function confirmDelete() {
    if (!pending) return;
    busy = true;
    try {
      await deleteAsset(pending.id, pending.scope);
      pending = null;
      await Promise.all([fetchAssets(), fetchLibrary(null, true)]);
    } finally {
      busy = false;
    }
  }

  /** The row's delete goes through the same confirm the drill-in uses; the
   *  scope comes from the chat the file lives in. */
  function deleteFromLibrary(item: LibraryItem, chat: LibraryChat) {
    void askToDelete(item.id, item.name, chat.project);
  }

  // The page reads the same listing the `@` picker does, so the two can never
  // disagree about what exists.
  $effect(() => {
    if (!settingsData.assetsScope) void fetchLibrary(null);
  });
</script>

<div class="assets">
  <div class="head">
    <nav class="crumbs" aria-label={copy.memoryPath}>
      <button class="crumb" class:active={!settingsData.assetsScope} onclick={() => fetchAssets()}>
        {copy.assetsShared}
      </button>
      {#if settingsData.assetsScope}
        <span class="sep">›</span>
        <span class="crumb active">{settingsData.assetsScope}</span>
      {/if}
    </nav>

    {#if settingsData.assetsScope}
      <div class="sorts">
        <button class:on={sort === 'recent'} onclick={() => (sort = 'recent')}>{copy.recent}</button>
        <button class:on={sort === 'largest'} onclick={() => (sort = 'largest')}>{copy.assetsSize}</button>
      </div>
    {/if}
  </div>

  {#if settingsData.assetsScope}
    {#if settingsData.assetsError}
      <p class="error">{settingsData.assetsError}</p>
    {:else if settingsData.assetsLoading}
      <p class="muted">{copy.loading}</p>
    {:else if scopeRows.length === 0}
      <p class="muted">{copy.assetsEmpty}</p>
    {:else}
      <ul class="list">
        {#each scopeRows as row (row.key)}
          <li class="row" class:group={row.type === 'project' || row.type === 'chat'}>
            {#if row.type === 'project'}
              <button class="main" onclick={() => fetchProjectAssets(row.summary.slug)}>
                <span class="icon" aria-hidden="true"><Icon name="folder" size={13} /></span>
                <span class="body">
                  <span class="name">{row.name}</span>
                  <span class="meta">{describeProject(row.summary, rowCopy)}</span>
                </span>
                <span class="size">{formatSize(row.sizeBytes)}</span>
                <span class="when">{shortDate(row.at)}</span>
                <span class="chev" aria-hidden="true">›</span>
              </button>
            {:else if row.type === 'chat'}
              <!-- A chat without a project: its title is the only handle two
                   conversations give you, and the click goes to the chat. -->
              <button class="main" onclick={() => openChat(row.chat.sessionId)} title={copy.assetOpenCard}>
                <span class="icon" aria-hidden="true"><Icon name="bot" size={13} /></span>
                <span class="body">
                  <span class="name">{row.name}</span>
                  <span class="meta">{chatSummary(row.chat)}</span>
                </span>
                <span class="size">{formatSize(row.sizeBytes)}</span>
                <span class="when">{shortDate(row.at)}</span>
                <span class="chev" aria-hidden="true">›</span>
              </button>
              <ul class="chat-items">
                {#each row.chat.items as item (item.id)}
                  <li class="chat-item">
                    <button class="item-main" onclick={() => openChat(row.chat.sessionId, item.id)} title={copy.assetOpenCard}>
                      <span class="origin" class:model={item.origin === 'model'} class:user={item.origin === 'user'}>
                        {item.origin === 'model' ? copy.assetGenerated : copy.assetUploaded}
                      </span>
                      <span class="item-name">{item.name}</span>
                      <span class="item-size">{formatSize(item.sizeBytes)}</span>
                    </button>
                    <button class="item-dl" onclick={() => download(item)} title={copy.assetDownload} aria-label={copy.assetDownload}>
                      <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M.5 9.9a.5.5 0 0 1 .5.5v2.5a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-2.5a.5.5 0 0 1 1 0v2.5a2 2 0 0 1-2 2H2a2 2 0 0 1-2-2v-2.5a.5.5 0 0 1 .5-.5z"/><path d="M7.646 11.854a.5.5 0 0 0 .708 0l3-3a.5.5 0 0 0-.708-.708L8.5 10.293V1.5a.5.5 0 0 0-1 0v8.793L5.354 8.146a.5.5 0 1 0-.708.708l3 3z"/></svg>
                    </button>
                  </li>
                {/each}
              </ul>
            {:else}
              <div class="main">
                <span class="icon" aria-hidden="true"><Icon name="file" size={13} /></span>
                <span class="body">
                  <span class="name">{row.name}</span>
                  <span class="meta">{assetSessionLabel(row.file.sessionId, sessionTitles)}</span>
                </span>
                <span class="size">{formatSize(row.sizeBytes)}</span>
                <span class="when">{shortDate(row.at)}</span>
                <button
                  class="del"
                  onclick={() => askToDelete(row.file.id, row.file.originalName || row.file.id, settingsData.assetsScope)}
                >{copy.libraryDelete}</button>
              </div>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  {:else}
    <!-- The whole library, organized like the @ picker: the person's files in
         one tab and the agent's in the other, each conversation a group that
         folds, with its header stuck to the top while its files scroll. One
         component for the two places, so they cannot drift apart. -->
    <p class="hint">{copy.libraryIntro}</p>
    {#if library.error}
      <p class="error">{library.error}</p>
    {/if}
    <ArtifactLibrary
      chats={library.chats}
      mode="page"
      loading={library.loading && library.chats.length === 0}
      ondownload={downloadItem}
      ondelete={deleteFromLibrary}
    />
    {#if settingsData.assetsProjects.length > 0}
      <h4 class="section-title">{copy.libraryProjects}</h4>
      <ul class="list">
        {#each settingsData.assetsProjects as project (project.slug)}
          <li class="row group">
            <button class="main" onclick={() => fetchProjectAssets(project.slug)}>
              <span class="icon" aria-hidden="true"><Icon name="folder" size={13} /></span>
              <span class="body">
                <span class="name">{project.slug}</span>
                <span class="meta">{describeProject(project, rowCopy)}</span>
              </span>
              <span class="size">{formatSize(project.sizeBytes)}</span>
              <span class="when">{shortDate(project.newestAt ?? '')}</span>
              <span class="chev" aria-hidden="true">›</span>
            </button>
          </li>
        {/each}
      </ul>
    {/if}
  {/if}

  {#if pending}
    <div class="confirm">
      <p class="what">{copy.libraryDelete} <strong>{pending.name}</strong></p>
      <p class="impact">{pending.impact}</p>
      <div class="actions">
        <button class="cancel" onclick={() => (pending = null)} disabled={busy}>{copy.cancel}</button>
        <button class="go" onclick={confirmDelete} disabled={busy}>
          {busy ? copy.assetsDeleting : copy.libraryDelete}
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

  /* A chat's files, indented under its title. Two origins, two colours: the
     model's published file and the person's upload are not the same thing. */
  .chat-items { list-style: none; margin: 0 0 4px; padding: 0 10px 0 33px; display: flex; flex-direction: column; gap: 1px; }
  .chat-item { display: flex; align-items: center; gap: 6px; border-radius: var(--r-sm); }
  .chat-item:hover { background: var(--surface); }
  .item-main {
    flex: 1; display: flex; align-items: center; gap: 8px; min-width: 0;
    background: none; border: none; color: inherit; font: inherit; text-align: left;
    padding: 3px 4px; border-radius: var(--r-sm); cursor: pointer;
  }
  .item-name { font-size: 12px; color: var(--text-2); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; flex: 1; }
  .item-size { font-size: 11px; color: var(--text-3); font-family: var(--font-mono); flex-shrink: 0; }
  .origin {
    font-size: 10px; padding: 1px 6px; border-radius: 9px; flex-shrink: 0;
    border: 1px solid var(--border); color: var(--text-3);
  }
  .origin.model { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 40%, transparent); background: color-mix(in srgb, var(--accent) 8%, transparent); }
  .origin.user { color: var(--text-2); border-color: var(--border-2); background: var(--surface); }
  .item-dl {
    background: none; border: none; color: var(--text-3); cursor: pointer;
    padding: 2px 5px; flex-shrink: 0;
  }
  .item-dl svg { width: 12px; height: 12px; }
  .item-dl:hover { color: var(--accent); }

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
  .hint { color: var(--text-3); font-size: 12px; margin: 0; }
  .section-title {
    margin: 12px 0 2px;
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--text-3);
  }
  .error { color: var(--red); font-size: 12px; margin: 4px 0; }

  /* Paths and file names have no spaces to break at, so on a phone they set
     the row width and everything after them leaves the screen. */
  .head, .crumbs, .sorts, .actions { flex-wrap: wrap; }
  .main > *, .crumbs > * { min-width: 0; }
  .crumb { overflow-wrap: anywhere; }
</style>
