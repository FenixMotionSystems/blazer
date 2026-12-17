import { describe, expect, test } from 'bun:test';
import { I18N } from './i18n';

const ES = I18N.es as Record<string, string>;
const EN = I18N.en as Record<string, string>;

/**
 * Keys whose Spanish value is legitimately the same as the English one.
 *
 * An entry here is a promise that the value cannot be translated, never a way
 * to silence an untranslated string: when Spanish has a word for it, the fix
 * is to translate the copy, not to add a line below.
 *
 * Entries pin the exact value on purpose. A key allowlisted as 'Chat' does not
 * let that key drift later to another identical value, and an entry that stops
 * being identical (because someone translated it, or English moved) is reported
 * as stale so the list cannot grow by inertia.
 */
const IDENTICAL_BY_DESIGN: Record<string, string> = {
  // Product names, the remote helper binary and model vendors: they are the
  // reference, so they read the same in both languages.
  blazer: 'Blazer',
  blazerRemote: 'blazer-remote',
  engineOllama: 'Ollama',
  engineLlamacpp: 'llama.cpp',
  engineLmStudio: 'LM Studio',
  engineOpenRouter: 'OpenRouter',
  cardsLoras: 'LoRA',
  // Network technology names, not words: LAN stays LAN and Tailscale is a brand.
  lanTailscale: 'LAN / Tailscale',
  sourceLan: 'LAN / Tailscale',
  // A shell command the reader copies verbatim; translating it would break it.
  permissionsPlaceholder: 'bash(git push*)',
  // Spanish words the dictionary spells exactly the same way, plus the YOLO
  // acronym the es block already uses for that permission mode.
  chat: 'Chat',
  remoteModeChat: 'Chat',
  remoteModePlan: 'Plan',
  remoteModeYolo: 'YOLO',
  remoteModeAuto: 'Auto',
  reasoningEffortAuto: 'Auto',
  no: 'No',
  modelDataNo: 'no',
  modelDataAudio: 'Audio',
  pipelineError: 'error',
  toggleerror: 'error',
  spendTotal: 'Total',
  // The settings nav groups "Personal", "Models"… — «Personal» is a Spanish
  // word spelled exactly like the English one, and the skills screen counts
  // them with the loanword «skill», as the rest of that copy does.
  settingsGroupPersonal: 'Personal',
  skillsCountOne: 'skill',
  skillsCountMany: 'skills',
  // Technical vocabulary the es block already uses in its own sentences, so
  // translating it only here would contradict the copy around it.
  coder: 'Coder', // "El coder no está disponible en este servidor."
  apiKey: 'API key', // "El modo directo guarda la API key…"
  apiKeys: 'API keys', // "…para gestionar API keys."
  endpoint: 'Endpoint', // "Sin endpoint", "a qué endpoint apunta"
  engine: 'Engine', // "Engine / protocolo"
  providers: 'Providers', // "Mis providers", "No hay providers configurados"
  spendTokens: 'Tokens', // "{before} → {after} tokens"
  // The unit in the panel's trial line ("1.234 tokens"): Spanish uses the same
  // loanword, and translating it here would contradict `spendTokens` above.
  probeTrialTokens: 'tokens',
  sourceCloud: 'Cloud', // "un modelo cloud potente", "local, LAN/Tailscale o cloud"
  routing: 'Routing', // "Routing de Visión y OCR"
  canvas: 'Canvas', // "Canvas — editor en vivo con preview"
  canvasEmptyTitle: 'Canvas',
  // «Plan» is a Spanish word spelled exactly like the English one — the
  // research panel's Plan tab and the server's Plan phase label.
  researchTabPlan: 'Plan',
  researchPhasePlan: 'Plan',
  // A repo slug is an address, not prose: it is typed the same in both
  // languages (the field around it says "Repositorio"/"Repository"), and the
  // form is `owner/repo` because the server appends it to github.com.
  repoPlaceholder: 'owner/repo',
  // A fal model id is an address too, and the field's label around it is
  // translated ("Id del modelo en fal" / "Model id on fal").
  generationFalIdPlaceholder: 'microsoft/mai-image-2.7',
  // The capabilities a piece turns on are named after the product they reach:
  // the brand is the word in both languages (pieces.ts, `piecesCapability_*`).
  // A nickname is a person's own name, not a word to translate (lote 156): the
  // example in the field is whatever the reader is called.
  personNicknamePlaceholder: 'Alex',
  // «Emoji» is spelled the same in both languages, and it is the word the
  // interface already uses in Spanish.
  personToneEmoji: 'Emoji',
  piecesCapability_youtube: 'YouTube',
  piecesCapability_github: 'GitHub',
  piecesCapability_figma: 'Figma',
  // The same word in both languages.
  memoryGeneral: 'General',
  memoryLocal: 'Local',
  // Route names (lote 163) that are technology names, not words: OCR is the
  // acronym the Spanish copy already uses, and «embeddings» is the loanword it
  // already uses for the models that produce them (`showAllModelsHint`).
  disabledRoute_ocr: 'OCR',
  disabledRoute_embeddings: 'embeddings',
  // The header of the price column in the models modal: dollars per million
  // tokens. A unit is not translated (lot 172).
  modelsColumnPrice: '$ / M',
};

/** Keys whose Spanish value is still the English copy and are not justified. */
function untranslatedKeys(): string[] {
  return Object.keys(ES)
    .filter((key) => key in EN && ES[key] === EN[key] && !(key in IDENTICAL_BY_DESIGN))
    .map((key) => `${key}: ${JSON.stringify(ES[key])}`);
}

describe('i18n', () => {
  test('es and en expose the same keys', () => {
    const missingInEn = Object.keys(ES).filter((key) => !(key in EN));
    const missingInEs = Object.keys(EN).filter((key) => !(key in ES));

    expect(missingInEn).toEqual([]);
    expect(missingInEs).toEqual([]);
  });

  test('every Spanish value is actually Spanish', () => {
    const untranslated = untranslatedKeys();
    if (untranslated.length > 0) {
      throw new Error(
        `${untranslated.length} Spanish value(s) are still the English copy. Translate them in the ` +
          `es block, or add the key to IDENTICAL_BY_DESIGN if it genuinely cannot be translated:\n  ` +
          untranslated.join('\n  '),
      );
    }
  });

  test('the empty model list says there are no models yet and asks for a refresh', () => {
    // A provider can be added without a model. Until its list arrives there is
    // nothing to pick, so the selector has to say so and point at the refresh —
    // in the person's language.
    expect(ES.noModelsLoaded).toBe('sin modelos todavía: refresca');
    expect(EN.noModelsLoaded).toBe('No models yet: refresh');
  });

  test('the add-provider form says the initial model is optional', () => {
    expect(ES.initialModelOptional).toContain('Opcional');
    expect(EN.initialModelOptional).toContain('Optional');
  });

  // The placeholder was `github.com/user/repo`, and the server turns the field
  // into `https://github.com/{repo}.git` — so that example asked for
  // `https://github.com/github.com/user/repo.git`. What the field takes is
  // `owner/repo` (protocol.rs's LaunchCoderJob).
  test('the repository placeholder shows the format the server accepts', () => {
    expect(ES.repoPlaceholder).toBe('owner/repo');
    expect(EN.repoPlaceholder).toBe('owner/repo');
  });

  // Batch 125, item 7: the lock over the coder blamed «blazer-remote» — an
  // internal label — for something the runner explains. The words name what is
  // missing, and nothing on screen says «blazer-remote».
  test('the coder lock names no internal label', () => {
    for (const copy of [ES, EN]) {
      for (const key of ['coderLocked', 'coderLockedTitle', 'coderUnavailable']) {
        expect(copy[key]).not.toContain('blazer-remote');
        expect(copy[key]).not.toContain('blazerCoder');
      }
    }
    expect(EN.coderLocked).toContain('runner');
    expect(EN.coderLockedTitle).toContain('runner');
  });

  // Batch 125, item 4: the hint under "Base branch" said the agent would create
  // `{base}-coder`, and the server makes `blazer-auto-<8 hex>` (coder.rs). A
  // hint naming a branch nobody will ever see is worse than no hint.
  test('the branch hint names the branch the server really creates', () => {
    for (const copy of [ES, EN]) {
      expect(copy.baseBranchHint).toContain('blazer-auto');
      expect(copy.baseBranchHint).not.toContain('-coder');
    }
  });

  test('the allowlist holds no stale entries', () => {
    const stale: string[] = [];
    for (const [key, allowed] of Object.entries(IDENTICAL_BY_DESIGN)) {
      if (!(key in ES) || !(key in EN)) {
        stale.push(`${key}: no longer in both locales, drop the entry`);
      } else if (ES[key] !== allowed) {
        stale.push(`${key}: es is ${JSON.stringify(ES[key])}, allowlist pins ${JSON.stringify(allowed)}`);
      } else if (ES[key] !== EN[key]) {
        stale.push(`${key}: es and en differ now, drop the entry`);
      }
    }

    if (stale.length > 0) {
      throw new Error(`IDENTICAL_BY_DESIGN needs cleaning:\n  ${stale.join('\n  ')}`);
    }
  });

  // Lote 163: a provider can be switched off without being deleted. Its row in
  // Ajustes → Providers says which of the two states it is in, in the reader's
  // language — the switch is the only thing that turns it back on.
  test('the provider switch is labelled «Activo» / «Enabled» and off is «Desactivado» / «Disabled»', () => {
    expect(ES.providerEnabledOn).toBe('Activo');
    expect(EN.providerEnabledOn).toBe('Enabled');
    expect(ES.providerEnabledOff).toBe('Desactivado');
    expect(EN.providerEnabledOff).toBe('Disabled');
  });

  // Off is not deleted, and the row has to say so: the person is looking at a
  // provider whose key is still there and needs to know why it is not used.
  test('the off row says the key and the settings are kept', () => {
    expect(ES.providerDisabledKeeps).toContain('clave');
    expect(ES.providerDisabledKeeps).toContain('ajustes');
    expect(EN.providerDisabledKeeps).toContain('key');
    expect(EN.providerDisabledKeeps).toContain('settings');
  });

  test('the route that fell back says so, and names the routes it is given', () => {
    for (const copy of [ES, EN]) {
      expect(copy.providerDisabledRoutes).toContain('{routes}');
    }
    expect(ES.providerDisabledRoutes).toContain('Esta ruta usaba este proveedor; ahora contesta otro');
    expect(EN.providerDisabledRoutes).toContain(
      'This route used this provider; another one answers now',
    );
  });

  // The server names routes in machine words (`web_filter`, `fim`). Every one
  // it can report has a word for a person, or the note would print half of it
  // in English inside a Spanish sentence.
  test('every route the server reports has a name in both languages', () => {
    const routes = [
      'agent',
      'fim',
      'vision',
      'oracle',
      'ocr',
      'title',
      'web_filter',
      'decision',
      'designer',
      'embeddings',
    ];
    for (const route of routes) {
      expect(ES[`disabledRoute_${route}`]).toBeTruthy();
      expect(EN[`disabledRoute_${route}`]).toBeTruthy();
      expect(ES[`disabledRoute_${route}`]).not.toContain('_');
      expect(EN[`disabledRoute_${route}`]).not.toContain('_');
    }
  });
});
