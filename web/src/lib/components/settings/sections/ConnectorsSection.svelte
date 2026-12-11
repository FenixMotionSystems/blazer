<script lang="ts">
  import { onMount } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import {
    askLines,
    connectorHeading,
    connectorKey,
    increaseLines,
    isMcp,
    jailWarning,
    originLabel,
    stateLabel,
    type ConnectorRow,
    type McpRow,
  } from '$lib/connectorCard';
  import { app } from '$lib/stores/app.svelte';
  import {
    conn,
    effectiveServerUrl,
    refreshCapabilities,
    serverFetch,
  } from '$lib/stores/connection.svelte';
  import {
    pieceHeading,
    pieceRestartLine,
    pieceStateWord,
    pieceTurnsOn,
    pieceWantsRestart,
    type ServerPiece,
  } from '$lib/pieces';
  import { uniqueBy } from '$lib/unique';

  const copy = $derived(copyFor(app.locale));

  /// One list: Blazer's own connectors and the MCP ones, each saying where it
  /// comes from and whether it is on (lote 4 of the 01-12 design, task 2).
  let connectors = $state<ConnectorRow[]>([]);
  let loading = $state(true);
  let loadError = $state<string | null>(null);
  let busyId = $state<string | null>(null);
  let rowErrors = $state<Record<string, string>>({});
  /** The piece whose restart is in flight, if any. */
  let retryingId = $state<string | null>(null);

  /// One row per piece, straight from the capabilities the whole app reads
  /// (design 07-12, step 2). A server older than step 1 sends none, and the
  /// block says so instead of drawing an empty table.
  const pieces = $derived<ServerPiece[]>(conn.caps.pieces ?? []);

  /** The key a row is known by: its id when it is Blazer's own, its name when
   *  it is an MCP server — with the kind in front, so a server called `mail`
   *  and the built-in `mail` are two rows and not two equal keys (07-12). */
  function rowKey(connector: ConnectorRow): string {
    return connectorKey(connector);
  }

  /** One row per connector: the server sends one array and nothing here
   *  depends on it having no repeats. The first one wins and the order is the
   *  server's. */
  function rowsFrom(raw: unknown): ConnectorRow[] {
    return Array.isArray(raw) ? uniqueBy(raw as ConnectorRow[], rowKey) : [];
  }

  /** Reads `{ error }` from a failed answer, falling back to the status code. */
  async function errorFrom(res: Response): Promise<string> {
    const data = await res.json().catch(() => ({}));
    return data?.error ?? `HTTP ${res.status}`;
  }

  async function loadConnectors() {
    loading = true;
    loadError = null;
    try {
      const res = await serverFetch(`${effectiveServerUrl()}/api/connectors`);
      if (!res.ok) throw new Error(await errorFrom(res));
      const data = await res.json();
      connectors = rowsFrom(data?.connectors);
    } catch (e) {
      connectors = [];
      loadError = e instanceof Error ? e.message : String(e);
    } finally {
      loading = false;
    }
  }

  /** The box flips in the DOM as soon as it is clicked. If the server refuses,
   *  the list keeps its old value, so the box is put back by hand to match it.
   *
   *  One request for both kinds: a native connector's switch and an MCP
   *  connector's are the same `{ enabled }`, and both answer with the whole
   *  list. Turning an MCP one on is also the yes to what it asks now, which is
   *  what clears a version that asked for more. */
  async function toggle(connector: ConnectorRow, el: HTMLInputElement) {
    const next = el.checked;
    const key = rowKey(connector);
    busyId = key;
    rowErrors = { ...rowErrors, [key]: '' };
    const path = isMcp(connector)
      ? `/api/connectors/mcp/${encodeURIComponent(connector.name)}`
      : `/api/connectors/${encodeURIComponent(connector.id)}`;
    try {
      const res = await serverFetch(`${effectiveServerUrl()}${path}`, {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ enabled: next }),
      });
      if (!res.ok) throw new Error(await errorFrom(res));
      const data = await res.json();
      connectors = Array.isArray(data?.connectors) ? rowsFrom(data.connectors) : connectors;
    } catch (e) {
      const detail = e instanceof Error ? e.message : String(e);
      const words = isMcp(connector) ? copy.connectorsMcpSaveError : copy.connectorsSaveError;
      rowErrors = { ...rowErrors, [key]: `${words}: ${detail}` };
    } finally {
      busyId = null;
      const current = connectors.find((row) => rowKey(row) === key);
      el.checked = current ? current.enabled : connector.enabled;
    }
  }

  function mcpRows(): McpRow[] {
    return connectors.filter((row): row is McpRow => isMcp(row));
  }

  /// Decision f: ask the piece's supervisor to bring it back. The answer is
  /// the server's own snapshot, so the flags are re-read afterwards instead of
  /// patched here — one writer of `conn.caps`, and the row that lands is the
  /// one the server stored, not a guess about what it did.
  async function retryPiece(piece: ServerPiece) {
    retryingId = piece.id;
    rowErrors = { ...rowErrors, [piece.id]: '' };
    try {
      const res = await serverFetch(
        `${effectiveServerUrl()}/api/pieces/${encodeURIComponent(piece.id)}/restart`,
        { method: 'POST' },
      );
      if (!res.ok) throw new Error(await errorFrom(res));
      await refreshCapabilities();
    } catch (e) {
      const detail = e instanceof Error ? e.message : String(e);
      rowErrors = { ...rowErrors, [piece.id]: `${copy.piecesRetryError}: ${detail}` };
    } finally {
      retryingId = null;
    }
  }

  /// The state is the one the server saw when it asked, and it says when: a
  /// row from ten minutes ago is not a claim about now.
  function checkedAt(piece: ServerPiece): string {
    if (!piece.checkedAt) return '';
    const when = new Date(piece.checkedAt);
    if (Number.isNaN(when.getTime())) return '';
    return when.toLocaleTimeString(app.locale, { hour: '2-digit', minute: '2-digit' });
  }

  /** Fluent-style `{ $name }` filling, as `$lib/i18n` and the TUI write it. */
  function fill(template: string, values: Record<string, string>): string {
    let out = template ?? '';
    for (const [key, value] of Object.entries(values)) {
      out = out.split(`{ $${key} }`).join(value);
    }
    return out;
  }

  onMount(() => {
    void loadConnectors();
    // The pane asks again on purpose: a piece that fell ten minutes ago must
    // not read as on because the tab was open when it was.
    void refreshCapabilities();
  });
</script>

<section class="card">
  <!-- The server's pieces first: a screen below depends on them, and a piece
       that is down is the reason the rest of this tab cannot do its job
       (design 07-12, §5 step 2). -->
  <div class="card-label">{copy.piecesTitle}</div>
  <p class="hint-box" style="margin:0">{copy.piecesIntro}</p>

  {#if pieces.length === 0}
    <div class="hint-box" style="font-style:italic;color:var(--text-3)">{copy.piecesEmpty}</div>
  {:else}
    <ul class="cx-list">
      {#each pieces as piece (piece.id)}
        <li class="cx-row">
          <div class="cx-main">
            <div class="cx-name">
              {pieceHeading(piece, app.locale)}
              <span class="cx-state" class:down={piece.state === 'broken' || piece.state === 'no_key'}>
                {pieceStateWord(piece, copy as Record<string, string>)}
              </span>
            </div>
            <div class="cx-desc">
              {pieceTurnsOn(piece, copy as Record<string, string>)}
            </div>
            {#if piece.reason}
              <div class="cx-tools">{piece.reason}</div>
            {/if}
            {#if piece.address}
              <div class="cx-tools">
                {fill(copy.piecesAddress as string, { url: piece.address })}
                {#if checkedAt(piece)}· {fill(copy.piecesCheckedAt as string, { time: checkedAt(piece) })}{/if}
              </div>
            {/if}
            {#if pieceRestartLine(piece, copy as Record<string, string>)}
              <div class="cx-tools">{pieceRestartLine(piece, copy as Record<string, string>)}</div>
            {/if}
            {#if pieceWantsRestart(piece)}
              <button
                class="cx-retry"
                disabled={retryingId !== null}
                onclick={() => retryPiece(piece)}
              >
                {retryingId === piece.id ? copy.piecesRetrying : copy.piecesRetry}
              </button>
            {:else if piece.state === 'broken'}
              <div class="cx-error">
                {fill(copy.piecesRestartUnavailable as string, { env: piece.restartEnv })}
              </div>
            {/if}
            {#if rowErrors[piece.id]}
              <div class="cx-error">{rowErrors[piece.id]}</div>
            {/if}
          </div>
        </li>
      {/each}
    </ul>
  {/if}

  <div class="card-label" style="margin-top:18px">{copy.connectorsTab}</div>
  <p class="hint-box" style="margin:0">{copy.connectorsIntro}</p>

  {#if loading}
    <div class="hint-box">{copy.connectorsLoading}</div>
  {:else if loadError}
    <div class="hint-box" style="color:var(--red)">{copy.connectorsLoadError}: {loadError}</div>
  {:else if connectors.length === 0}
    <div class="hint-box" style="font-style:italic;color:var(--text-3)">{copy.connectorsEmpty}</div>
  {:else}
    <ul class="cx-list">
      {#each connectors as connector (rowKey(connector))}
        <li class="cx-row">
          <div class="cx-main">
            <div class="cx-name">
              {isMcp(connector) ? connectorHeading(connector, app.locale) : connector.name}
            </div>
            <div class="cx-desc">
              {#if isMcp(connector)}
                {originLabel(connector, copy as Record<string, string>)}
                · {stateLabel(connector, copy as Record<string, string>)}
              {:else}
                {(copy as Record<string, string>)[`connectorDesc_${connector.id}`] ?? connector.description}
              {/if}
            </div>
            <div class="cx-tools">
              {#if isMcp(connector)}
                {(connector.tools ?? []).join(' · ')}
              {:else}
                {connector.tools.join(' · ')}
              {/if}
            </div>
            {#if !isMcp(connector)}
              <!-- Decisions of 11-12, questions 26.1 and 26.4: where this one
                   runs, what it needs there, and what it found of that. The
                   web is always the server's own surface, so "runs on the
                   server" is the truth here and the TUI says the other half. -->
              <div class="cx-tools">{copy.connectorsWhereServer}</div>
              <div class="cx-desc">
                {fill(copy.connectorsNeeds as string, {
                  needs:
                    (copy as Record<string, string>)[`connectorNeeds_${connector.id}`] ??
                    connector.description,
                })}
              </div>
              {#if connector.found}
                <div class="cx-tools">
                  {fill(copy.connectorsFound as string, { detail: connector.found })}
                </div>
              {:else if connector.missing}
                <div class="cx-tools">
                  {fill(copy.connectorsMissing as string, { detail: connector.missing })}
                </div>
              {/if}
              {#if connector.id === 'figma'}
                <!-- Question 27.3: Figma's own MCP does not connect today, so
                     the card says it and offers the ways out. -->
                <div class="cx-tools">{copy.connectorFigmaMcp}</div>
              {/if}
            {/if}
            {#if isMcp(connector)}
              {#each askLines(connector, copy as Record<string, string>) as line}
                <div class="cx-tools">{line}</div>
              {/each}
              {#each increaseLines(connector, copy as Record<string, string>) as line}
                <div class="cx-error">{line}</div>
              {/each}
            {:else if connector.available === false}
              <div class="cx-error">{copy.connectorsUnavailable}</div>
            {/if}
            {#if rowErrors[rowKey(connector)]}
              <div class="cx-error">{rowErrors[rowKey(connector)]}</div>
            {/if}
          </div>
          <label class="cx-switch" class:busy={busyId === rowKey(connector)}>
            <!-- A switch per connector, never a form: the label above reads
                 like a username to a password manager, so the box is named
                 after its connector and every manager is told to stay out
                 (see passwordManagers.test.ts). -->
            <input
              type="checkbox"
              name={`connector-${rowKey(connector)}`}
              role="switch"
              aria-label={isMcp(connector) ? connectorHeading(connector, app.locale) : connector.name}
              autocomplete="off"
              data-1p-ignore="true"
              data-lpignore="true"
              data-bwignore="true"
              data-protonpass-ignore="true"
              checked={connector.enabled}
              disabled={busyId !== null || (!isMcp(connector) && connector.available === false)}
              onchange={(e) => toggle(connector, e.currentTarget)}
            />
            <span class="cx-track" aria-hidden="true"><span class="cx-knob"></span></span>
          </label>
        </li>
      {/each}
    </ul>
    {#if jailWarning(mcpRows(), copy as Record<string, string>)}
      <div class="hint-box" style="color:var(--text-3)">
        {jailWarning(mcpRows(), copy as Record<string, string>)}
      </div>
    {/if}
  {/if}
</section>

<style>
  .cx-list { list-style: none; margin: 4px 0 0; padding: 0; display: flex; flex-direction: column; }
  /* Rows with a hairline between them, like every other setting. */
  .cx-row {
    display: flex; align-items: center; gap: 14px;
    padding: 12px 0;
    border-bottom: 1px solid var(--border);
  }
  .cx-row:last-child { border-bottom: none; }
  .cx-main { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 3px; }
  .cx-name { font-size: 13.5px; font-weight: 600; color: var(--text); }
  .cx-desc { font-size: 12.5px; color: var(--text-2); line-height: 1.4; }
  .cx-tools { font-size: 11px; color: var(--text-3); }
  .cx-error { font-size: 12px; color: var(--red); margin-top: 2px; }
  .cx-state {
    margin-left: 8px; padding: 1px 7px; border-radius: 999px;
    font-size: 10.5px; font-weight: 600; letter-spacing: 0.02em;
    color: var(--text-2); background: var(--surface-2, var(--border));
  }
  .cx-state.down { color: var(--red); }
  .cx-retry {
    align-self: flex-start; margin-top: 6px; padding: 3px 10px;
    font-size: 12px; font-weight: 600; cursor: pointer;
    color: var(--text); background: transparent;
    border: 1px solid var(--border-2); border-radius: 6px;
  }
  .cx-retry:hover:not(:disabled) { border-color: var(--accent); color: var(--accent); }
  .cx-retry:disabled { opacity: 0.6; cursor: progress; }

  .cx-switch { position: relative; display: inline-flex; flex-shrink: 0; cursor: pointer; }
  .cx-switch input {
    position: absolute; opacity: 0; width: 0; height: 0; margin: 0;
  }
  .cx-track {
    position: relative; width: 36px; height: 20px; border-radius: 999px;
    background: var(--border-2); transition: background 0.15s ease;
  }
  .cx-knob {
    position: absolute; top: 2px; left: 2px; width: 16px; height: 16px;
    border-radius: 50%; background: var(--text); transition: transform 0.15s ease;
  }
  .cx-switch input:checked + .cx-track { background: var(--accent); }
  .cx-switch input:checked + .cx-track .cx-knob { transform: translateX(16px); }
  .cx-switch input:focus-visible + .cx-track { outline: 2px solid var(--accent); outline-offset: 2px; }
  .cx-switch input:disabled + .cx-track { opacity: 0.5; }
  .cx-switch.busy { cursor: progress; }
</style>
