<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import { answerAgentQuestion } from '$lib/stores/ws.svelte';
  import { copyFor } from '$lib/i18n';
  import { previewDoc } from '$lib/askUser';
  import type { AgentQuestion as AgentQuestionData, AgentPreview } from '$lib/askUser';

  // The question the agent asked with ask_user, pinned above the composer
  // until it is answered. A choice answers with one click; anything typed in
  // the composer while it is open goes as the answer too (2026-10-31).
  //
  // A pane whose session does not live in this store (a remote session) passes
  // its own question and its own way of answering; without them the card reads
  // and answers the open chat's, as always.
  let {
    question: questionProp,
    onanswer,
  }: {
    question?: AgentQuestionData | null;
    onanswer?: (answer: string, selected?: number[]) => void;
  } = $props();

  const copy = $derived(copyFor(app.locale));
  const sessionId = $derived(app.activeChatId);
  const question = $derived(
    questionProp !== undefined
      ? questionProp
      : sessionId
        ? app.pendingQuestions[sessionId]
        : undefined,
  );

  // The option under the pointer or the keyboard: its drawing is the one on
  // show, so the person compares without unlocking their eyes from the list.
  // It starts on the first option that has one, so a question whose drawing
  // matters opens showing it.
  const firstDrawing = $derived(
    question ? question.options.findIndex((option) => option.preview) : -1,
  );
  let marked = $state(0);
  let ticked = $state<number[]>([]);

  // A new question starts from its first drawing row, with nothing ticked.
  $effect(() => {
    question?.id;
    marked = firstDrawing >= 0 ? firstDrawing : 0;
    ticked = [];
  });

  const drawing = $derived<AgentPreview | undefined>(question?.options[marked]?.preview);
  const place = $derived(
    question?.place
      ? copy.askPlace
          .replace('{number}', String(question.place.number))
          .replace('{total}', String(question.place.total))
      : '',
  );
  const several = $derived(question?.multiple === true);
  const canSend = $derived(ticked.length > 0);

  function answer(value: string, selected: number[] = []) {
    if (onanswer) onanswer(value, selected);
    else if (sessionId) answerAgentQuestion(sessionId, value, selected);
  }

  function choose(index: number) {
    if (!question) return;
    const option = question.options[index];
    if (!option) return;
    if (!several) {
      answer(option.label, [index]);
      return;
    }
    marked = index;
    ticked = ticked.includes(index) ? ticked.filter((at) => at !== index) : [...ticked, index];
  }

  function sendSeveral() {
    if (!question) return;
    const picked = [...ticked].sort((a, b) => a - b);
    const labels = picked.map((index) => question.options[index]?.label ?? '').filter(Boolean);
    if (!labels.length) return;
    answer(labels.join(', '), picked);
  }
</script>

{#if question}
  <div class="ask" class:several role="group" aria-label={copy.agentAsks}>
    <div class="ask-head">
      <span class="ask-asks">{copy.agentAsks}</span>
      {#if question.header}
        <span class="ask-header">{question.header}</span>
      {/if}
      {#if place}
        <span class="ask-place">{place}</span>
      {/if}
    </div>
    <div class="ask-text">{question.text}</div>
    <div class="ask-body" class:two-columns={Boolean(drawing) && question.options.length > 0}>
      {#if question.options.length}
        <div class="ask-options">
          {#each question.options as option, index (option.label)}
            <button
              class="ask-btn"
              class:marked={marked === index}
              class:ticked={several && ticked.includes(index)}
              aria-pressed={several ? ticked.includes(index) : undefined}
              onclick={() => choose(index)}
              onmouseenter={() => (marked = index)}
              onfocus={() => (marked = index)}
            >
              {#if several}
                <span class="ask-check" aria-hidden="true">{ticked.includes(index) ? '☑' : '☐'}</span>
              {/if}
              <span class="ask-label">{option.label}</span>
              {#if option.description}
                <span class="ask-desc">{option.description}</span>
              {/if}
            </button>
          {/each}
          {#if several}
            <div class="ask-several">
              <span class="ask-hint">{copy.askTickHint}</span>
              <button class="ask-send" disabled={!canSend} onclick={sendSeveral}>
                {copy.askSend}
              </button>
            </div>
          {/if}
        </div>
      {/if}
      {#if drawing}
        <div class="ask-drawing" aria-label={copy.askDrawing}>
          {#if drawing.kind === 'html'}
            <!-- A page of its own: `sandbox=""` leaves it no scripts, no forms
                 and no same-origin access, and the document carries a CSP that
                 closes the network (see previewDoc). -->
            <iframe
              class="ask-frame"
              sandbox=""
              referrerpolicy="no-referrer"
              loading="lazy"
              title={copy.askDrawing}
              srcdoc={previewDoc(drawing.content)}
            ></iframe>
          {:else}
            <pre class="ask-drawing-text">{drawing.content}</pre>
          {/if}
        </div>
      {/if}
    </div>
    {#if question.allowFreeform && !several}
      <div class="ask-hint">{copy.askTypeHint}</div>
    {/if}
  </div>
{/if}

<style>
.ask {
  width: 100%; max-width: 800px; margin: 0 auto 8px;
  box-sizing: border-box;
  padding: 10px 12px;
  border: 1px solid color-mix(in srgb, var(--accent) 50%, transparent);
  border-radius: 12px;
  background: var(--surface-2);
}
/* A drawing needs room: the card widens on a screen that has it. */
.ask.two-columns { max-width: 980px; }
.ask-head {
  display: flex; gap: 8px; align-items: baseline; flex-wrap: wrap;
  font-size: 11px; color: var(--accent); letter-spacing: 0.01em;
}
.ask-header { font-weight: 600; color: var(--text); }
.ask-place { margin-left: auto; color: var(--text-3); }
.ask-text {
  margin-top: 4px; font-size: 14px; color: var(--text);
  white-space: pre-wrap; overflow-wrap: anywhere;
  max-height: 12em; overflow-y: auto;
}
.ask-body { display: grid; grid-template-columns: minmax(0, 1fr); gap: 10px; }
.ask-body.two-columns { grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); }
.ask-options { display: flex; flex-direction: column; gap: 6px; margin-top: 8px; }
.ask-btn {
  display: flex; gap: 8px; align-items: baseline; flex-wrap: wrap;
  font-size: 13px; padding: 6px 10px; border-radius: 8px;
  border: 1px solid color-mix(in srgb, var(--accent) 50%, transparent);
  background: transparent; color: var(--text);
  cursor: pointer; text-align: left; overflow-wrap: anywhere;
}
.ask-btn:hover, .ask-btn.marked { border-color: var(--accent); color: var(--accent); }
.ask-btn.ticked { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 12%, transparent); }
.ask-check { font-size: 13px; }
.ask-label { font-weight: 500; }
.ask-desc { font-size: 12px; color: var(--text-3); }
.ask-several { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; margin-top: 2px; }
.ask-send {
  font-size: 12px; padding: 4px 10px; border-radius: 8px;
  border: 1px solid var(--accent); background: var(--accent);
  color: var(--surface); cursor: pointer;
}
.ask-send:disabled { opacity: 0.45; cursor: default; }
.ask-drawing {
  margin-top: 8px; border: 1px solid color-mix(in srgb, var(--text-3) 30%, transparent);
  border-radius: 8px; overflow: hidden; background: var(--surface-1);
  min-width: 0;
}
.ask-frame {
  display: block; width: 100%; height: 100%;
  min-height: 10em; max-height: 24em; border: 0;
}
.ask-drawing-text {
  margin: 0; padding: 8px 10px;
  font-family: var(--mono, ui-monospace, SFMono-Regular, Menlo, monospace);
  font-size: 12px; line-height: 1.4; color: var(--text);
  white-space: pre; overflow: auto; max-height: 24em;
}
.ask-hint { margin-top: 6px; font-size: 11px; color: var(--text-3); }
/* Same side margin as the composer below it on a phone. */
@media (max-width: 640px) {
  .ask { width: calc(100% - 24px); }
}
/* Narrow: the drawing goes below the options, one column. */
@media (max-width: 720px) {
  .ask-body.two-columns { grid-template-columns: minmax(0, 1fr); }
}
</style>
