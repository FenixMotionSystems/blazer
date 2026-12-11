<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import {
    setQueuedEditing,
    saveQueuedEdit,
    removeQueuedMessage,
    hurryQueuedMessage,
    steerQueuedMessage,
    sendQueuedNow,
  } from '$lib/stores/ws.svelte';

  // Messages sent while the agent works wait here, pinned above the composer,
  // until the model reads them (2026-10-22). While one is being edited the
  // server holds it back, so a half-written message never goes out.
  //
  // Each one says which of the three kinds it is, with the TUI's own words
  // (lote 192): Enter's queue waits for the end of the turn, «ya» is read at the
  // next safe point, and a redirect cuts the call and changes the course.
  const T = {
    es: {
      queue: 'En cola · al final del turno',
      now: 'Ya · lo leerá en el siguiente punto seguro',
      steer: 'Redirigiendo · corta y cambia de rumbo',
      editing: 'Editando · no sale hasta que guardes',
      pending: 'Sin enviar',
      edit: 'Editar',
      save: 'Guardar',
      cancel: 'Cancelar',
      nowAction: 'Ya',
      nowActionTitle: 'Lo lee en el siguiente punto seguro, sin cortar la generación',
      steerAction: 'Redirigir',
      steerActionTitle: 'Corta la generación en seco y manda esto como cambio de dirección',
      send: 'Enviar',
      remove: 'Quitar',
    },
    en: {
      queue: 'Queued · at the end of the turn',
      now: 'Now · read at the next safe point',
      steer: 'Steering · cuts and changes course',
      editing: 'Editing · held until you save',
      pending: 'Not sent',
      edit: 'Edit',
      save: 'Save',
      cancel: 'Cancel',
      nowAction: 'Now',
      nowActionTitle: 'Read at the next safe point, without cutting the generation',
      steerAction: 'Redirect',
      steerActionTitle: 'Cuts the generation and sends this as a change of direction',
      send: 'Send',
      remove: 'Remove',
    },
  } as const;

  const t = $derived(T[app.locale] ?? T.es);
  const sessionId = $derived(app.activeChatId);
  const items = $derived(sessionId ? (app.queuedMessages[sessionId] ?? []) : []);
  const running = $derived(app.isGenerating);
  let drafts = $state<Record<string, string>>({});

  function startEdit(id: string, content: string) {
    if (!sessionId) return;
    drafts[id] = content;
    setQueuedEditing(sessionId, id, true);
  }

  function save(id: string) {
    if (!sessionId) return;
    const content = (drafts[id] ?? '').trim();
    if (!content) return;
    saveQueuedEdit(sessionId, id, content);
  }

  function cancel(id: string) {
    if (sessionId) setQueuedEditing(sessionId, id, false);
  }

  function onEditKey(event: KeyboardEvent, id: string) {
    if (event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault();
      save(id);
    } else if (event.key === 'Escape') {
      cancel(id);
    }
  }
</script>

{#if sessionId && items.length}
  <div class="queue" role="list">
    {#each items as item (item.id)}
      <div class="q-item" class:editing={item.editing} role="listitem">
        <div class="q-head">
          <span class="q-state" data-delivery={item.delivery}>
            {item.editing ? t.editing : running ? t[item.delivery] : t.pending}
          </span>
          <div class="q-actions">
            {#if item.editing}
              <button class="q-btn primary" onclick={() => save(item.id)}>{t.save}</button>
              <button class="q-btn" onclick={() => cancel(item.id)}>{t.cancel}</button>
            {:else}
              <button class="q-btn" onclick={() => startEdit(item.id, item.content)}>{t.edit}</button>
              {#if running}
                {#if item.delivery === 'queue'}
                  <button class="q-btn primary" title={t.nowActionTitle} onclick={() => hurryQueuedMessage(sessionId, item.id)}>{t.nowAction}</button>
                {/if}
                {#if item.delivery !== 'steer'}
                  <button class="q-btn" title={t.steerActionTitle} onclick={() => steerQueuedMessage(sessionId, item.id)}>{t.steerAction}</button>
                {/if}
              {:else}
                <button class="q-btn primary" onclick={() => sendQueuedNow(sessionId)}>{t.send}</button>
              {/if}
              <button class="q-btn ghost" title={t.remove} aria-label={t.remove} onclick={() => removeQueuedMessage(sessionId, item.id)}>×</button>
            {/if}
          </div>
        </div>
        {#if item.editing}
          <!-- svelte-ignore a11y_autofocus -->
          <textarea
            class="q-edit"
            rows="2"
            autofocus
            bind:value={drafts[item.id]}
            onkeydown={(e) => onEditKey(e, item.id)}
          ></textarea>
        {:else}
          <div class="q-text">{item.content}</div>
        {/if}
        {#if item.attachments.length}
          <div class="q-files">
            {#each item.attachments as att (att.id ?? att.name)}
              <span class="q-file">{att.name}</span>
            {/each}
          </div>
        {/if}
      </div>
    {/each}
  </div>
{/if}

<style>
.queue {
  display: flex; flex-direction: column; gap: 6px;
  width: 100%; max-width: 800px; margin: 0 auto 8px;
  box-sizing: border-box;
}
.q-item {
  padding: 8px 12px;
  border: 1px dashed var(--border-2);
  border-radius: 12px;
  background: var(--surface-2);
}
.q-item.editing { border-style: solid; border-color: var(--accent); }
.q-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
.q-state { font-size: 11px; color: var(--text-3); letter-spacing: 0.01em; }
.q-actions { display: flex; gap: 4px; flex-shrink: 0; }
.q-btn {
  font-size: 12px; padding: 2px 8px; border-radius: 6px;
  border: 1px solid var(--border-2); background: transparent; color: var(--text-2);
  cursor: pointer;
}
.q-btn:hover { color: var(--text); border-color: var(--text-3); }
.q-btn.primary { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 50%, transparent); }
.q-btn.ghost { border-color: transparent; font-size: 14px; line-height: 1; }
.q-text {
  margin-top: 4px; font-size: 14px; color: var(--text);
  white-space: pre-wrap; overflow-wrap: anywhere;
  max-height: 6.5em; overflow-y: auto;
}
.q-edit {
  width: 100%; margin-top: 6px; box-sizing: border-box;
  font: inherit; font-size: 14px; color: var(--text);
  background: var(--surface-3); border: 1px solid var(--border-2); border-radius: 8px;
  padding: 6px 8px; resize: vertical;
}
.q-files { display: flex; flex-wrap: wrap; gap: 4px; margin-top: 6px; }
.q-file {
  font-size: 11px; color: var(--text-2);
  padding: 1px 6px; border-radius: 6px; background: var(--surface-3);
}
@media (max-width: 640px) {
  .q-head { flex-wrap: wrap; }
}
</style>
