// The Coder's repository field, mounted for real: a long list opens with a box
// on top, the box holds the focus, and the keyboard never has to reach for the
// mouse. The filtering rules themselves are proved in `$lib/dropdownFilter.test.ts`;
// this checks what a person sees and touches.

import { beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, target } from '$lib/testing/svelte-client';
import Dropdown from './Dropdown.svelte';
import { app } from '$lib/stores/app.svelte';

const REPOS = [
  'FenixMotionSystems/blazer',
  'FenixMotionSystems/blazer-coder-playground',
  'FenixMotionSystems/studio-deck',
  'FenixMotionSystems/orbit-api',
  'FenixMotionSystems/orbit-deck',
  'acme/correo',
  'acme/Fénix-panel',
  'acme/lora-gimnasio',
  'acme/kicad-mcp',
];

const SHORT = REPOS.slice(0, 8);

function optionsOf(list: string[]) {
  return list.map((repo) => ({ value: repo, label: repo }));
}

function openDropdown(list: string[], picked: string[] = []) {
  mount(Dropdown, {
    target: target(),
    props: {
      options: optionsOf(list),
      value: '',
      onchange: (value: string) => picked.push(value),
    },
  });
  flushSync();
  const trigger = document.querySelector('.dropdown-trigger') as HTMLButtonElement;
  trigger.click();
  flushSync();
  return { trigger, picked };
}

function filterInput(): HTMLInputElement {
  return document.querySelector('.dropdown-filter') as HTMLInputElement;
}

function rows(): string[] {
  return [...document.querySelectorAll('.dropdown-option')].map((row) => row.textContent?.trim() ?? '');
}

function type(text: string): void {
  const input = filterInput();
  input.value = text;
  input.dispatchEvent(new Event('input', { bubbles: true }));
  flushSync();
}

function press(key: string): void {
  const target = (document.activeElement ?? document.body) as HTMLElement;
  target.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
  flushSync();
}

function activeOptionId(): string | null {
  const owner = (document.activeElement ?? document.body) as HTMLElement;
  const id = owner.getAttribute('aria-activedescendant');
  return id;
}

describe('the dropdown with a long list', () => {
  beforeEach(() => {
    app.locale = 'es';
  });

  test('a short list has no box; a long one does', () => {
    const { trigger } = openDropdown(SHORT);
    expect(document.querySelector('.dropdown-filter')).toBeNull();
    expect(rows()).toHaveLength(SHORT.length);
    trigger.click();
    flushSync();

    openDropdown(REPOS);
    expect(document.querySelector('.dropdown-filter')).not.toBeNull();
    expect(rows()).toHaveLength(REPOS.length);
  });

  test('opening puts the caret in the box', () => {
    openDropdown(REPOS);
    expect(document.activeElement).toBe(filterInput());
  });

  test('typing narrows the rows, accents and case folded', () => {
    openDropdown(REPOS);
    type('orbit');
    expect(rows()).toEqual(['FenixMotionSystems/orbit-api', 'FenixMotionSystems/orbit-deck']);

    type('FÉNIX-PANEL');
    expect(rows()).toEqual(['acme/Fénix-panel']);
  });

  test('a repo is found by its own name, without the owner', () => {
    openDropdown(REPOS);
    type('orbit-api');
    expect(rows()).toEqual(['FenixMotionSystems/orbit-api']);
  });

  test('nothing matching says so instead of leaving an empty panel', () => {
    openDropdown(REPOS);
    type('no-existe-este-repo');
    expect(rows()).toEqual([]);
    expect(document.querySelector('.dropdown-note')?.textContent).toContain('Sin resultados');
  });

  test('the arrows move the highlight and Enter picks it', () => {
    const { picked } = openDropdown(REPOS);
    const list = document.querySelector('[role="listbox"]');
    expect(list).not.toBeNull();
    // The first row is already the active one: it is what Enter would take.
    expect(document.getElementById(activeOptionId() ?? '')?.textContent?.trim()).toBe(REPOS[0]);

    press('ArrowDown');
    expect(document.getElementById(activeOptionId() ?? '')?.textContent?.trim()).toBe(REPOS[1]);

    press('ArrowUp');
    expect(document.getElementById(activeOptionId() ?? '')?.textContent?.trim()).toBe(REPOS[0]);

    press('ArrowDown');
    press('Enter');
    expect(picked).toEqual([REPOS[1]]);
    expect(document.querySelector('.dropdown-pop')).toBeNull();
  });

  test('typing resets the highlight to the first row that is left', () => {
    openDropdown(REPOS);
    type('acme');
    expect(document.getElementById(activeOptionId() ?? '')?.textContent?.trim()).toBe('acme/correo');
    press('ArrowDown');
    press('ArrowDown');
    type('acme orbit');
    expect(rows()).toEqual([]);
    type('acme');
    expect(document.getElementById(activeOptionId() ?? '')?.textContent?.trim()).toBe('acme/correo');
  });

  test('Escape closes and hands the focus back to the button', () => {
    const { trigger } = openDropdown(REPOS);
    type('orbit');
    press('Escape');
    expect(document.querySelector('.dropdown-pop')).toBeNull();
    expect(document.activeElement).toBe(trigger);
    expect(trigger.getAttribute('aria-expanded')).toBe('false');
  });

  test('a chosen row reports its value and closes', () => {
    const { picked } = openDropdown(REPOS);
    type('orbit');
    const row = [...document.querySelectorAll('.dropdown-option')].find(
      (option) => option.textContent?.trim() === 'FenixMotionSystems/orbit-deck',
    ) as HTMLButtonElement;
    row.click();
    flushSync();
    expect(picked).toEqual(['FenixMotionSystems/orbit-deck']);
    expect(document.querySelector('.dropdown-pop')).toBeNull();
  });
});

// A field with nothing to choose yet (a session that is not connected) used to
// be a `<select>` with `disabled`. The list must not open there either: a click
// that lands on a row would be a choice that cannot be sent anywhere.
describe('the dropdown that is off', () => {
  test('does not open its list and reports nothing', () => {
    const picked: string[] = [];
    mount(Dropdown, {
      target: target(),
      props: {
        options: optionsOf(SHORT),
        value: SHORT[0],
        onchange: (value: string) => picked.push(value),
        disabled: true,
      },
    });
    flushSync();
    const trigger = document.querySelector('.dropdown-trigger') as HTMLButtonElement;
    expect(trigger.disabled).toBe(true);
    expect(trigger.textContent?.trim()).toBe(SHORT[0]);
    trigger.click();
    flushSync();
    expect(document.querySelector('.dropdown-pop')).toBeNull();
    expect(picked).toEqual([]);
  });
});
