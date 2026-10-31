<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import { answerAgentQuestion } from '$lib/stores/ws.svelte';

  // The question the agent asked with ask_user, pinned above the composer
  // until it is answered. A choice answers with one click; anything typed in
  // the composer while it is open goes as the answer too (2026-10-31).
  const T = {
    es: { asks: 'El agente pregunta', typeHint: 'o escribe tu respuesta abajo' },
    en: { asks: 'The agent asks', typeHint: 'or type your answer below' },
  } as const;

  const t = $derived(T[app.locale] ?? T.es);
  const sessionId = $derived(app.activeChatId);
  const question = $derived(sessionId ? app.pendingQuestions[sessionId] : undefined);
</script>

{#if sessionId && question}
  <div class="ask" role="group" aria-label={t.asks}>
    <div class="ask-head">{t.asks}</div>
    <div class="ask-text">{question.text}</div>
    {#if question.options.length}
      <div class="ask-options">
        {#each question.options as option (option)}
          <button class="ask-btn" onclick={() => answerAgentQuestion(sessionId, option)}>{option}</button>
        {/each}
      </div>
    {/if}
    {#if question.allowFreeform}
      <div class="ask-hint">{t.typeHint}</div>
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
.ask-head { font-size: 11px; color: var(--accent); letter-spacing: 0.01em; }
.ask-text {
  margin-top: 4px; font-size: 14px; color: var(--text);
  white-space: pre-wrap; overflow-wrap: anywhere;
  max-height: 12em; overflow-y: auto;
}
.ask-options { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 8px; }
.ask-btn {
  font-size: 13px; padding: 4px 10px; border-radius: 8px;
  border: 1px solid color-mix(in srgb, var(--accent) 50%, transparent);
  background: transparent; color: var(--text);
  cursor: pointer; text-align: left; overflow-wrap: anywhere;
}
.ask-btn:hover { border-color: var(--accent); color: var(--accent); }
.ask-hint { margin-top: 6px; font-size: 11px; color: var(--text-3); }
/* Same side margin as the composer below it on a phone. */
@media (max-width: 640px) {
  .ask { width: calc(100% - 24px); }
}
</style>
