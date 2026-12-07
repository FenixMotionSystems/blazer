<script lang="ts">
  // Ajustes → Personal en → Personalización (lote 156).
  //
  // Lo que ChatGPT llama «Personalización»: quién eres, qué le pides al agente y
  // con qué tono. No hay ninguna pantalla que decida por ti — el lote 148 puso
  // un detector de idioma en el bucle y Javiju lo prohibió: en el repositorio
  // abierto nada adivina por la persona.
  //
  // Guarda el bloque entero, vacío incluido: un campo en blanco es «borrado», y
  // el servidor lo dice no escribiendo la clave (`personalizationBody`).
  import { onMount } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import {
    fetchPersonalization,
    savePersonalization,
    settingsData,
  } from '$lib/stores/settingsData.svelte';
  import { TONE_AXES, type Personalization, type ToneAxis, type ToneAxisValue } from '$lib/personalization';

  const copy = $derived(copyFor(app.locale));

  /** A copy of what the server holds, so a half-typed page is never saved by
   *  accident and Cancelar es simply leaving. */
  let draft = $state<Personalization>(clone(settingsData.personalization));

  function clone(person: Personalization): Personalization {
    return {
      instructions: person.instructions,
      nickname: person.nickname,
      occupation: person.occupation,
      about: person.about,
      tone: { ...person.tone },
    };
  }

  // The section reads the server every time it opens — switching to another
  // section and back is a re-read, and that is how an edit made from the
  // terminal shows up here without a reload.
  onMount(() => {
    void fetchPersonalization();
  });

  // Y el borrador adopta lo que el servidor tiene cuando llega: montar no puede
  // pintar lo de la última vez que se abrió.
  $effect(() => {
    if (settingsData.personalizationFetched) {
      draft = clone(settingsData.personalization);
    }
  });

  function axisLabel(axis: ToneAxis): string {
    switch (axis) {
      case 'warmth':
        return copy.personToneWarmth;
      case 'enthusiasm':
        return copy.personToneEnthusiasm;
      case 'emoji':
        return copy.personToneEmoji;
      default:
        return copy.personToneStructure;
    }
  }

  function valueLabel(value: ToneAxisValue): string {
    switch (value) {
      case 'less':
        return copy.personToneLess;
      case 'more':
        return copy.personToneMore;
      default:
        return copy.personToneDefault;
    }
  }

  function pick(axis: ToneAxis, value: ToneAxisValue) {
    draft.tone[axis] = value;
  }

  async function save() {
    await savePersonalization(draft);
    if (settingsData.personalizationSaved) {
      draft = clone(settingsData.personalization);
    }
  }

  function reload() {
    void fetchPersonalization();
  }
</script>

<section class="card">
  <div class="card-label">{copy.personTitle}</div>
  <p class="hint-box" style="margin:0">{copy.personIntro}</p>

  {#if settingsData.personalizationError}
    <p class="hint-box person-error">{settingsData.personalizationError}</p>
  {/if}

  <div class="field">
    <label class="flabel" for="person-instructions">{copy.personInstructionsLabel}</label>
    <textarea
      id="person-instructions"
      class="finput person-textarea"
      rows="4"
      spellcheck="false"
      placeholder={copy.personInstructionsPlaceholder}
      bind:value={draft.instructions}
      disabled={settingsData.personalizationBusy}
    ></textarea>
    <div class="hint-box" style="margin-top:4px">{copy.personInstructionsHint}</div>
  </div>

  <div class="field">
    <label class="flabel" for="person-nickname">{copy.personNicknameLabel}</label>
    <input
      id="person-nickname"
      class="finput"
      type="text"
      autocomplete="off"
      placeholder={copy.personNicknamePlaceholder}
      bind:value={draft.nickname}
      disabled={settingsData.personalizationBusy}
    />
  </div>

  <div class="field">
    <label class="flabel" for="person-occupation">{copy.personOccupationLabel}</label>
    <input
      id="person-occupation"
      class="finput"
      type="text"
      autocomplete="off"
      placeholder={copy.personOccupationPlaceholder}
      bind:value={draft.occupation}
      disabled={settingsData.personalizationBusy}
    />
  </div>

  <div class="field">
    <label class="flabel" for="person-about">{copy.personAboutLabel}</label>
    <textarea
      id="person-about"
      class="finput person-textarea"
      rows="2"
      placeholder={copy.personAboutPlaceholder}
      bind:value={draft.about}
      disabled={settingsData.personalizationBusy}
    ></textarea>
  </div>

  <div class="field">
    <span class="flabel">{copy.personToneLabel}</span>
    <div class="hint-box" style="margin:0 0 8px">{copy.personToneHint}</div>
    {#each TONE_AXES as axis (axis)}
      <div class="person-axis">
        <span class="person-axis-name">{axisLabel(axis)}</span>
        <div class="preset-row">
          {#each ['less', 'default', 'more'] as const as value (value)}
            <button
              type="button"
              class="preset-btn"
              class:active-pill={draft.tone[axis] === value}
              aria-pressed={draft.tone[axis] === value}
              disabled={settingsData.personalizationBusy}
              onclick={() => pick(axis, value)}>{valueLabel(value)}</button>
          {/each}
        </div>
      </div>
    {/each}
  </div>

  <div class="person-actions">
    <button
      type="button"
      class="preset-btn person-save"
      disabled={settingsData.personalizationBusy}
      onclick={() => void save()}>{settingsData.personalizationBusy ? copy.personSaving : copy.personSave}</button>
    {#if settingsData.personalizationSaved}
      <span class="person-ok">{copy.personSaved}</span>
    {/if}
    <button type="button" class="preset-btn" onclick={reload}>{copy.personReload}</button>
  </div>

  {#if settingsData.personalizationFile}
    <p class="person-note">{copy.personFileHint}: <code>{settingsData.personalizationFile}</code></p>
  {/if}
  <p class="person-note">{copy.personAppliesNextTurn}</p>
</section>

<style>
  .person-textarea {
    resize: vertical;
    min-height: 64px;
    font-family: inherit;
    line-height: 1.45;
  }
  .person-axis {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
    margin-bottom: 8px;
  }
  .person-axis-name {
    min-width: 150px;
    font-size: 13px;
    color: var(--text-2);
  }
  .person-actions {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
    margin-top: 16px;
  }
  .person-save {
    border-color: var(--accent);
    color: var(--text);
  }
  .person-ok {
    font-size: 12px;
    color: var(--green, var(--accent));
  }
  .person-note {
    font-size: 12px;
    color: var(--text-3);
    margin: 10px 0 0;
    line-height: 1.45;
  }
  .person-note code {
    font-size: 11.5px;
    word-break: break-all;
  }
  .person-error {
    color: var(--yellow);
  }
</style>
