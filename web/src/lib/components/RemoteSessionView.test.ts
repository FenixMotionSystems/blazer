// El modo de permisos de una sesión que corre en el PC de alguien: se elige con
// el desplegable de la web, nunca con el `<select>` del sistema (decisión del
// dueño, 07-08: en TODA la web). La vista se monta de verdad; sin vista del
// servidor no hay socket (el store solo abre uno en modo servidor), así que lo
// que se prueba es la cabecera y su control.

import { beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target } from '$lib/testing/svelte-client';
import RemoteSessionView from './RemoteSessionView.svelte';
import { app } from '$lib/stores/app.svelte';
import { I18N } from '$lib/i18n';

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  app.locale = 'es';
  app.activeRemoteId = 'r-sin-vista';
});

describe('el modo de permisos de una sesión del PC', () => {
  test('se elige con el desplegable propio, no con el del sistema', () => {
    mount(RemoteSessionView, { target: target(), props: {} });
    flushSync();

    expect(document.querySelector('.remote-mode select')).toBeNull();
    expect(document.querySelector('select')).toBeNull();

    const trigger = document.querySelector('.remote-mode .dropdown-trigger');
    expect(trigger).not.toBeNull();
    // La fila lleva el nombre del modo que la TUI conoce, no su id.
    expect(trigger?.textContent?.trim()).toBe(I18N.es.remoteModeChat);
  });
});
