<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import Icon from '$lib/components/ui/Icon.svelte';
  import { canSendNow, type QueuedMessage } from '$lib/messageQueue';
  import {
    setQueuedEditing,
    saveQueuedEdit,
    removeQueuedMessage,
    hurryQueuedMessage,
    sendQueuedMessageNow,
  } from '$lib/stores/ws.svelte';

  // Messages sent while the agent works wait here, pinned above the composer,
  // until the model reads them (2026-10-22). While one is being edited the
  // server holds it back, so a half-written message never goes out.
  //
  // Encargo 267: the panel of the ideas note — a collapsible header «En cola · N`
  // with the reason for the wait, and one row per message with send now (→),
  // edit (pencil) and delete (trash). With a mouse the actions appear on hover;
  // on touch and from the keyboard they are always there (opacity, never
  // `display`, so they stay in the tab order and `:focus-within` reveals them).
  const T = {
    es: {
      title: (n: number) => `En cola · ${n}`,
      reasonTurn: 'Esperando a que termine la respuesta',
      reasonUnsent: 'Todavía no se han enviado',
      background: (n: number) => `${n} generando en segundo plano`,
      stateQueue: 'Al final del turno',
      stateNow: 'Ya · lo leerá en el siguiente punto seguro',
      stateSteer: 'Redirigiendo · corta y cambia de rumbo',
      stateEditing: 'Editando · no sale hasta que guardes',
      statePending: 'Sin enviar',
      sendNow: 'Enviar ahora',
      sendNowRunningTitle: 'Lo lee en el siguiente punto seguro, sin cortar la generación',
      sendNowIdleTitle: 'Lo manda como turno nuevo; los demás siguen en cola',
      edit: 'Editar',
      remove: 'Eliminar',
      save: 'Guardar',
      cancel: 'Cancelar',
    },
    en: {
      title: (n: number) => `Queued · ${n}`,
      reasonTurn: 'Waiting for the reply to finish',
      reasonUnsent: 'Not sent yet',
      background: (n: number) => `${n} generating in the background`,
      stateQueue: 'At the end of the turn',
      stateNow: 'Now · read at the next safe point',
      stateSteer: 'Redirecting · cuts and changes course',
      stateEditing: 'Editing · held until you save',
      statePending: 'Not sent',
      sendNow: 'Send now',
      sendNowRunningTitle: 'Read at the next safe point, without cutting the generation',
      sendNowIdleTitle: 'Sends it as a new turn; the rest stay queued',
      edit: 'Edit',
      remove: 'Delete',
      save: 'Save',
      cancel: 'Cancel',
    },
  } as const;

  const t = $derived(T[app.locale] ?? T.es);
  const sessionId = $derived(app.activeChatId);
  const items = $derived(sessionId ? (app.queuedMessages[sessionId] ?? []) : []);
  // Same test the store applies before talking to the server about a queued
  // message: this chat is generating, in front or in the background.
  const running = $derived(
    Boolean(sessionId) && (app.isGenerating || app.generatingSessions.has(sessionId!)),
  );
  const background = $derived([...app.generatingSessions].filter((id) => id !== sessionId).length);
  const reason = $derived(
    (running ? t.reasonTurn : t.reasonUnsent) +
      (background > 0 ? ` · ${t.background(background)}` : ''),
  );
  let open = $state(true);
  let drafts = $state<Record<string, string>>({});

  function caption(item: QueuedMessage): string {
    if (item.editing) return t.stateEditing;
    if (!running) return t.statePending;
    return item.delivery === 'queue' ? t.stateQueue : item.delivery === 'now' ? t.stateNow : t.stateSteer;
  }

  function sendNow(item: QueuedMessage) {
    if (!sessionId) return;
    // Running: hurry it into the server's injection box («ya»). Idle: the
    // message never left this tab, so it goes out as a new turn of its own.
    if (running) hurryQueuedMessage(sessionId, item.id);
    else sendQueuedMessageNow(sessionId, item.id);
  }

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
    delete drafts[id];
  }

  function cancel(id: string) {
    // The draft is discarded and the original content was never touched:
    // cancelling an edit never loses the message.
    if (sessionId) setQueuedEditing(sessionId, id, false);
    delete drafts[id];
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
  <div class="queue">
    <button class="q-header" onclick={() => (open = !open)} aria-expanded={open}>
      <span class="q-chevron{open ? '' : ' closed'}"><Icon name="chevron-down" size={14} /></span>
      <span class="q-title">{t.title(items.length)}</span>
      <span class="q-reason">{reason}</span>
    </button>
    {#if open}
      <div class="q-rows" role="list">
        {#each items as item (item.id)}
          <div class="q-item" class:editing={item.editing} role="listitem">
            <div class="q-main">
              <span class="q-state" data-delivery={item.delivery}>{caption(item)}</span>
              {#if item.editing}
                <!-- svelte-ignore a11y_autofocus -->
                <textarea
                  class="q-edit"
                  rows="2"
                  autofocus
                  bind:value={drafts[item.id]}
                  onkeydown={(e) => onEditKey(e, item.id)}
                ></textarea>
                <div class="q-edit-actions">
                  <button class="q-btn primary q-save" onclick={() => save(item.id)}>{t.save}</button>
                  <button class="q-btn q-cancel" onclick={() => cancel(item.id)}>{t.cancel}</button>
                </div>
              {:else}
                <!-- The full text rides along as the title: the row clamps to
                     two lines, and hovering reads the whole message. -->
                <div class="q-text" title={item.content}>{item.content}</div>
                {#if item.attachments.length}
                  <div class="q-files">
                    {#each item.attachments as att (att.id ?? att.name)}
                      <span class="q-file">{att.name}</span>
                    {/each}
                  </div>
                {/if}
              {/if}
            </div>
            {#if !item.editing}
              <div class="q-actions">
                {#if canSendNow(item, running)}
                  <button
                    class="q-act q-act-send"
                    title={running ? t.sendNowRunningTitle : t.sendNowIdleTitle}
                    aria-label={t.sendNow}
                    onclick={() => sendNow(item)}
                  >
                    <Icon name="arrow-right" size={15} />
                  </button>
                {/if}
                <button
                  class="q-act q-act-edit"
                  title={t.edit}
                  aria-label={t.edit}
                  onclick={() => startEdit(item.id, item.content)}
                >
                  <Icon name="note" size={15} />
                </button>
                <button
                  class="q-act q-act-remove"
                  title={t.remove}
                  aria-label={t.remove}
                  onclick={() => removeQueuedMessage(sessionId, item.id)}
                >
                  <Icon name="trash" size={15} />
                </button>
              </div>
            {/if}
          </div>
        {/each}
      </div>
    {/if}
  </div>
{/if}

<style>
.queue {
  display: flex; flex-direction: column;
  width: 100%; max-width: 800px; margin: 0 auto 8px;
  box-sizing: border-box;
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: 12px;
  padding: 2px 10px 6px;
}
.q-header {
  display: flex; align-items: center; gap: 6px;
  width: 100%; padding: 5px 0;
  background: none; border: none; cursor: pointer;
  font: inherit; text-align: left; color: var(--text-2);
}
.q-chevron { display: inline-flex; color: var(--text-3); transition: transform 150ms ease; }
.q-chevron.closed { transform: rotate(-90deg); }
.q-title { font-size: 12.5px; font-weight: 600; color: var(--text); white-space: nowrap; }
.q-reason {
  font-size: 11.5px; color: var(--text-3);
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.q-rows { display: flex; flex-direction: column; }
.q-item {
  display: flex; align-items: flex-start; gap: 8px;
  padding: 5px 6px; border-radius: 8px;
}
.q-item:hover { background: var(--surface-3); }
.q-item.editing { background: var(--accent-soft); }
.q-main { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
.q-state { font-size: 11px; color: var(--text-3); letter-spacing: 0.01em; }
.q-text {
  font-size: 14px; color: var(--text);
  white-space: pre-wrap; overflow-wrap: anywhere;
  display: -webkit-box; -webkit-line-clamp: 2; line-clamp: 2; -webkit-box-orient: vertical;
  overflow: hidden;
}
.q-actions {
  display: flex; gap: 2px; flex-shrink: 0;
  opacity: 0; transition: opacity 120ms ease;
}
/* Mouse: the actions wait for the hover. Keyboard: they are still in the tab
   order, and focusing one reveals the row (:focus-within). Touch: no hover
   exists, so they stay visible. */
.q-item:hover .q-actions,
.q-item:focus-within .q-actions { opacity: 1; }
@media (hover: none) {
  .q-actions { opacity: 1; }
}
.q-act {
  display: inline-flex; align-items: center; justify-content: center;
  width: 26px; height: 26px; padding: 0;
  border: none; border-radius: 6px; background: transparent;
  color: var(--text-2); cursor: pointer;
}
.q-act:hover { color: var(--text); background: var(--surface-3); }
.q-act-send { color: var(--accent); }
.q-act-send:hover { background: var(--accent-soft); }
.q-act-remove:hover { color: var(--red); background: var(--red-soft); }
.q-edit {
  width: 100%; box-sizing: border-box;
  font: inherit; font-size: 14px; color: var(--text);
  background: var(--surface); border: 1px solid var(--border-2); border-radius: 8px;
  padding: 6px 8px; resize: vertical;
}
.q-edit-actions { display: flex; gap: 6px; justify-content: flex-end; }
.q-btn {
  font-size: 12px; padding: 3px 10px; border-radius: 6px;
  border: 1px solid var(--border-2); background: transparent; color: var(--text-2);
  cursor: pointer;
}
.q-btn:hover { color: var(--text); border-color: var(--text-3); }
.q-btn.primary { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 50%, transparent); }
.q-files { display: flex; flex-wrap: wrap; gap: 4px; margin-top: 2px; }
.q-file {
  font-size: 11px; color: var(--text-2);
  padding: 1px 6px; border-radius: 6px; background: var(--surface-3);
}
@media (max-width: 640px) {
  .q-reason { font-size: 11px; }
}
</style>
