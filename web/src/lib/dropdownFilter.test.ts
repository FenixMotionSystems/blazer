import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { filterDropdownOptions, type DropdownFilterOption } from './dropdownFilter';

/**
 * An agent's model field holds every model this server serves: fifteen in the
 * mock, hundreds with a real catalogue, and a handful of providers whose ids
 * look nothing like their labels. Without a filter the only way to reach
 * «ornith» is to scroll and hope, which is the defect the TUI's profile editor
 * had and the settings screen never did (`providerSearch`).
 */
const OPTIONS: DropdownFilterOption[] = [
  { value: '', label: 'El que elija la persona (por defecto)' },
  { value: 'xiaomi-token-plan-ams/mimo-v2.6-flash', label: 'mimo-v2.6-flash · Xiaomi Token Plan (Europe)' },
  { value: 'xiaomi-token-plan-ams/mimo-v2.6-pro', label: 'mimo-v2.6-pro · Xiaomi Token Plan (Europe)' },
  { value: 'primalabs/primalabs-ai/MiMo-V2.6-Pro-RL', label: 'primalabs-ai/MiMo-V2.6-Pro-RL · PrimaLabs' },
  { value: 'primalabs/primalabs-ai/GLM-5.3-Flash', label: 'primalabs-ai/GLM-5.3-Flash · PrimaLabs' },
  { value: 'local/ornith-1.5-35b', label: 'ornith-1.5-35b · Local model' },
];

const values = (options: readonly DropdownFilterOption[]) => options.map((option) => option.value);

describe('filterDropdownOptions', () => {
  test('an empty filter leaves every option where it was', () => {
    expect(values(filterDropdownOptions(OPTIONS, '').matches)).toEqual(values(OPTIONS));
    expect(values(filterDropdownOptions(OPTIONS, '   ').matches)).toEqual(values(OPTIONS));
    expect(filterDropdownOptions(OPTIONS, '').error).toBeNull();
  });

  test('a plain word narrows the list by the model', () => {
    expect(values(filterDropdownOptions(OPTIONS, 'glm').matches)).toEqual([
      'primalabs/primalabs-ai/GLM-5.3-Flash',
    ]);
  });

  test('the provider label is searchable too, accents folded', () => {
    // Nobody knows which models PrimaLabs serves; they know the provider.
    expect(values(filterDropdownOptions(OPTIONS, 'primalabs').matches)).toEqual([
      'primalabs/primalabs-ai/MiMo-V2.6-Pro-RL',
      'primalabs/primalabs-ai/GLM-5.3-Flash',
    ]);
    expect(values(filterDropdownOptions(OPTIONS, 'suscripcion').matches)).toEqual([]);
    const accented: DropdownFilterOption[] = [
      { value: 'chatgpt', label: 'gpt-5.5 · ChatGPT (suscripción)' },
      { value: 'local', label: 'ornith-1.5-35b · Local model' },
    ];
    expect(values(filterDropdownOptions(accented, 'suscripcion').matches)).toEqual(['chatgpt']);
  });

  test('every word has to match, in any order', () => {
    expect(values(filterDropdownOptions(OPTIONS, 'europe mimo').matches)).toEqual([
      'xiaomi-token-plan-ams/mimo-v2.6-flash',
      'xiaomi-token-plan-ams/mimo-v2.6-pro',
    ]);
    expect(values(filterDropdownOptions(OPTIONS, 'primalabs miMo').matches)).toEqual([
      'primalabs/primalabs-ai/MiMo-V2.6-Pro-RL',
    ]);
  });

  test('a filter nobody answers is an empty list, not the whole catalogue', () => {
    expect(filterDropdownOptions(OPTIONS, 'no-existe-este-modelo').matches).toEqual([]);
    expect(filterDropdownOptions(OPTIONS, 'no-existe-este-modelo').error).toBeNull();
  });

  test('a half-typed regex is reported, not thrown', () => {
    // The list is a text box, so `open(` happens. The house rule: report it and
    // list nothing rather than blow up the panel.
    const result = filterDropdownOptions(OPTIONS, 'open(');
    expect(result.matches).toEqual([]);
    expect(result.error).not.toBeNull();
  });
});

const DROPDOWN_SOURCE = readFileSync(
  new URL('./components/ui/Dropdown.svelte', import.meta.url),
  'utf8',
);

const PANEL_SOURCE = readFileSync(
  new URL('./components/agentes/AgentProjectPanel.svelte', import.meta.url),
  'utf8',
);

describe('the dropdown that holds a long list', () => {
  test('draws its filter with the shared rules', () => {
    expect(DROPDOWN_SOURCE).toContain("from '$lib/dropdownFilter'");
    expect(DROPDOWN_SOURCE).toContain('filterDropdownOptions');
    expect(DROPDOWN_SOURCE).toContain('searchable');
  });
});

describe('the agent editor', () => {
  test('turns the filter on for its model field', () => {
    // The field the defect was reported on: «Modelo recomendado». A box on the
    // permission or the thinking picker would be noise, so it stays opt-in.
    const field = PANEL_SOURCE.slice(
      PANEL_SOURCE.indexOf('{copy.recommendedModel}'),
      PANEL_SOURCE.indexOf('{copy.agentModelHint}'),
    );
    expect(field).toContain('searchable');
  });
});
