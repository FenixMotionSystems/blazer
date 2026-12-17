<script lang="ts">
  // Lote 241 — the four views of a research document: Plan · Reasoning ·
  // Sources · Report. Gemini separates them; a single markdown stream lost
  // the journey the moment the report landed. The card rides the canvas
  // snapshot (`snapshot.research`); `snapshot.content` stays the markdown
  // «Código», copy and download use, and the report view renders it so the
  // section index and the PDF export keep working on the report.
  import type { CanvasSnapshot, ResearchCardData, ResearchPhase, ResearchSource } from '$lib/types';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { renderInlineMarkdown } from '$lib/markdown';
  import { researchPhaseLabel } from '$lib/researchCard';
  import CanvasPreview from '$lib/components/canvas/CanvasPreview.svelte';

  let {
    snapshot,
    isStreaming = false,
    onSectionChange,
  }: {
    snapshot: CanvasSnapshot;
    isStreaming?: boolean;
    onSectionChange?: (id: string) => void;
  } = $props();

  const card = $derived(snapshot.research as ResearchCardData);
  const copy = $derived(copyFor(app.locale));

  type Tab = 'plan' | 'reasoning' | 'sources' | 'report';
  const TABS: Tab[] = ['plan', 'reasoning', 'sources', 'report'];

  const reportReady = $derived(Boolean(card.reportMarkdown?.trim()));
  const enabledTabs = $derived(TABS.filter((t) => t !== 'report' || reportReady));

  function defaultTabFor(state: string, ready: boolean): Tab {
    if (state === 'done') return ready ? 'report' : 'reasoning';
    if (state === 'running') return 'reasoning';
    return 'plan';
  }

  let tablistEl = $state<HTMLDivElement | null>(null);
  let reportPreview = $state<CanvasPreview | null>(null);
  let expandedPhases = $state<Set<number>>(new Set());

  // The person's pick, and the state it was made in. The effective tab is
  // DERIVED, not stored: the initial tab follows the run's state from the
  // first paint, a pick is respected while the state stays the same, and
  // arriving at done always lands on the report — with no effect racing a
  // frame behind.
  let pickedTab = $state<Tab | null>(null);
  let pickedState = $state<string | null>(null);
  const tab = $derived.by<Tab>(() => {
    const state = card.state;
    if (pickedTab !== null && pickedState === state) return pickedTab;
    return defaultTabFor(state, reportReady);
  });

  function select(next: Tab): void {
    if (!enabledTabs.includes(next)) return;
    pickedTab = next;
    pickedState = card.state;
  }

  function onTabKeydown(event: KeyboardEvent): void {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    const list = enabledTabs;
    const index = list.indexOf(tab);
    const next =
      event.key === 'ArrowRight'
        ? list[(index + 1) % list.length]
        : list[(index - 1 + list.length) % list.length];
    select(next);
    tablistEl?.querySelector<HTMLButtonElement>(`[data-tab="${next}"]`)?.focus();
  }

  function tabLabel(t: Tab): string {
    switch (t) {
      case 'plan': return copy.researchTabPlan;
      case 'reasoning': return copy.researchTabReasoning;
      case 'sources': return copy.researchTabSources;
      case 'report': return copy.researchTabReport;
    }
  }

  /** The PDF export and the section index always work on the REPORT,
   *  whichever tab is showing. The report's preview stays mounted (hidden
   *  when another tab is active) so the call never races its debounced
   *  render — a print that fired into a half-rendered frame would produce a
   *  blank page. */
  export function printPreview(): void {
    select('report');
    reportPreview?.printPreview();
  }

  export function scrollToSection(id: string): void {
    select('report');
    reportPreview?.scrollToSection(id);
  }

  function fmtElapsed(sec: number): string {
    const m = Math.floor(sec / 60);
    const s = sec % 60;
    return m > 0 ? `${m}m ${s}s` : `${s}s`;
  }

  // ---- Plan ----
  const stepsDone = $derived(card.steps.filter((s) => s.done).length);
  const stepsProgress = $derived(
    copy.researchStepsProgress
      .replace('{done}', String(stepsDone))
      .replace('{total}', String(card.steps.length))
  );
  const planMarkdown = $derived.by(() => {
    const plan = card.planMarkdown?.trim();
    if (plan) return plan;
    if (card.steps.length > 0) {
      return card.steps.map((s) => `- [${s.done ? 'x' : ' '}] ${s.text}`).join('\n');
    }
    return '';
  });

  // ---- Sources ----
  interface SourceView {
    n: number;
    url: string;
    title: string;
    domain: string;
    initial: string;
    hue: number;
    isLink: boolean;
  }

  /** No favicon is fetched from anywhere: a request to a third site would
   *  tell it what is being investigated. The site's initial on a coloured
   *  square says the same thing without phoning home. Only http:/https: urls
   *  become links — a `javascript:` "source" is text, never an anchor. */
  function sourceView(source: ResearchSource): SourceView {
    let domain = '';
    let isLink = false;
    try {
      const url = new URL(source.url);
      isLink = url.protocol === 'http:' || url.protocol === 'https:';
      domain = url.hostname.replace(/^www\./, '');
    } catch {
      domain = '';
    }
    if (!domain) domain = source.url;
    let hue = 0;
    for (const ch of domain) hue = (hue * 31 + ch.charCodeAt(0)) % 360;
    return {
      n: source.n,
      url: source.url,
      title: source.title?.trim() || domain,
      domain,
      initial: (domain[0] ?? '?').toUpperCase(),
      hue,
      isLink,
    };
  }

  const sourceViews = $derived(card.sources.map(sourceView));
  const siteCount = $derived(new Set(sourceViews.map((v) => v.domain)).size);
  const sourcesCount = $derived(
    copy.researchSourcesCount
      .replace('{pages}', String(card.sources.length))
      .replace('{sites}', String(siteCount))
  );

  /** The citations a phase produced, resolved against the card's source
   *  list. A number with no entry (an old card) simply shows nothing. */
  function phaseSourceViews(phase: ResearchPhase): SourceView[] {
    const numbers = phase.sources ?? [];
    if (numbers.length === 0) return [];
    const byN = new Map(card.sources.map((s) => [s.n, s]));
    return numbers
      .map((n) => byN.get(n))
      .filter((s): s is ResearchSource => Boolean(s))
      .map(sourceView);
  }

  const MAX_PHASE_SOURCES = 6;

  function visiblePhaseSources(phase: ResearchPhase, index: number): SourceView[] {
    const all = phaseSourceViews(phase);
    if (all.length <= MAX_PHASE_SOURCES || expandedPhases.has(index)) return all;
    return all.slice(0, MAX_PHASE_SOURCES);
  }

  function togglePhaseSources(index: number): void {
    const next = new Set(expandedPhases);
    next.add(index);
    expandedPhases = next;
  }
</script>

{#snippet sourceChip(view: SourceView)}
  {#if view.isLink}
    <a class="source-chip" href={view.url} target="_blank" rel="noopener noreferrer">
      <span class="source-n">{view.n}</span>
      <span class="source-initial" style={`--hue:${view.hue}`}>{view.initial}</span>
      <span class="source-text">
        <span class="source-domain">{view.domain}</span>
        <span class="source-title">{view.title}</span>
      </span>
    </a>
  {:else}
    <div class="source-chip">
      <span class="source-n">{view.n}</span>
      <span class="source-initial" style={`--hue:${view.hue}`}>{view.initial}</span>
      <span class="source-text">
        <span class="source-domain">{view.domain}</span>
        <span class="source-title">{view.title}</span>
      </span>
    </div>
  {/if}
{/snippet}

<div class="research-panel">
  <div
    class="tablist"
    role="tablist"
    aria-label={copy.researchViewsLabel}
    bind:this={tablistEl}
  >
    {#each TABS as t (t)}
      <button
        type="button"
        role="tab"
        data-tab={t}
        id={`research-tab-${t}`}
        aria-selected={tab === t}
        aria-controls={`research-pane-${t}`}
        disabled={t === 'report' && !reportReady}
        class:active={tab === t}
        tabindex={tab === t ? 0 : -1}
        onclick={() => select(t)}
        onkeydown={onTabKeydown}
      >{tabLabel(t)}</button>
    {/each}
  </div>

  <div class="panes">
    {#if tab === 'plan'}
      <div class="pane plan-pane" role="tabpanel" id="research-pane-plan" aria-labelledby="research-tab-plan">
        {#if card.steps.length > 0}
          <div class="plan-progress">{stepsProgress}</div>
        {/if}
        {#if planMarkdown}
          <CanvasPreview content={planMarkdown} type="markdown" {isStreaming} />
        {:else}
          <div class="empty-note">{copy.researchNoPlan}</div>
        {/if}
      </div>
    {:else if tab === 'reasoning'}
      <div class="pane timeline" role="tabpanel" id="research-pane-reasoning" aria-labelledby="research-tab-reasoning">
        {#each card.phases as phase, i (i)}
          <div class="phase" class:active={phase.status === 'active'}>
            <div class="phase-rail">
              <span class="phase-icon">{phase.icon}</span>
              {#if i < card.phases.length - 1}<span class="phase-line"></span>{/if}
            </div>
            <div class="phase-body">
              <div class="phase-head">
                <span class="phase-label">{researchPhaseLabel(phase.label, copy)}</span>
                <span class="phase-time">{fmtElapsed(phase.elapsedS)}</span>
                {#if phase.status === 'active'}
                  <span class="phase-spinner" role="status" aria-label={copy.researching}></span>
                {/if}
              </div>
              {#if phase.note}
                <p class="phase-note">{@html renderInlineMarkdown(phase.note)}</p>
              {:else if phase.summary}
                <p class="phase-note dim">{@html renderInlineMarkdown(phase.summary)}</p>
              {/if}
              {#if phase.queries && phase.queries.length > 0}
                <ul class="phase-queries">
                  {#each phase.queries as query (query)}
                    <li>{query}</li>
                  {/each}
                </ul>
              {/if}
              {#if phaseSourceViews(phase).length > 0}
                <div class="phase-sources">
                  {#each visiblePhaseSources(phase, i) as view (view.n)}
                    {@render sourceChip(view)}
                  {/each}
                </div>
                {#if phaseSourceViews(phase).length > MAX_PHASE_SOURCES && !expandedPhases.has(i)}
                  <button type="button" class="more-btn" onclick={() => togglePhaseSources(i)}>
                    {copy.researchMoreSources.replace('{n}', String(phaseSourceViews(phase).length - MAX_PHASE_SOURCES))}
                  </button>
                {/if}
              {/if}
            </div>
          </div>
        {/each}
      </div>
    {:else if tab === 'sources'}
      <div class="pane sources-pane" role="tabpanel" id="research-pane-sources" aria-labelledby="research-tab-sources">
        <div class="sources-count">{sourcesCount}</div>
        <ul class="sources-list">
          {#each sourceViews as view (view.n)}
            <li>{@render sourceChip(view)}</li>
          {/each}
        </ul>
      </div>
    {/if}

    <!-- Always mounted — hidden unless its tab is active — so the PDF export
         and the section index never race the preview's debounced render. -->
    <div
      class="pane report-pane"
      class:hidden={tab !== 'report'}
      role="tabpanel"
      id="research-pane-report"
      aria-labelledby="research-tab-report"
    >
      <CanvasPreview
        bind:this={reportPreview}
        content={snapshot.content}
        type="markdown"
        {isStreaming}
        {onSectionChange}
      />
    </div>
  </div>
</div>

<style>
  .research-panel {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    background: var(--bg, #0f0f1a);
  }

  .tablist {
    display: flex;
    gap: 4px;
    padding: 8px 10px;
    border-bottom: 1px solid var(--border, #2a2a3e);
    overflow-x: auto;
    flex-shrink: 0;
  }
  .tablist button {
    font-family: inherit;
    font-size: 12px;
    font-weight: 600;
    white-space: nowrap;
    padding: 5px 11px;
    border-radius: 999px;
    border: 1px solid transparent;
    background: transparent;
    color: var(--text-3, #666);
    cursor: pointer;
  }
  .tablist button:hover:not(:disabled) { color: var(--text, #e4e4ed); background: var(--surface-2, #1e1e2e); }
  .tablist button.active {
    color: var(--accent, #9b87ff);
    background: color-mix(in srgb, var(--accent, #9b87ff) 14%, transparent);
    border-color: color-mix(in srgb, var(--accent, #9b87ff) 35%, transparent);
  }
  .tablist button:disabled { opacity: 0.4; cursor: default; }

  .panes { flex: 1; min-height: 0; position: relative; }
  .pane { height: 100%; overflow-y: auto; }
  .pane.hidden { display: none; }

  .plan-pane { display: flex; flex-direction: column; }
  .plan-progress {
    flex-shrink: 0;
    padding: 10px 16px;
    font-size: 12px;
    font-weight: 600;
    color: var(--accent, #9b87ff);
    border-bottom: 1px solid var(--border, #2a2a3e);
    background: color-mix(in srgb, var(--accent, #9b87ff) 6%, transparent);
  }
  .plan-pane :global(.canvas-preview) { flex: 1; min-height: 0; }
  .empty-note {
    padding: 24px 16px;
    font-size: 13px;
    color: var(--text-3, #666);
    font-style: italic;
  }

  /* Reasoning — a vertical timeline, one rail per phase. */
  .timeline { padding: 14px 16px 24px; }
  .phase { display: flex; gap: 10px; }
  .phase-rail {
    display: flex;
    flex-direction: column;
    align-items: center;
    flex-shrink: 0;
    width: 22px;
  }
  .phase-icon { font-size: 14px; line-height: 22px; }
  .phase-line {
    flex: 1;
    width: 2px;
    margin: 2px 0;
    background: var(--border, #2a2a3e);
    border-radius: 1px;
  }
  .phase-body { flex: 1; min-width: 0; padding-bottom: 18px; }
  .phase-head { display: flex; align-items: center; gap: 8px; min-height: 22px; }
  .phase-label { font-size: 12.5px; font-weight: 700; color: var(--text, #e4e4ed); }
  .phase-time { font-size: 11px; color: var(--text-3, #666); font-variant-numeric: tabular-nums; }
  .phase.active .phase-label { color: var(--accent, #9b87ff); }
  .phase-spinner {
    width: 10px; height: 10px; border-radius: 50%; flex-shrink: 0;
    border: 2px solid color-mix(in srgb, var(--accent, #9b87ff) 25%, transparent);
    border-top-color: var(--accent, #9b87ff);
    animation: rp-spin 0.7s linear infinite;
  }
  @keyframes rp-spin { to { transform: rotate(360deg); } }
  .phase-note {
    margin: 4px 0 0;
    font-size: 12.5px;
    line-height: 1.55;
    color: var(--text-2, #999);
    overflow-wrap: anywhere;
  }
  .phase-note.dim { color: var(--text-3, #666); }
  .phase-queries {
    list-style: none;
    margin: 6px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .phase-queries li {
    font-size: 11.5px;
    font-family: ui-monospace, monospace;
    color: var(--text-3, #666);
    background: var(--surface, #1e1e2e);
    border: 1px solid var(--border, #2a2a3e);
    border-radius: 6px;
    padding: 3px 8px;
    overflow-wrap: anywhere;
  }
  .phase-sources {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
    gap: 6px;
    margin-top: 8px;
  }
  .more-btn {
    margin-top: 6px;
    font-family: inherit;
    font-size: 11px;
    font-weight: 600;
    padding: 3px 10px;
    border-radius: 999px;
    border: 1px solid var(--border-2, #2a2a3e);
    background: transparent;
    color: var(--text-2, #999);
    cursor: pointer;
  }
  .more-btn:hover { border-color: var(--accent, #9b87ff); color: var(--text, #e4e4ed); }

  /* Source chips — shared by the timeline and the Sources view. */
  .source-chip {
    display: flex;
    align-items: center;
    gap: 7px;
    padding: 6px 8px;
    border-radius: 8px;
    border: 1px solid var(--border, #2a2a3e);
    background: var(--surface, #1e1e2e);
    text-decoration: none;
    min-width: 0;
  }
  a.source-chip:hover { border-color: var(--accent, #9b87ff); }
  .source-n {
    flex-shrink: 0;
    font-size: 10.5px;
    font-weight: 700;
    color: var(--text-3, #666);
    font-variant-numeric: tabular-nums;
    min-width: 1.4em;
    text-align: right;
  }
  .source-initial {
    flex-shrink: 0;
    width: 20px; height: 20px;
    border-radius: 5px;
    display: flex; align-items: center; justify-content: center;
    font-size: 11px; font-weight: 700;
    color: #fff;
    background: hsl(var(--hue, 260) 55% 42%);
  }
  .source-text { display: flex; flex-direction: column; min-width: 0; }
  .source-domain {
    font-size: 11px;
    font-weight: 600;
    color: var(--text-2, #999);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .source-title {
    font-size: 11.5px;
    color: var(--text, #e4e4ed);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* Sources view. */
  .sources-pane { padding: 14px 16px 24px; }
  .sources-count {
    font-size: 12px;
    font-weight: 600;
    color: var(--text-2, #999);
    margin-bottom: 10px;
  }
  .sources-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .report-pane { display: flex; flex-direction: column; }
  .report-pane :global(.canvas-preview) { flex: 1; min-height: 0; }

  @media (max-width: 480px) {
    .tablist { padding: 6px 8px; gap: 2px; }
    .tablist button { font-size: 11px; padding: 4px 8px; }
    .timeline, .sources-pane { padding: 10px 10px 18px; }
    .phase-sources { grid-template-columns: repeat(auto-fill, minmax(130px, 1fr)); }
  }
</style>
