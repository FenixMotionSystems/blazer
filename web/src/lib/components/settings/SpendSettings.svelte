<script lang="ts">
  import { onMount } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { loadSpend, spend } from '$lib/stores/spend.svelte';
  import {
    SPEND_PERIODS,
    formatTokens,
    periodStartDay,
    rowAmount,
    summarize,
    summarizeSessions,
    toCsv,
    totals,
    type SpendPeriod,
  } from '$lib/spend';

  const copy = $derived(copyFor(app.locale));

  let period = $state<SpendPeriod>('month');
  // Which conversation is open, by the id the ledger stamped — the label the
  // reader sees is always its title.
  let openSession = $state<string | null>(null);

  const titles = $derived(new Map(app.chatSessions.map((s) => [s.id, s.title])));
  const sessions = $derived(
    summarizeSessions(spend.entries, (id) => titles.get(id), copy.spendUntitled),
  );
  const total = $derived(totals(spend.entries));
  const openRows = $derived(
    openSession
      ? summarize(
          spend.entries.filter((entry) => entry.session_id === openSession),
          'models',
        )
      : [],
  );

  const periodLabel = $derived<Record<SpendPeriod, string>>({
    today: copy.spendPeriod_today,
    week: copy.spendPeriod_week,
    month: copy.spendPeriod_month,
    quarter: copy.spendPeriod_quarter,
    year: copy.spendPeriod_year,
    all: copy.spendPeriod_all,
  });

  function pickPeriod(next: SpendPeriod) {
    if (next === period) return;
    period = next;
    openSession = null;
    void loadSpend(periodStartDay(next));
  }

  function toggleSession(id: string) {
    openSession = openSession === id ? null : id;
  }

  function download() {
    const csv = toCsv(spend.entries);
    const url = URL.createObjectURL(new Blob([csv], { type: 'text/csv;charset=utf-8' }));
    const link = document.createElement('a');
    link.href = url;
    link.download = `blazer-gasto-${periodStartDay(period)}.csv`;
    link.click();
    URL.revokeObjectURL(url);
  }

  onMount(() => {
    void loadSpend(periodStartDay(period));
  });
</script>

<div class="costs">
  <div class="chips">
    {#each SPEND_PERIODS as option (option)}
      <button class="chip" class:on={option === period} onclick={() => pickPeriod(option)}>
        {periodLabel[option]}
      </button>
    {/each}
  </div>

  {#if spend.error}
    <p class="notice warn">{copy.spendError.replace('{error}', spend.error)}</p>
  {:else if !spend.enabled && !spend.loading}
    <p class="notice">{copy.spendOff}</p>
  {:else if spend.loading && spend.entries.length === 0}
    <p class="notice">{copy.loading}</p>
  {:else if sessions.length === 0}
    <p class="notice">{copy.spendEmpty}</p>
  {:else}
    <div class="total">
      <span class="total-amount">{rowAmount(total)}</span>
      <span class="total-detail">
        {total.calls} {copy.spendCalls.toLowerCase()} · {sessions.length}
        {copy.spendConversations.toLowerCase()} · {formatTokens(total.inputTokens)}/{formatTokens(total.outputTokens)}
      </span>
    </div>
    {#if total.unpricedCalls > 0}
      <p class="notice dim">{copy.spendUnpriced.replace('{calls}', String(total.unpricedCalls))}</p>
    {/if}
    {#if spend.truncated}
      <p class="notice dim">{copy.spendTruncated}</p>
    {/if}

    <table class="rows">
      <thead>
        <tr>
          <th>{copy.spendConversations}</th>
          <th class="num">{copy.spendCalls}</th>
          <th class="num">{copy.spendTokens}</th>
          <th class="num">{copy.spendCost}</th>
        </tr>
      </thead>
      <tbody>
        {#each sessions as session (session.sessionId)}
          <tr
            class="session-row"
            class:open={openSession === session.sessionId}
            onclick={() => toggleSession(session.sessionId)}
          >
            <td class="key" title={session.title}>
              <span class="caret">{openSession === session.sessionId ? '▾' : '▸'}</span>
              {session.title}
              {#if session.subagent}<span class="tag">{copy.spendSubagent}</span>{/if}
            </td>
            <td class="num">{session.calls}</td>
            <td class="num">{formatTokens(session.inputTokens)}/{formatTokens(session.outputTokens)}</td>
            <td class="num amount">{rowAmount(session)}</td>
          </tr>
          {#if openSession === session.sessionId}
            <tr class="detail">
              <td colspan="4">
                <table class="inner">
                  <tbody>
                    {#each openRows as row (row.key)}
                      <tr>
                        <td class="key">{row.key}</td>
                        <td class="num">{row.calls}</td>
                        <td class="num">{rowAmount(row)}</td>
                      </tr>
                    {/each}
                  </tbody>
                </table>
              </td>
            </tr>
          {/if}
        {/each}
      </tbody>
    </table>
  {/if}

  <div class="actions">
    <button class="action" disabled={!spend.entries.length} onclick={download}>
      {copy.spendCsv}
    </button>
    <button class="action" onclick={() => loadSpend(periodStartDay(period))}>
      {copy.spendReload}
    </button>
  </div>
</div>

<style>
  .costs {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .chip,
  .action {
    font: inherit;
    font-size: 12px;
    color: var(--text-3);
    background: transparent;
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 3px 9px;
    cursor: pointer;
  }
  .chip.on {
    color: var(--text-1);
    border-color: var(--accent);
  }
  .total {
    display: flex;
    align-items: baseline;
    gap: 10px;
  }
  .total-amount {
    font-size: 20px;
    font-variant-numeric: tabular-nums;
    color: var(--text-1);
  }
  .total-detail {
    font-size: 12px;
    color: var(--text-3);
    font-variant-numeric: tabular-nums;
  }
  .notice {
    margin: 0;
    font-size: 12px;
    color: var(--text-3);
  }
  .notice.warn {
    color: var(--warning, #d08770);
  }
  .rows {
    width: 100%;
    border-collapse: collapse;
    font-size: 12px;
  }
  .rows th {
    text-align: left;
    font-weight: 500;
    color: var(--text-3);
    border-bottom: 1px solid var(--border);
    padding: 4px 6px;
  }
  .rows td {
    padding: 5px 6px;
    border-bottom: 1px solid var(--border);
    color: var(--text-2);
  }
  .session-row {
    cursor: pointer;
  }
  .session-row:hover td,
  .session-row.open td {
    color: var(--text-1);
  }
  .rows .key {
    max-width: 40ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .rows .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .rows .amount {
    color: var(--text-1);
  }
  .caret {
    display: inline-block;
    width: 1ch;
    color: var(--text-3);
  }
  .tag {
    margin-left: 6px;
    padding: 0 5px;
    border-radius: 4px;
    background: var(--surface-2);
    color: var(--text-3);
    font-size: 11px;
  }
  .detail td {
    padding: 0 6px 6px 22px;
    border-bottom: 1px solid var(--border);
  }
  .inner {
    width: 100%;
    border-collapse: collapse;
  }
  .inner td {
    padding: 2px 6px;
    border: none;
    color: var(--text-3);
  }
  .actions {
    display: flex;
    gap: 8px;
    justify-content: flex-end;
  }
  .action:disabled {
    opacity: 0.45;
    cursor: default;
  }
</style>
