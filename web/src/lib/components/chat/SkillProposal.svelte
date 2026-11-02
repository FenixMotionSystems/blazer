<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import { app } from '$lib/stores/app.svelte';
  import { answerSkillProposal } from '$lib/stores/ws.svelte';

  // A skill the agent proposed after its turn (design 2026-10-31). Nothing is
  // saved unless accepted here or by telling the agent; writing anything else
  // lets it lapse, so the card goes as soon as a new message is sent.
  const T = {
    es: { proposes: 'Blazer propone guardar una skill', accept: 'Guardar', reject: 'Descartar' },
    en: { proposes: 'Blazer proposes saving a skill', accept: 'Save', reject: 'Drop' },
  } as const;

  const t = $derived(T[app.locale] ?? T.es);
  const sessionId = $derived(app.activeChatId);
  const proposal = $derived(sessionId ? app.skillProposals[sessionId] : undefined);
</script>

{#if sessionId && proposal}
  <div class="proposal" role="group" aria-label={t.proposes}>
    <div class="p-head"><Icon name="lightbulb" size={14} /> {t.proposes}</div>
    <div class="p-text"><strong>{proposal.name}</strong> — {proposal.description}</div>
    <div class="p-actions">
      <button class="p-btn primary" onclick={() => answerSkillProposal(sessionId, true)}>{t.accept}</button>
      <button class="p-btn" onclick={() => answerSkillProposal(sessionId, false)}>{t.reject}</button>
    </div>
  </div>
{/if}

<style>
.proposal {
  width: 100%; max-width: 800px; margin: 0 auto 8px;
  box-sizing: border-box;
  padding: 8px 12px;
  border: 1px dashed var(--border-2);
  border-radius: 12px;
  background: var(--surface-2);
}
.p-head { font-size: 11px; color: var(--text-3); letter-spacing: 0.01em; }
.p-text { margin-top: 4px; font-size: 14px; color: var(--text); overflow-wrap: anywhere; }
.p-actions { display: flex; gap: 6px; margin-top: 8px; }
.p-btn {
  font-size: 12px; padding: 2px 10px; border-radius: 6px;
  border: 1px solid var(--border-2); background: transparent; color: var(--text-2);
  cursor: pointer;
}
.p-btn:hover { color: var(--text); border-color: var(--text-3); }
.p-btn.primary { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 50%, transparent); }
@media (max-width: 640px) {
  .proposal { width: calc(100% - 24px); }
}
</style>
