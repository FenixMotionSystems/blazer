<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import { design, saveDesign } from '$lib/stores/design.svelte';
  import { ACCENT_IDS, ACCENTS, type AccentId, type AnswerStyle, type ModelPlacement } from '$lib/design';

  const ACCENT_NAMES: Record<AccentId, string> = {
    purple: 'Morado',
    blue: 'Azul',
    teal: 'Turquesa',
    green: 'Verde',
    orange: 'Naranja',
    red: 'Rojo',
    pink: 'Rosa',
  };

  function pickAccent(id: AccentId) {
    design.accent = id;
    saveDesign();
  }

  function pickPlacement(value: ModelPlacement) {
    design.modelPlacement = value;
    saveDesign();
  }

  function pickAnswerStyle(value: AnswerStyle) {
    design.answerStyle = value;
    saveDesign();
  }
</script>

<section class="card">
  <div class="card-label">Diseño</div>

  <div class="field">
    <span class="flabel">Color de acento</span>
    <div class="swatch-row">
      {#each ACCENT_IDS as id}
        <button
          type="button"
          class="swatch"
          class:selected={design.accent === id}
          style="background: {ACCENTS[id][app.theme]};"
          aria-label={ACCENT_NAMES[id]}
          aria-pressed={design.accent === id}
          title={ACCENT_NAMES[id]}
          onclick={() => pickAccent(id)}
        ></button>
      {/each}
    </div>
  </div>

  <div class="field">
    <span class="flabel">Dónde eliges el modelo</span>
    <div class="preset-row">
      <button class="preset-btn" class:active-pill={design.modelPlacement === 'favorites'} onclick={() => pickPlacement('favorites')}>Favoritos en el cuadro de texto</button>
      <button class="preset-btn" class:active-pill={design.modelPlacement === 'pill'} onclick={() => pickPlacement('pill')}>Píldora arriba</button>
    </div>
    <div class="hint-box" style="margin-top:4px">Favoritos: un menú corto junto al botón de enviar. Píldora: el selector de arriba, como hasta ahora.</div>
  </div>

  <div class="field">
    <span class="flabel">Estilo de las respuestas</span>
    <div class="preset-row">
      <button class="preset-btn" class:active-pill={design.answerStyle === 'card'} onclick={() => pickAnswerStyle('card')}>En tarjeta</button>
      <button class="preset-btn" class:active-pill={design.answerStyle === 'plain'} onclick={() => pickAnswerStyle('plain')}>Sobre el fondo</button>
    </div>
  </div>
</section>

<style>
  .swatch-row {
    display: flex;
    flex-wrap: wrap;
    gap: 10px;
  }
  .swatch {
    width: 28px;
    height: 28px;
    border-radius: 50%;
    border: 1px solid var(--border-2);
    cursor: pointer;
    padding: 0;
    transition: box-shadow 0.15s;
  }
  .swatch:hover {
    transform: translateY(-1px);
  }
  .swatch.selected {
    box-shadow: 0 0 0 2px var(--surface-2), 0 0 0 4px var(--accent);
  }
</style>
