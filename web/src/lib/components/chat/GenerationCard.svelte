<script lang="ts">
  import { untrack } from 'svelte';
  import { app } from '$lib/stores/app.svelte';
  import { effectiveServerUrl, serverFetch } from '$lib/stores/connection.svelte';
  import {
    canGenerate,
    droppedSentence,
    parseCallArgs,
    priceSentence,
    withField,
    type CardView,
    type EditableField,
  } from '$lib/generationCard';
  import { uniqueStrings } from '$lib/unique';

  // The last-word card for a paid generation (2026-11-29): the model proposes
  // an image or a video, and nothing runs until a person says yes here. It
  // asks in every mode, `auto` and YOLO included — the core enforces that
  // (`always_requires_approval`), so this card is not a convenience: it is
  // where the answer comes from.
  //
  // What it shows comes from `POST /api/generation/card`, the same catalog and
  // the same fal rate the TUI reads; the call it approves is the `payload` the
  // server built from the edit, so the priced call and the run call are one.
  let {
    id,
    name,
    args,
    onapprove,
    onreject,
  }: {
    id: string;
    name: string;
    args: string;
    onapprove?: (id: string, payload?: Record<string, unknown>) => void;
    onreject?: (id: string) => void;
  } = $props();

  const T = {
    es: {
      image: 'Generar imagen',
      video: 'Generar vídeo',
      always: 'Generar cuesta dinero, así que siempre pregunta, en cualquier modo.',
      prompt: 'Prompt',
      model: 'Modelo',
      quality: 'Calidad',
      resolution: 'Resolución',
      aspect: 'Proporción',
      duration: 'Duración',
      count: 'Cuántas',
      file: 'Guardar en',
      cost: 'Coste',
      never: 'por defecto',
      seconds: 's',
      generate: 'Generar',
      cancel: 'Cancelar',
      wait: 'Calculando el precio de lo que dejaste…',
      cannot: 'No se puede ejecutar',
      noPrompt: 'el prompt está vacío',
      noFile: 'falta el nombre del fichero',
      failed: 'no se pudo consultar la tarjeta',
      cannotStop: 'Una vez enviada, esta generación ya no se puede parar; se cobra igual.',
      ops: {
        t2i: 'Crear imagen',
        edit: 'Editar imagen',
        t2v: 'Texto a vídeo',
        i2v: 'Imagen a vídeo',
        ref: 'Con referencias',
        v2v: 'Editar vídeo',
        continue: 'Continuar vídeo',
      },
    },
    en: {
      image: 'Generate image',
      video: 'Generate video',
      always: 'Generating costs money, so it always asks, in every mode.',
      prompt: 'Prompt',
      model: 'Model',
      quality: 'Quality',
      resolution: 'Resolution',
      aspect: 'Aspect ratio',
      duration: 'Duration',
      count: 'How many',
      file: 'Save to',
      cost: 'Cost',
      never: 'model default',
      seconds: 's',
      generate: 'Generate',
      cancel: 'Cancel',
      wait: 'Working out the price of what you left…',
      cannot: 'Cannot run',
      noPrompt: 'the prompt is empty',
      noFile: 'the file name is missing',
      failed: 'could not read the card',
      cannotStop: 'Once it is sent, this generation can no longer be stopped; you are charged either way.',
      ops: {
        t2i: 'Create image',
        edit: 'Edit image',
        t2v: 'Text to video',
        i2v: 'Image to video',
        ref: 'With references',
        v2v: 'Edit video',
        continue: 'Continue video',
      },
    },
  } as const;

  const t = $derived(T[app.locale === 'en' ? 'en' : 'es']);
  const kind = $derived(name === 'generate_video' ? 'video' : 'image');

  // The call as the person left it. Everything the card does not touch stays
  // in it, and the server builds the final arguments from this. Seeded once,
  // from the call the agent made: later edits live here, not in the prop.
  let call = $state<Record<string, unknown>>(untrack(() => parseCallArgs(args)));
  let view = $state<CardView | null>(null);
  let error = $state<string | null>(null);
  let deciding = $state(false);
  /** Bumped while a price is still on its way, to ask again. */
  let tick = $state(0);
  let seq = 0;

  async function ask(
    current: Record<string, unknown>,
  ): Promise<{ ok: true; view: CardView } | { ok: false; error: string }> {
    try {
      const response = await serverFetch(`${effectiveServerUrl()}/api/generation/card`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ tool: name, args: current }),
      });
      const body = (await response.json().catch(() => ({}))) as CardView & { error?: string };
      if (!response.ok) return { ok: false, error: body.error ?? `HTTP ${response.status}` };
      return { ok: true, view: body };
    } catch (e) {
      return { ok: false, error: e instanceof Error ? e.message : String(e) };
    }
  }

  // One ask per edit, debounced: typing a prompt must not fire one request per
  // key, and a slow answer must never overwrite what was typed after it.
  $effect(() => {
    const current = call;
    // Read so a price still on its way asks again; it is not an edit.
    const attempt = tick;
    const mine = ++seq;
    const timer = setTimeout(() => {
      void (async () => {
        const answer = await ask(current);
        if (mine !== seq) return;
        if (!answer.ok) {
          error = answer.error;
          return;
        }
        error = null;
        view = answer.view;
        if (answer.view.price?.state === 'fetching' && attempt < 6) {
          setTimeout(() => {
            if (mine === seq) tick += 1;
          }, 1200);
        }
      })();
    }, 250);
    return () => clearTimeout(timer);
  });

  const effortLabel = $derived(view?.effort_key === 'resolution' ? t.resolution : t.quality);
  // The operation the call resolves to, in the reader's language, as the
  // TUI's approval card titles it («Generar vídeo · Continuar vídeo»).
  const opLabel = $derived.by(() => {
    if (!view) return '';
    const ops: Record<string, string> = t.ops;
    return ops[view.operation] ?? view.operation;
  });
  const defaultWord = $derived(
    view?.resolved?.default_effort
      ? `${t.never} (${view.resolved.default_effort})`
      : t.never,
  );
  const ready = $derived(
    canGenerate({
      prompt: String(call.prompt ?? ''),
      output_path: String(call.output_path ?? ''),
    }),
  );

  /** A select cannot show a value it does not have as an option: when the call
   *  asks for one the model no longer takes, it is listed anyway (with the
   *  server's warning beside it) instead of the select quietly showing another
   *  and sending the old one. */
  function optionsWith(list: string[], current: unknown): string[] {
    const now = typeof current === 'string' ? current : '';
    // One row per value: the picker keys each option by itself, and the lists
    // come from the server's card (a family's ids and its nicknames can name
    // the same thing). The current value goes first, and only once.
    return uniqueStrings(now ? [now, ...list] : list);
  }

  function edit(field: EditableField, value: string | number | null) {
    call = withField(call, field, value, view?.effort_key ?? 'quality', view?.count_max ?? 4);
  }

  // The answer to the agent: the payload the server just built from what is on
  // screen. A failed last look leaves the card open with the reason, instead of
  // approving a call nobody priced.
  async function generate() {
    deciding = true;
    error = null;
    const answer = await ask(call);
    deciding = false;
    if (!answer.ok) {
      error = answer.error;
      return;
    }
    onapprove?.(id, answer.view.payload);
  }
</script>

<div class="gen" role="group" aria-label={kind === 'video' ? t.video : t.image}>
  <div class="gen-head">
    <span class="gen-title"
      >{kind === 'video' ? t.video : t.image}{opLabel ? ` · ${opLabel}` : ''}</span
    >
    {#if view?.resolved?.tier_label}
      <span class="gen-model">{view.resolved.tier_label} · {view.resolved.display_name}</span>
    {/if}
  </div>
  <div class="gen-why">
    {view?.description || t.always}
  </div>

  <label class="gen-field">
    <span class="gen-label">{t.prompt}</span>
    <textarea
      class="gen-input gen-prompt"
      rows="3"
      value={String(call.prompt ?? '')}
      oninput={(e) => edit('prompt', (e.currentTarget as HTMLTextAreaElement).value)}
    ></textarea>
  </label>

  {#if view}
    <label class="gen-field">
      <span class="gen-label">{t.model}</span>
      <select
        class="gen-input"
        value={String(call.model ?? '')}
        onchange={(e) => edit('model', (e.currentTarget as HTMLSelectElement).value)}
      >
        {#each view.models as choice (choice.value)}
          <option value={choice.value} disabled={!choice.enabled}>{choice.label}</option>
        {/each}
      </select>
    </label>

    {#if view.efforts.length}
      <label class="gen-field">
        <span class="gen-label">{effortLabel}</span>
        <select
          class="gen-input"
          value={String(call[view.effort_key] ?? '')}
          onchange={(e) => edit('effort', (e.currentTarget as HTMLSelectElement).value)}
        >
          <option value="">{defaultWord}</option>
          {#each optionsWith(view.efforts, call[view.effort_key]) as effort (effort)}
            <option value={effort}>{effort}</option>
          {/each}
        </select>
      </label>
    {/if}

    {#if view.aspects.length}
      <label class="gen-field">
        <span class="gen-label">{t.aspect}</span>
        <select
          class="gen-input"
          value={String(call.aspect_ratio ?? '')}
          onchange={(e) => edit('aspect_ratio', (e.currentTarget as HTMLSelectElement).value)}
        >
          <option value="">{t.never}</option>
          {#each optionsWith(view.aspects, call.aspect_ratio) as aspect (aspect)}
            <option value={aspect}>{aspect}</option>
          {/each}
        </select>
      </label>
    {/if}

    {#if kind === 'video' && view.durations.length}
      <label class="gen-field">
        <span class="gen-label">{t.duration}</span>
        <select
          class="gen-input"
          value={String(call.duration ?? '')}
          onchange={(e) => edit('duration', (e.currentTarget as HTMLSelectElement).value)}
        >
          <option value="">{t.never}</option>
          {#each optionsWith(view.durations, String(call.duration ?? '')) as duration (duration)}
            <option value={duration}>{duration} {t.seconds}</option>
          {/each}
        </select>
      </label>
    {/if}

    {#if kind === 'image'}
      <label class="gen-field">
        <span class="gen-label">{t.count}</span>
        <select
          class="gen-input"
          value={String(call.count ?? 1)}
          onchange={(e) => edit('count', (e.currentTarget as HTMLSelectElement).value)}
        >
          {#each Array.from({ length: view.count_max }, (_, i) => i + 1) as many (many)}
            <option value={many}>{many}</option>
          {/each}
        </select>
      </label>
    {/if}

    <label class="gen-field">
      <span class="gen-label">{t.file}</span>
      <input
        class="gen-input"
        value={String(call.output_path ?? '')}
        oninput={(e) => edit('output_path', (e.currentTarget as HTMLInputElement).value)}
      />
    </label>
  {/if}

  <div class="gen-cost">
    <span class="gen-label">{t.cost}</span>
    <span class="gen-cost-text" class:pending={view?.price?.state === 'fetching'}>
      {priceSentence(view?.price, app.locale)}
    </span>
  </div>

  {#each view?.warnings ?? [] as warning}
    <div class="gen-warning">⚠ {warning}</div>
  {/each}
  {#each view?.dropped ?? [] as dropped}
    <!-- An input the endpoint has no field for would be dropped and paid for
         all the same: said here, before the person approves. -->
    <div class="gen-warning">
      ⚠ {droppedSentence(dropped, view?.resolved?.display_name ?? '', app.locale)}
    </div>
  {/each}
  {#if view?.can_cancel === false}
    <!-- A provider that cannot take a cancellation keeps working after Stop and
         bills in full: that is said here, before the money is spent. -->
    <div class="gen-warning">⚠ {t.cannotStop}</div>
  {/if}
  {#if error}
    <div class="gen-error">{t.cannot}: {error}</div>
  {:else if !ready.ok}
    <div class="gen-error">
      {t.cannot}: {ready.reason === 'no_prompt' ? t.noPrompt : t.noFile}
    </div>
  {/if}

  <div class="gen-actions">
    <button class="gen-btn primary" disabled={deciding || !ready.ok} onclick={() => void generate()}>
      {deciding ? t.wait : t.generate}
    </button>
    <button class="gen-btn" onclick={() => onreject?.(id)}>{t.cancel}</button>
  </div>
</div>

<style>
.gen {
  width: 100%; max-width: 800px; margin: 6px 0 8px;
  box-sizing: border-box;
  padding: 10px 12px;
  border: 1px solid color-mix(in srgb, var(--accent) 50%, transparent);
  border-radius: var(--r);
  background: var(--surface-2);
}
.gen-head { display: flex; flex-wrap: wrap; gap: 8px; align-items: baseline; }
.gen-title { font-size: 13px; color: var(--accent); }
.gen-model { font-size: 11px; color: var(--text-3); overflow-wrap: anywhere; }
.gen-why {
  margin-top: 4px; font-size: 13px; color: var(--text);
  white-space: pre-wrap; overflow-wrap: anywhere;
}
.gen-field { display: flex; flex-direction: column; gap: 2px; margin-top: 8px; }
.gen-label { font-size: 11px; color: var(--text-3); }
.gen-input {
  width: 100%; box-sizing: border-box;
  font-size: 13px; padding: 4px 8px; border-radius: var(--r-sm);
  border: 1px solid var(--border-2); background: var(--bg);
  color: var(--text); font-family: inherit;
}
.gen-input:focus { outline: none; border-color: color-mix(in srgb, var(--accent) 60%, transparent); }
.gen-prompt { resize: vertical; }
.gen-cost {
  display: flex; flex-wrap: wrap; gap: 6px; align-items: baseline;
  margin-top: 10px; font-size: 12px;
}
.gen-cost-text { color: var(--green); }
.gen-cost-text.pending { color: var(--text-3); }
.gen-warning { margin-top: 6px; font-size: 12px; color: var(--yellow); }
.gen-error { margin-top: 6px; font-size: 12px; color: var(--red); }
.gen-actions { display: flex; gap: 6px; margin-top: 10px; }
.gen-btn {
  font-size: 13px; padding: 4px 12px; border-radius: var(--r-sm);
  border: 1px solid var(--border-2); background: transparent; color: var(--text-2);
  cursor: pointer;
}
.gen-btn:hover:not(:disabled) { color: var(--text); border-color: var(--text-3); }
.gen-btn:disabled { opacity: 0.5; cursor: default; }
.gen-btn.primary {
  color: var(--accent); border-color: color-mix(in srgb, var(--accent) 50%, transparent);
}
@media (max-width: 640px) {
  .gen { width: calc(100% - 24px); }
}
</style>
