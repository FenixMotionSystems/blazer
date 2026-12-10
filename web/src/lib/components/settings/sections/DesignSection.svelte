<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import { design, saveDesign } from '$lib/stores/design.svelte';
  import {
    ACCENT_IDS,
    ACCENTS,
    BASE_FONT_PX,
    DEFAULT_DESIGN,
    FONT_STEP_MAX,
    FONT_STEP_MIN,
    type AccentId,
    type AnswerStyle,
    type ModelPlacement,
  } from '$lib/design';
  import { copyFor } from '$lib/i18n';
  // The swatch shows the accent as it would look on the base in use: Fénix is
  // dark-based, so its swatches are the dark ones.
  import { accentFollowsDesign, isDarkTheme, type Theme } from '$lib/theme';
  import { setTheme } from '$lib/stores/app.svelte';

  const copy = $derived(copyFor(app.locale));

  // Fénix is picked here even though it is also in General: it is a theme, not
  // an accent, and looking for it under «Color de acento» is what nobody did
  // (lot 172). The same `setTheme` as General, so both say the same thing.
  const THEME_CHOICES: { id: Theme; label: string }[] = $derived([
    { id: 'dark', label: copy.themeDark },
    { id: 'light', label: copy.themeLight },
    { id: 'fenix', label: copy.themeFenix },
  ]);
  /** With Fénix the accent never reaches the screen: its red rules. */
  const accentApplies = $derived(accentFollowsDesign(app.theme));

  // Derived, not a plain constant: the names are text, so switching the language
  // while this section is open has to rename the swatches too.
  const ACCENT_NAMES = $derived<Record<AccentId, string>>({
    purple: copy.designAccentPurple,
    blue: copy.designAccentBlue,
    teal: copy.designAccentTeal,
    green: copy.designAccentGreen,
    orange: copy.designAccentOrange,
    red: copy.designAccentRed,
    pink: copy.designAccentPink,
  });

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

  function stepFont(delta: number) {
    const next = Math.min(FONT_STEP_MAX, Math.max(FONT_STEP_MIN, design.fontStep + delta));
    if (next === design.fontStep) return;
    design.fontStep = next;
    saveDesign();
  }

  function resetFont() {
    design.fontStep = DEFAULT_DESIGN.fontStep;
    saveDesign();
  }
</script>

<section class="card">
  <div class="card-label">{copy.settingsNavDesign}</div>

  <div class="field">
    <span class="flabel">{copy.settingsTheme}</span>
    <div class="preset-row">
      {#each THEME_CHOICES as choice (choice.id)}
        <button
          type="button"
          class="preset-btn"
          class:active-pill={app.theme === choice.id}
          aria-pressed={app.theme === choice.id}
          onclick={() => setTheme(choice.id)}
        >{choice.label}</button>
      {/each}
    </div>
  </div>

  <div class="field">
    <span class="flabel">{copy.designAccent}</span>
    <div class="swatch-row">
      {#each ACCENT_IDS as id}
        <button
          type="button"
          class="swatch"
          class:selected={design.accent === id}
          style="background: {ACCENTS[id][isDarkTheme(app.theme) ? 'dark' : 'light']};"
          aria-label={ACCENT_NAMES[id]}
          aria-pressed={design.accent === id}
          title={ACCENT_NAMES[id]}
          onclick={() => pickAccent(id)}
        ></button>
      {/each}
    </div>
    <!-- With Fénix the accent is not visible: saying so beats seven colours
         that do nothing (lot 172). -->
    {#if !accentApplies}
      <div class="hint-box">{copy.designAccentFenixHint}</div>
    {/if}
  </div>

  <div class="field">
    <span class="flabel">{copy.designModelPlacement}</span>
    <div class="preset-row">
      <button class="preset-btn" class:active-pill={design.modelPlacement === 'favorites'} onclick={() => pickPlacement('favorites')}>{copy.designPlacementFavorites}</button>
      <button class="preset-btn" class:active-pill={design.modelPlacement === 'pill'} onclick={() => pickPlacement('pill')}>{copy.designPlacementPill}</button>
    </div>
    <div class="hint-box" style="margin-top:4px">{copy.designPlacementHint}</div>
  </div>

  <div class="field">
    <span class="flabel">{copy.designAnswerStyle}</span>
    <div class="preset-row">
      <button class="preset-btn" class:active-pill={design.answerStyle === 'card'} onclick={() => pickAnswerStyle('card')}>{copy.designAnswerCard}</button>
      <button class="preset-btn" class:active-pill={design.answerStyle === 'plain'} onclick={() => pickAnswerStyle('plain')}>{copy.designAnswerPlain}</button>
    </div>
  </div>

  <div class="field">
    <span class="flabel">{copy.designFontSize}</span>
    <div class="preset-row font-row">
      <button
        type="button"
        class="preset-btn"
        aria-label={copy.designFontSmaller}
        title={copy.designFontSmaller}
        disabled={design.fontStep <= FONT_STEP_MIN}
        onclick={() => stepFont(-1)}>A−</button>
      <span class="font-value" aria-live="polite">{BASE_FONT_PX + design.fontStep} px</span>
      <button
        type="button"
        class="preset-btn"
        aria-label={copy.designFontLarger}
        title={copy.designFontLarger}
        disabled={design.fontStep >= FONT_STEP_MAX}
        onclick={() => stepFont(1)}>A+</button>
      <button
        type="button"
        class="preset-btn"
        disabled={design.fontStep === DEFAULT_DESIGN.fontStep}
        onclick={resetFont}>{copy.designFontReset}</button>
    </div>
    <div class="hint-box" style="margin-top:4px">{copy.designFontHint}</div>
  </div>
</section>

<style>
  .font-row {
    align-items: center;
  }
  .font-value {
    min-width: 48px;
    text-align: center;
    font-variant-numeric: tabular-nums;
    color: var(--text);
  }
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
