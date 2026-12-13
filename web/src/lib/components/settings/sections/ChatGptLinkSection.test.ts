// Lote 222, punto 6: «Copiar» junto a la orden `blazer chatgpt push-login`.
//
// The needs_push state used to show the order as a button that copied when
// clicked — an affordance nobody guesses. The decision (tanda A7, lote 86's
// ficha, option 3): a «Copiar» button beside the order, visible.

import { beforeEach, describe, expect, test } from 'bun:test';
import { mount, target, tick, stubFetch } from '$lib/testing/svelte-client';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { I18N } from '$lib/i18n';

const ChatGptLinkSection = (await import('./ChatGptLinkSection.svelte')).default;

// The component's own status poll: the server says the login has to travel
// from the machine with the browser.
const NEEDS_PUSH = { state: 'needs_push' };

async function render(locale: 'es' | 'en' = 'es'): Promise<void> {
  conn.config.serverUrl = 'http://aura.example';
  app.locale = locale;
  mount(ChatGptLinkSection, { target: target(), props: {} });
  // The status fetch lands a microtask after mount.
  await tick();
  await new Promise((resolve) => setTimeout(resolve, 0));
  await tick();
}

function copyButton(): HTMLButtonElement | undefined {
  return Array.from(document.querySelectorAll('button')).find(
    (button) => (button.textContent ?? '').trim() === I18N.es.chatgptCopyCommand,
  );
}

beforeEach(() => {
  stubFetch();
  globalThis.fetch = (async () =>
    new Response(JSON.stringify(NEEDS_PUSH), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    })) as unknown as typeof fetch;
  // The legacy copy path: happy-dom has no real clipboard, and the point is
  // the button's behaviour, not the OS.
  (document as Document & { execCommand: () => boolean }).execCommand = () => true;
});

describe('la orden del push-login', () => {
  test('lleva un botón «Copiar» al lado, y la orden deja de ser un botón escondido', async () => {
    await render();
    const html = document.body.innerHTML;
    expect(html).toContain('blazer chatgpt push-login');
    expect(html).toContain('http://aura.example');
    expect(copyButton()).toBeDefined();
    // The order itself is not the button anymore: one affordance, on screen.
    expect(html).not.toContain(I18N.es.chatgptClickToCopy);
  });

  test('al pulsarlo, dice «Copiado»', async () => {
    await render();
    copyButton()!.click();
    // The copy is async: let its microtasks land before reading the label.
    await new Promise((resolve) => setTimeout(resolve, 0));
    await tick();
    const button = Array.from(document.querySelectorAll('button')).find(
      (btn) => (btn.textContent ?? '').trim() === I18N.es.copied,
    );
    expect(button).toBeDefined();
  });

  test('el botón habla el idioma de la pantalla', async () => {
    await render('en');
    const button = Array.from(document.querySelectorAll('button')).find(
      (btn) => (btn.textContent ?? '').trim() === I18N.en.chatgptCopyCommand,
    );
    expect(button).toBeDefined();
  });
});
