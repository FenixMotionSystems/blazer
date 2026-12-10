// Ir a un sitio, sin hablar con el router.
//
// `routes.ts` dice qué es cada dirección y aquí se le hace a la app. El módulo
// no importa `$app/navigation` a propósito: lo cargan pantallas que se prueban
// sin SvelteKit (la barra lateral, los Ajustes, una sección de Ajustes) y el
// router virtual no existe fuera de la app. Quien escribe la dirección en el
// historial es el puente de `+layout.svelte`, mirando el estado.

import { APP_HOST } from '$lib/runtime';
import {
  app,
  loadChatSession,
  openCoderHome,
  openCoderJob,
  openRemoteSession,
  showServerChatSession,
  startNewChat,
} from '$lib/stores/app.svelte';
import { conn, isServerMode } from '$lib/stores/connection.svelte';
import { restoreSessionModel } from '$lib/stores/modelSelection.svelte';
import { requestLoadSession } from '$lib/stores/ws.svelte';
import type { View } from './routes';
import type { SettingsSection } from './settingsSections';
import { lastSettingsSection, rememberSettingsSection } from './settingsSectionMemory';

/** Ajustes abierto es un modal: la vista de debajo no cambia, y al cerrarlo se
 *  vuelve a lo que había. Cerrar un confirmar no es asunto de la dirección. */
function closeSettings(): void {
  if (app.modal?.type === 'settings') app.modal = null;
}

/**
 * Abrir una conversación: la vista se queda con ella y el transcript la sigue.
 *
 * Con servidor el transcript viaja aparte (`session_loaded`), así que la pestaña
 * tiene que nombrar la conversación ya: es lo que hace que la dirección diga lo
 * mismo que la pantalla y que recargar vuelva aquí.
 */
export function openConversation(id: string): void {
  if (!id.trim()) return;
  app.mode = 'chat';
  app.activeRemoteId = null;
  void restoreSessionModel(id);
  if (APP_HOST === 'web' && isServerMode(conn.config)) {
    showServerChatSession(id);
    requestLoadSession(id);
    return;
  }
  loadChatSession(id);
}

/** Abrir Ajustes. Sin sección, la que se estaba mirando. */
export function openSettings(section?: SettingsSection): void {
  const chosen = section ?? lastSettingsSection();
  rememberSettingsSection(chosen);
  app.modal = { type: 'settings', section: chosen };
}

/**
 * Dejar la app en la vista que pide una dirección.
 *
 * Es la mitad «ruta → vista» del puente. `home` no cambia nada porque `/` no es
 * una pantalla: es la puerta al chat que ya había, y el puente la sustituye por
 * su dirección de verdad.
 */
export function applyView(view: View): void {
  switch (view.view) {
    case 'home':
      return;

    case 'chat':
      closeSettings();
      if (view.id) {
        openConversation(view.id);
        return;
      }
      app.mode = 'chat';
      app.activeRemoteId = null;
      // `/chat` es una conversación nueva. Si ya no había ninguna abierta,
      // pedirla otra vez sería tirar lo que se está escribiendo.
      if (app.activeChatId) startNewChat();
      return;

    case 'coder':
      closeSettings();
      if (view.remote) {
        openRemoteSession(view.remote);
        return;
      }
      // A job only opens if the address names it. `/coder` is the Coder's
      // home —the form that starts a new job—, not «whatever was last»: the
      // earlier jobs are in the sidebar.
      if (view.job) {
        app.mode = 'coder';
        openCoderJob(view.job);
        return;
      }
      openCoderHome();
      return;

    case 'settings':
      // `/ajustes` sin sección no es un Ajustes a medias: abre la última que se
      // miró y la dirección se completa con ella (sustituyendo, no apilando).
      openSettings(view.section ?? undefined);
      return;
  }
}
