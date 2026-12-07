// Las direcciones de la web, en una sola tabla.
//
// Hasta el lote 157 toda la app vivía en `/`: «Atrás» sacaba de Blazer y una
// recarga devolvía al principio. Ahora cada vista tiene su dirección y este
// módulo es el único que sabe leerla y escribirla — el puente de
// `+layout.svelte` no decide nada por su cuenta.
//
// Todo lo de aquí es una función pura: se prueba sin servidor, sin navegador y
// sin montar un componente (`routes.test.ts`), que es lo que mantiene la tabla
// en los dos sentidos.

import { isSettingsSection, type SettingsSection } from './settingsSections';

export type View =
  /** `/`, la puerta: el chat que tengas abierto. Nunca se queda en la barra. */
  | { view: 'home' }
  /** Una conversación. Sin id, una nueva que todavía no tiene nombre. */
  | { view: 'chat'; id: string | null }
  /** El coder: un trabajo del servidor o una sesión del ordenador de alguien. */
  | { view: 'coder'; job: string | null; remote: string | null }
  /** Ajustes, en una de sus secciones. Sin sección, la que se abrió la última vez. */
  | { view: 'settings'; section: SettingsSection | null };

/** Lo que la vista necesita del resto de la app para saber qué enseñar. */
export interface AppStateShape {
  mode: string;
  activeChatId: string | null;
  activeJobId: string | null;
  activeRemoteId: string | null;
  /** `undefined`: Ajustes cerrado. `null`: abierto sin sección todavía. */
  settingsSection: SettingsSection | null | undefined;
}

const HOME: View = { view: 'home' };

/** `%20` y compañía vuelven a ser el texto que alguien escribió. */
function decode(segment: string): string {
  try {
    return decodeURIComponent(segment);
  } catch {
    return segment;
  }
}

function segmentsOf(pathname: string): string[] {
  return pathname.split('/').filter((segment) => segment.length > 0);
}

/** Qué enseña una dirección. Una que no es de nadie es la puerta: un enlace
 *  viejo o escrito a mano no puede dejar a nadie fuera de la app. */
export function parseRoute(pathname: string): View {
  const segments = segmentsOf(pathname);
  if (segments.length === 0) return HOME;

  const [head, second, third, ...rest] = segments.map(decode);

  if (head === 'chat' && rest.length === 0) {
    if (second === undefined) return { view: 'chat', id: null };
    if (third !== undefined) return HOME;
    return { view: 'chat', id: second };
  }

  if (head === 'coder' && rest.length === 0) {
    if (second === undefined) return { view: 'coder', job: null, remote: null };
    if (second === 'remote') {
      if (third === undefined || third.length === 0) return { view: 'coder', job: null, remote: null };
      return { view: 'coder', job: null, remote: third };
    }
    if (third !== undefined) return HOME;
    return { view: 'coder', job: second, remote: null };
  }

  // `settings` es la dirección que tenía Ajustes en el enlace que se probó en
  // el despliegue (`07-12`): sigue llegando a Ajustes.
  if (head === 'ajustes' || head === 'settings') {
    if (rest.length > 0 || third !== undefined) return HOME;
    const section = second === undefined ? null : isSettingsSection(second) ? second : null;
    return { view: 'settings', section };
  }

  return HOME;
}

/** La dirección de una vista, tal como se comparte y se recarga. */
export function routeFor(view: View): string {
  switch (view.view) {
    case 'home':
      return '/';
    case 'chat':
      return view.id ? `/chat/${encodeURIComponent(view.id)}` : '/chat';
    case 'coder':
      if (view.remote) return `/coder/remote/${encodeURIComponent(view.remote)}`;
      return view.job ? `/coder/${encodeURIComponent(view.job)}` : '/coder';
    case 'settings':
      // Una sección que no existe no se escribe: `/ajustes` y el panel resuelve
      // la suya. El id llega sin tipo desde el modal (`section?: string`).
      return view.section && isSettingsSection(view.section)
        ? `/ajustes/${view.section}`
        : '/ajustes';
  }
}

/** Qué enseña la app ahora mismo. Ajustes manda sobre la vista de debajo: el
 *  modal no cambia de pestaña, se abre encima. */
export function viewFromState(state: AppStateShape): View {
  if (state.settingsSection !== undefined) {
    return { view: 'settings', section: state.settingsSection ?? null };
  }
  if (state.mode === 'coder') {
    return state.activeRemoteId
      ? { view: 'coder', job: null, remote: state.activeRemoteId }
      : { view: 'coder', job: state.activeJobId ?? null, remote: null };
  }
  return { view: 'chat', id: state.activeChatId ?? null };
}

function detailOf(view: View): string | null {
  switch (view.view) {
    case 'home':
      return null;
    case 'chat':
      return view.id;
    case 'coder':
      return view.remote ?? view.job;
    case 'settings':
      return view.section;
  }
}

/** La identidad de una vista: dos que la compartan son la misma pantalla. */
function keyOf(view: View): string {
  switch (view.view) {
    case 'home':
      return 'home';
    case 'chat':
      return `chat:${view.id ?? ''}`;
    case 'coder':
      // Un trabajo y una sesión del ordenador son cosas distintas aunque se
      // llamen igual: la dirección también las distingue.
      return view.remote ? `remote:${view.remote}` : `job:${view.job ?? ''}`;
    case 'settings':
      return `settings:${view.section ?? ''}`;
  }
}

/** Dos vistas son la misma cosa en pantalla. */
export function sameView(a: View, b: View): boolean {
  return keyOf(a) === keyOf(b);
}

/**
 * Si la dirección nueva sustituye la actual en el historial o deja un paso.
 *
 * Un paso es lo que una persona hizo: cambiar de conversación, de sección, de
 * pestaña. Lo que no es un paso es que la dirección se complete sola —el id que
 * nace en un chat nuevo, la sección que Ajustes resuelve al abrirse, el trabajo
 * que el coder abre al refrescar—: ahí no había nada que mirar y «Atrás» no
 * puede llevar a esa pantalla vacía.
 *
 * La raíz tampoco es un paso: es una puerta, y se cruza en el sitio donde está.
 */
export function shouldReplace(from: View, to: View): boolean {
  if (from.view === 'home') return true;
  if (from.view !== to.view) return false;
  return detailOf(from) === null && detailOf(to) !== null;
}
