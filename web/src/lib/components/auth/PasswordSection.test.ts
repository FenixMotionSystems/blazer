// La tarjeta de la contraseña: la actual delante, la nueva dos veces, y el
// motivo dicho en el idioma de quien lee.
//
// Lo que se comprueba aquí es lo que puede salir mal sin un servidor: que los
// tres campos sean contraseñas de verdad (para que el navegador sepa cuál es
// cuál y ofrezca actualizar la guardada), y que una errata se pare en el
// cliente antes de gastar una llamada — la contraseña no se puede recuperar.

import { test, expect, describe, beforeEach } from 'bun:test';
import { mount, flushSync, stubFetch, target } from '$lib/testing/svelte-client';
import PasswordSection from './PasswordSection.svelte';
import { app } from '$lib/stores/app.svelte';

function render(): HTMLElement {
  const host = target();
  mount(PasswordSection, { target: host, props: {} });
  flushSync();
  return host;
}

function field(host: HTMLElement, id: string): HTMLInputElement {
  return host.querySelector(`#${id}`) as HTMLInputElement;
}

function type(input: HTMLInputElement, value: string): void {
  input.value = value;
  input.dispatchEvent(new Event('input', { bubbles: true }));
  flushSync();
}

function submit(host: HTMLElement): void {
  const button = Array.from(host.querySelectorAll('button')).find((b) =>
    (b.textContent ?? '').trim().length > 0 && b.type === 'button',
  ) as HTMLButtonElement;
  button.click();
  flushSync();
}

describe('Ajustes → Cuenta → Contraseña', () => {
  beforeEach(() => {
    stubFetch();
    app.locale = 'es';
  });

  test('los tres campos son contraseñas, y cada uno dice cuál es', () => {
    const host = render();
    const current = field(host, 'current-password');
    const fresh = field(host, 'new-password');
    const repeated = field(host, 'repeat-password');

    for (const input of [current, fresh, repeated]) {
      expect(input.type).toBe('password');
      expect(input.name).not.toBe('');
    }
    // La actual y las nuevas no son lo mismo para un gestor de contraseñas: es
    // lo que le permite ofrecer «actualizar» en vez de un alta nueva.
    expect(current.autocomplete).toBe('current-password');
    expect(fresh.autocomplete).toBe('new-password');
    expect(repeated.autocomplete).toBe('new-password');
  });

  test('una nueva de menos de ocho caracteres se dice sin llamar al servidor', () => {
    let calls = 0;
    globalThis.fetch = (async () => {
      calls += 1;
      return new Response('{}', { status: 200 });
    }) as unknown as typeof fetch;

    const host = render();
    type(field(host, 'current-password'), 'secreta-de-verdad');
    type(field(host, 'new-password'), 'corta');
    type(field(host, 'repeat-password'), 'corta');
    submit(host);

    expect(host.textContent).toContain('al menos 8 caracteres');
    expect(calls).toBe(0);
  });

  test('si las dos nuevas no coinciden, lo dice y no llama', () => {
    let calls = 0;
    globalThis.fetch = (async () => {
      calls += 1;
      return new Response('{}', { status: 200 });
    }) as unknown as typeof fetch;

    const host = render();
    type(field(host, 'current-password'), 'secreta-de-verdad');
    type(field(host, 'new-password'), 'otra-de-verdad');
    type(field(host, 'repeat-password'), 'otra-de-verdaz');
    submit(host);

    expect(host.textContent).toContain('no coinciden');
    expect(calls).toBe(0);
  });
});
