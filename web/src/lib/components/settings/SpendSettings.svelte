<script lang="ts">
  import { onMount } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { accounts, loadAccounts, loadSpend, spend } from '$lib/stores/spend.svelte';
  import {
    SPEND_PERIODS,
    accountSay,
    formatTokens,
    formatUsd,
    periodStartDay,
    rowAmount,
    subagentAmount,
    sessionBreakdown,
    summarize,
    summarizeSessions,
    toCsv,
    totals,
    unpricedPairs,
    type AccountRow,
    type SpendPeriod,
  } from '$lib/spend';

  const copy = $derived(copyFor(app.locale));

  let period = $state<SpendPeriod>('month');
  // Which conversation is open, by the id the ledger stamped — the label the
  // reader sees is always its title.
  let openSession = $state<string | null>(null);

  const titles = $derived(new Map(app.chatSessions.map((s) => [s.id, s.title])));
  const sessions = $derived(
    summarizeSessions(
      spend.entries,
      (id) => titles.get(id),
      copy.spendUntitled,
      spend.subagentParents,
    ),
  );
  const total = $derived(totals(spend.entries));
  /** The pairs whose missing price is a real hole, so the screen can name
   *  them next to the how-to (encargo 269, point 5). Known zeros — local,
   *  subscription, `:free` — are not holes and are never listed. */
  const unpricedList = $derived(unpricedPairs(spend.entries));
  const breakdown = $derived(
    openSession ? sessionBreakdown(spend.entries, spend.subagentParents, openSession) : null,
  );

  /** What the period recorded for each provider, by the ledger's own rule. */
  const byProvider = $derived(new Map(summarize(spend.entries, 'providers').map((row) => [row.key, row])));

  /** The figure a balance row shows for «spent»: none when it spent nothing. */
  function spentBy(provider: string): string {
    const row = byProvider.get(provider);
    return row ? rowAmount(row, copy.spendIncluded) : '—';
  }

  /** What one account says, in the reader's language, and its tone. */
  function say(row: AccountRow): { text: string; tone: 'ok' | 'dim' | 'warn' | 'error' } {
    const answer = accountSay(row);
    switch (answer.kind) {
      case 'left': {
        const parts = [copy.spendBalanceLeft.replace('{amount}', formatUsd(answer.amount))];
        if (answer.note) parts.push(answer.note);
        return { text: parts.join(' · '), tone: 'ok' };
      }
      case 'note':
        return { text: answer.note, tone: 'ok' };
      case 'words': {
        const words = {
          notPublished: copy.spendBalanceNotPublished,
          noKey: copy.spendBalanceNoKey,
          needsAdminKey: copy.spendBalanceNeedsAdminKey,
          asking: copy.spendBalanceAsking,
        };
        const tone = answer.word === 'needsAdminKey' || answer.word === 'asking' ? 'warn' : 'dim';
        return { text: words[answer.word], tone };
      }
      case 'failed':
        return { text: copy.spendBalanceFailed.replace('{why}', answer.why), tone: 'error' };
      case 'unknown':
        return { text: answer.state, tone: 'dim' };
    }
  }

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
    void loadSpend(next);
  }

  function toggleSession(id: string) {
    openSession = openSession === id ? null : id;
  }

  function download() {
    const csv = toCsv(spend.entries);
    const url = URL.createObjectURL(new Blob([csv], { type: 'text/csv;charset=utf-8' }));
    const link = document.createElement('a');
    link.href = url;
    link.download = copy.spendCsvName.replace('{date}', periodStartDay(period));
    link.click();
    URL.revokeObjectURL(url);
  }

  onMount(() => {
    void loadSpend(period);
    void loadAccounts();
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
      <span class="total-amount">{rowAmount(total, copy.spendIncluded)}</span>
      <span class="total-detail">
        {total.calls} {copy.spendCalls.toLowerCase()} · {sessions.length}
        {copy.spendConversations.toLowerCase()} · {formatTokens(total.inputTokens)}/{formatTokens(total.outputTokens)}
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
              <span class="title">{session.title}</span>
              {#if session.subagent}<span class="tag">{copy.spendSubagent}</span>{/if}
              {#if session.subagentCalls > 0}
                <span class="tag">
                  {copy.spendIncludesSubagents.replace('{amount}', subagentAmount(session, copy.spendIncluded))}
                </span>
              {/if}
            </td>
            <td class="num">{session.calls}</td>
            <td class="num">{formatTokens(session.inputTokens)}/{formatTokens(session.outputTokens)}</td>
            <td class="num amount">{rowAmount(session, copy.spendIncluded)}</td>
          </tr>
          {#if openSession === session.sessionId}
            <tr class="detail">
              <td colspan="4">
                <table class="inner">
                  <tbody>
                    {#if breakdown && breakdown.subagentTotal.calls > 0}
                      <tr class="part">
                        <td class="key">{copy.spendConversationOwn}</td>
                        <td class="num">{breakdown.ownTotal.calls}</td>
                        <td class="num">{rowAmount(breakdown.ownTotal, copy.spendIncluded)}</td>
                      </tr>
                    {/if}
                    {#each breakdown?.own ?? [] as row (row.key)}
                      <tr>
                        <td class="key">{row.key}</td>
                        <td class="num">{row.calls}</td>
                        <td class="num">{rowAmount(row, copy.spendIncluded)}</td>
                      </tr>
                    {/each}
                    {#if breakdown && breakdown.subagentTotal.calls > 0}
                      <tr class="part">
                        <td class="key">{copy.spendSubagents}</td>
                        <td class="num">{breakdown.subagentTotal.calls}</td>
                        <td class="num">{rowAmount(breakdown.subagentTotal, copy.spendIncluded)}</td>
                      </tr>
                      {#each breakdown.subagents as row (row.key)}
                        <tr>
                          <td class="key">{row.key}</td>
                          <td class="num">{row.calls}</td>
                          <td class="num">{rowAmount(row, copy.spendIncluded)}</td>
                        </tr>
                      {/each}
                    {/if}
                  </tbody>
                </table>
              </td>
            </tr>
          {/if}
        {/each}
      </tbody>
    </table>
  {/if}

  <!-- What is left in each account, as the server read it. Asked when this
       screen opens, once, and again only when the person says so: a balance is
       a request to somebody else's service, made with keys only the server
       holds. -->
  <div class="balances">
    <div class="balances-head">
      <span class="card-label">{copy.spendBalancesTitle}</span>
      <button class="action" disabled={accounts.loading} onclick={() => loadAccounts()}>
        {copy.spendBalanceAsk}
      </button>
    </div>
    <p class="notice dim">{copy.spendBalancesIntro}</p>
    {#if accounts.error}
      <p class="notice warn">{copy.spendBalanceError.replace('{error}', accounts.error)}</p>
    {:else if accounts.rows.length === 0}
      <p class="notice dim">{accounts.loading ? copy.spendBalanceAsking : copy.spendBalanceNone}</p>
    {:else}
      <table class="rows">
        <thead>
          <tr>
            <th>{copy.spendBalanceProvider}</th>
            <th class="num">{copy.spendBalanceSpent}</th>
            <th>{copy.spendBalancesTitle}</th>
          </tr>
        </thead>
        <tbody>
          {#each accounts.rows as row (row.provider)}
            {@const answer = say(row)}
            <tr>
              <td class="key">{row.provider}</td>
              <td class="num">{spentBy(row.provider)}</td>
              <td class={`say ${answer.tone}`}>{answer.text}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    {/if}
  </div>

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
    max-width: 52ch;
    white-space: nowrap;
  }
  @media (max-width: 640px) {
    .rows .key {
      max-width: none;
      white-space: normal;
      overflow-wrap: anywhere;
    }
    .rows .title {
      display: inline;
      max-width: none;
    }
    .tag {
      display: inline-block;
      margin-top: 2px;
    }
    .detail td {
      padding-left: 6px;
    }
  }
  .inner .key {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .rows .title {
    display: inline-block;
    max-width: 34ch;
    overflow: hidden;
    text-overflow: ellipsis;
    vertical-align: bottom;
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
  .inner .part td {
    color: var(--text-2);
    padding-top: 6px;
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
  .balances {
    display: flex;
    flex-direction: column;
    gap: 8px;
    border-top: 1px solid var(--border);
    padding-top: 10px;
  }
  .balances-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .say.ok {
    color: var(--text-1);
  }
  .say.warn {
    color: var(--warning, #d08770);
  }
  .say.error {
    color: var(--error, #bf616a);
  }
  .say.dim {
    color: var(--text-3);
  }
</style>
