// Lote 163: a provider can be switched off without being deleted.
//
// The server keeps its key and settings in `providers.json` and sends
// `enabled: false` on the entry; a provider that is on carries no field at all,
// so the payload of an enabled provider is byte for byte what it was before.
// The rule is therefore `enabled !== false`, and it lives here because every
// picker of providers or of their models has to ask the same question.

import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import {
  isProviderEnabled,
  routesThatLeftProvider,
  selectableProviders,
} from './providerEnabled';

describe('is a provider on?', () => {
  test('a provider with no `enabled` field is on', () => {
    const provider: { id: string; enabled?: boolean } = { id: 'local' };
    expect(isProviderEnabled(provider)).toBe(true);
    expect(isProviderEnabled({ enabled: true })).toBe(true);
  });

  // The server leaves the field out for an enabled provider and writes it only
  // when someone turned it off. Reading it as "true unless false" is what keeps
  // an older server (and an older payload) working.
  test('only an explicit false turns it off', () => {
    expect(isProviderEnabled({ enabled: false })).toBe(false);
  });

  test('nothing at all is not a provider that is off', () => {
    expect(isProviderEnabled(undefined)).toBe(true);
    expect(isProviderEnabled(null)).toBe(true);
  });
});

describe('the list a picker offers', () => {
  const providers = [
    { id: 'home-box' },
    { id: 'old-cloud', enabled: false },
    { id: 'mistral', enabled: true },
  ];

  test('keeps the enabled ones, in the order the server sent them', () => {
    expect(selectableProviders(providers).map((provider) => provider.id)).toEqual([
      'home-box',
      'mistral',
    ]);
  });

  // `conn.backend` is null until the first snapshot arrives; a picker that reads
  // it before then must list nothing, not throw.
  test('no list is no providers', () => {
    expect(selectableProviders(undefined)).toEqual([]);
    expect(selectableProviders(null)).toEqual([]);
  });

  test('the objects themselves come back untouched', () => {
    const off = providers.map((provider) => ({ ...provider }));
    expect(selectableProviders(off)[0]).toBe(off[0]);
  });
});

describe('the routes a switched-off provider used to answer', () => {
  const routes = { vision: 'old-cloud', title: 'old-cloud', ocr: 'mistral' };

  test('names only the routes that pointed at this provider', () => {
    expect(routesThatLeftProvider(routes, 'old-cloud')).toEqual(['vision', 'title']);
    expect(routesThatLeftProvider(routes, 'mistral')).toEqual(['ocr']);
  });

  test('a provider nobody routed to has none', () => {
    expect(routesThatLeftProvider(routes, 'home-box')).toEqual([]);
  });

  test('an absent map is no routes', () => {
    expect(routesThatLeftProvider(undefined, 'old-cloud')).toEqual([]);
    expect(routesThatLeftProvider({}, 'old-cloud')).toEqual([]);
  });

  // The sentence names the routes in the order the server documents them, not
  // in whatever order JSON happened to keep: `title` before `vision` reads like
  // a different sentence every reload otherwise.
  test('the routes come out in the documented order', () => {
    expect(routesThatLeftProvider({ title: 'x', vision: 'x', agent: 'x' }, 'x')).toEqual([
      'agent',
      'vision',
      'title',
    ]);
  });

  test('a route this build does not know is still named, after the known ones', () => {
    expect(routesThatLeftProvider({ zebra: 'x', vision: 'x' }, 'x')).toEqual(['vision', 'zebra']);
  });
});

/**
 * The rule has to be the same everywhere, so the pickers import it from this
 * module instead of carrying their own `enabled !== false`. A picker that adds
 * the check by hand is how the two surfaces drift apart.
 *
 * Ajustes → Providers is deliberately absent: that list is the one place a
 * switched-off provider must still be drawn, or it could never come back.
 */
describe('every picker asks this module', () => {
  const PICKERS = [
    './components/ModelSelector.svelte',
    './components/chat/ModelChip.svelte',
    './components/coder/JobForm.svelte',
    './components/agentes/AgentProjectPanel.svelte',
    './components/settings/sections/RoutingSection.svelte',
    './components/settings/sections/ResearchSection.svelte',
    // One local-slots card per provider is enumerated there.
    './components/settings/SettingsView.svelte',
    './stores/modelSelection.svelte.ts',
  ];

  for (const path of PICKERS) {
    test(`${path} filters with the shared helper`, () => {
      const source = readFileSync(new URL(path, import.meta.url), 'utf8');
      expect(source).toContain("from '$lib/providerEnabled'");
    });
  }
});
