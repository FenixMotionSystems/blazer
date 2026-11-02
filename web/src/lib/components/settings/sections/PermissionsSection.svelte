<script lang="ts">
  import { onMount } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { effectiveServerUrl, serverFetch } from '$lib/stores/connection.svelte';

  type Kind = 'deny' | 'ask' | 'allow';
  type Rules = Record<Kind, string[]>;

  const copy = $derived(copyFor(app.locale));
  const KINDS: Kind[] = ['deny', 'ask', 'allow'];
  const label = (kind: Kind) =>
    kind === 'deny' ? copy.permissionsDeny : kind === 'ask' ? copy.permissionsAsk : copy.permissionsAllow;

  let rules = $state<Rules>({ deny: [], ask: [], allow: [] });
  let loading = $state(true);
  let loadError = $state<string | null>(null);
  let saveError = $state<string | null>(null);
  let busy = $state(false);
  let newKind = $state<Kind>('ask');
  let newRule = $state('');

  async function errorFrom(res: Response): Promise<string> {
    const data = await res.json().catch(() => ({}));
    return data?.error ?? `HTTP ${res.status}`;
  }

  function take(data: any) {
    rules = {
      deny: Array.isArray(data?.deny) ? data.deny : [],
      ask: Array.isArray(data?.ask) ? data.ask : [],
      allow: Array.isArray(data?.allow) ? data.allow : [],
    };
  }

  async function load() {
    loading = true;
    loadError = null;
    try {
      const res = await serverFetch(`${effectiveServerUrl()}/api/permissions`);
      if (!res.ok) throw new Error(await errorFrom(res));
      take(await res.json());
    } catch (e) {
      loadError = e instanceof Error ? e.message : String(e);
    } finally {
      loading = false;
    }
  }

  async function send(method: 'POST' | 'DELETE', body: object): Promise<boolean> {
    busy = true;
    saveError = null;
    try {
      const res = await serverFetch(`${effectiveServerUrl()}/api/permissions`, {
        method,
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(body),
      });
      if (!res.ok) throw new Error(await errorFrom(res));
      take(await res.json());
      return true;
    } catch (e) {
      saveError = `${copy.permissionsSaveError}: ${e instanceof Error ? e.message : String(e)}`;
      return false;
    } finally {
      busy = false;
    }
  }

  async function add(event: SubmitEvent) {
    event.preventDefault();
    const rule = newRule.trim();
    if (!rule) return;
    if (await send('POST', { kind: newKind, rule })) newRule = '';
  }

  onMount(load);
</script>

<section class="card">
  <div class="card-label">{copy.permissionsTab}</div>
  <p class="hint-box" style="margin:0">{copy.permissionsIntro}</p>

  {#if loading}
    <div class="hint-box">{copy.connectorsLoading}</div>
  {:else if loadError}
    <div class="hint-box" style="color:var(--red)">{copy.permissionsLoadError}: {loadError}</div>
  {:else}
    <form class="pm-add" onsubmit={add}>
      <select bind:value={newKind} disabled={busy} aria-label={copy.permissionsTab}>
        {#each KINDS as kind}
          <option value={kind}>{label(kind)}</option>
        {/each}
      </select>
      <input
        type="text"
        bind:value={newRule}
        placeholder={copy.permissionsPlaceholder}
        spellcheck="false"
        autocomplete="off"
        disabled={busy}
      />
      <button type="submit" disabled={busy || !newRule.trim()}>{copy.permissionsAdd}</button>
    </form>
    {#if saveError}
      <div class="pm-error">{saveError}</div>
    {/if}

    {#each KINDS as kind}
      <div class="pm-group">
        <div class="pm-title pm-{kind}">{label(kind)}</div>
        {#if rules[kind].length === 0}
          <div class="pm-empty">{copy.permissionsNone}</div>
        {:else}
          <ul class="pm-list">
            {#each rules[kind] as rule (rule)}
              <li class="pm-row">
                <code>{rule}</code>
                <button
                  type="button"
                  class="pm-remove"
                  disabled={busy}
                  onclick={() => send('DELETE', { rule })}
                  aria-label={`${copy.permissionsRemove} ${rule}`}
                >{copy.permissionsRemove}</button>
              </li>
            {/each}
          </ul>
        {/if}
      </div>
    {/each}
    <p class="pm-note">{copy.permissionsProjectNote}</p>
  {/if}
</section>

<style>
  .pm-add { display: flex; gap: 8px; margin-top: 12px; flex-wrap: wrap; }
  .pm-add select, .pm-add input, .pm-add button {
    font: inherit; font-size: 13px; padding: 7px 10px; border-radius: 8px;
    border: 1px solid var(--border); background: var(--surface); color: var(--text);
  }
  .pm-add input { flex: 1; min-width: 160px; font-family: var(--font-mono, monospace); }
  .pm-add button { cursor: pointer; background: var(--accent); color: var(--bg, #fff); border-color: transparent; }
  .pm-add button:disabled { opacity: 0.5; cursor: default; }
  .pm-error { font-size: 12px; color: var(--red); margin-top: 6px; }
  .pm-group { margin-top: 14px; }
  .pm-title { font-size: 12px; font-weight: 600; text-transform: uppercase; letter-spacing: 0.04em; color: var(--text-2); }
  .pm-title.pm-deny { color: var(--red); }
  .pm-empty { font-size: 12.5px; color: var(--text-3); font-style: italic; margin-top: 4px; }
  .pm-list { list-style: none; margin: 6px 0 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
  .pm-row {
    display: flex; align-items: center; gap: 10px; padding: 7px 11px;
    border: 1px solid var(--border); border-radius: 8px; background: var(--surface);
  }
  .pm-row code { flex: 1; min-width: 0; overflow-wrap: anywhere; font-size: 12.5px; color: var(--text); }
  .pm-remove {
    font: inherit; font-size: 12px; padding: 3px 9px; border-radius: 6px; cursor: pointer;
    border: 1px solid var(--border); background: transparent; color: var(--text-2);
  }
  .pm-remove:hover:not(:disabled) { color: var(--red); border-color: var(--red); }
  .pm-note { font-size: 12px; color: var(--text-3); margin: 14px 0 0; }
</style>
