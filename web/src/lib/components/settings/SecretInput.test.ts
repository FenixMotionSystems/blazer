// A key field that no browser takes for a login.
//
// With `type="password"` Chrome ignores `autocomplete="new-password"` and the
// `data-*-ignore` hints: on adding a provider it offered to save the OpenRouter
// key as a password, with the model name (`meta/muse-ember-1.1:free`) as the
// user name (08-12). Chrome only offers that for password fields, so the key
// goes in a text field that is drawn masked.

import { test, expect } from 'bun:test';
import { mount, flushSync, target } from '$lib/testing/svelte-client';
import SecretInput from './SecretInput.svelte';

function render(props: Record<string, any> = {}) {
  const host = target();
  mount(SecretInput, { target: host, props: { id: 'k', value: '', ...props } });
  flushSync();
  return host.querySelector('input') as HTMLInputElement;
}

test('it is not a password field, so no browser offers to save it', () => {
  const input = render();
  expect(input.getAttribute('type')).toBe('text');
  expect(input.getAttribute('autocomplete')).toBe('off');
});

test('the key is drawn masked', () => {
  expect(render().classList.contains('secret-masked')).toBe(true);
});

test('id and placeholder reach the field', () => {
  const input = render({ id: 'new-provider-api-key', placeholder: '•••••' });
  expect(input.id).toBe('new-provider-api-key');
  expect(input.getAttribute('placeholder')).toBe('•••••');
});
