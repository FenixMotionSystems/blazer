<script lang="ts">
  import { onMount } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { loadSpend, spend } from '$lib/stores/spend.svelte';
  import {
    SPEND_PERIODS,
    SPEND_VIEWS,
    formatTokens,
    periodStartDay,
    rowAmount,
    subagentAmount,
    summarize,
    summarizeSessions,
    toCsv,
    totals,
    unpricedPairs,
    type SpendPeriod,
    type SpendView,
  } from '$lib/spend';

  const copy = $derived(copyFor(app.locale));

  let period = $state<SpendPeriod>('month');
  let view = $state<SpendView>('models');

  // A conversation goes by its title, never by its id (design of 2026-09-27).
  // `key` stays the id: two conversations can share a title.
  const titles = $derived(new Map(app.chatSessions.map((s) => [s.id, s.title])));
  const rows = $derived(
    view === 'conversation'
      ? summarizeSessions(
          spend.entries,
          (id) => titles.get(id),
          copy.spendUntitled,
          spend.subagentParents,
        ).map((row) => ({ ...row, label: row.title }))
      : summarize(spend.entries, view).map((row) => ({
          ...row,
          label: row.key,
          subagent: false,
          subagentCalls: 0,
          subagentCostUsd: 0,
          subagentUnpricedCalls: 0,
          subagentSubscriptionCalls: 0,
        })),
  );
  const total = $derived(totals(spend.entries));
  /** The pairs whose missing price is a real hole, named next to the how-to
   *  (encargo 269, point 5). */
  const unpricedList = $derived(unpricedPairs(spend.entries));

  const periodLabel = $derived<Record<SpendPeriod, string>>({
    today: copy.spendPeriod_today,
    week: copy.spendPeriod_week,
    month: copy.spendPeriod_month,
    quarter: copy.spendPeriod_quarter,
    year: copy.spendPeriod_year,
    all: copy.spendPeriod_all,
  });
  const viewLabel = $derived<Record<SpendView, string>>({
    models: copy.spendView_models,
    days: copy.spendView_days,
    kinds: copy.spendView_kinds,
    providers: copy.spendView_providers,
    conversation: copy.spendView_conversation,
  });

  function pickPeriod(next: SpendPeriod) {
    if (next === period) return;
    period = next;
    void loadSpend(next);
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
    void loadSpend(period);
  });
</script>

<div class="spend">
  <div class="chips">
    {#each SPEND_PERIODS as option (option)}
      <button
        class="chip"
        class:on={option === period}
        onclick={() => pickPeriod(option)}
      >{periodLabel[option]}</button>
    {/each}
  </div>

  <div class="tabs">
    {#each SPEND_VIEWS as option (option)}
      <button
        class="tab"
        class:on={option === view}
        onclick={() => (view = option)}
      >{viewLabel[option]}</button>
    {/each}
  </div>

  {#if spend.error}
    <p class="notice warn">{copy.spendError.replace('{error}', spend.error)}</p>
  {:else if !spend.enabled && !spend.loading}
    <p class="notice">{copy.spendOff}</p>
  {:else if spend.loading && spend.entries.length === 0}
    <p class="notice">{copy.loading}</p>
  {:else if rows.length === 0}
    <p class="notice">{copy.spendEmpty}</p>
  {:else}
    <div class="total">
      <span class="total-amount">{rowAmount(total, copy.spendIncluded)}</span>
      <span class="total-detail">
        {total.calls} {copy.spendCalls.toLowerCase()} · {formatTokens(total.inputTokens)}/{formatTokens(total.outputTokens)}
      </span>
    </div>
    {#if total.unpricedCalls > 0}
      <p class="notice dim">{copy.spendUnpriced.replace('{calls}', String(total.unpricedCalls))}</p>
      {#if unpricedList.length > 0}
        <p class="notice dim">
          {copy.spendUnpricedWhich.replace('{list}', unpricedList.slice(0, 5).join(', '))}{unpricedList.length > 5
            ? ` ${copy.spendUnpricedMore.replace('{n}', String(unpricedList.length - 5))}`
            : ''}
        </p>
      {/if}
    {/if}
    {#if total.subscriptionCalls > 0}
      <p class="notice dim">{copy.spendSubscription.replace('{calls}', String(total.subscriptionCalls))}</p>
    {/if}
    {#if spend.truncated}
      <p class="notice dim">{copy.spendTruncated}</p>
    {/if}

    <table class="rows">
      <thead>
        <tr>
          <th>{viewLabel[view]}</th>
          <th class="num">{copy.spendCalls}</th>
          <th class="num">{copy.spendTokens}</th>
          <th class="num">{copy.spendCost}</th>
        </tr>
      </thead>
      <tbody>
        {#each rows as row (row.key)}
          <tr>
            <td class="key" title={row.label}>
              {row.label}
              {#if row.subagent}<span class="tag">{copy.spendSubagent}</span>{/if}
              {#if row.subagentCalls > 0}
                <span class="tag">
                  {copy.spendIncludesSubagents.replace('{amount}', subagentAmount(row, copy.spendIncluded))}
                </span>
              {/if}
            </td>
            <td class="num">{row.calls}</td>
            <td class="num">{formatTokens(row.inputTokens)}/{formatTokens(row.outputTokens)}</td>
            <td class="num amount">{rowAmount(row, copy.spendIncluded)}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}

  <div class="actions">
    <button class="action" disabled={!spend.entries.length} onclick={download}>
      {copy.spendCsv}
    </button>
    <button class="action" onclick={() => loadSpend(period)}>
      {copy.spendReload}
    </button>
  </div>
</div>

<style>
  .spend {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }
  .chips,
  .tabs {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .chip,
  .tab,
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
  .chip.on,
  .tab.on {
    color: var(--text-1);
    border-color: var(--accent);
  }
  .tab {
    border: none;
    border-bottom: 2px solid transparent;
    border-radius: 0;
    padding: 3px 6px;
  }
  .tab.on {
    border-bottom-color: var(--accent);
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
    padding: 4px 6px;
    border-bottom: 1px solid var(--border);
    color: var(--text-2);
  }
  .rows .key {
    max-width: 34ch;
    overflow-wrap: anywhere;
  }
  .tag {
    display: inline-block;
    margin: 2px 6px 0 0;
    padding: 0 5px;
    border-radius: 4px;
    background: var(--surface-2);
    color: var(--text-3);
    font-size: 11px;
  }
  .rows .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .rows .amount {
    color: var(--text-1);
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
