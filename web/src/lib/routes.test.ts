// La web tiene direcciones: `/chat/<id>`, `/ajustes/<sección>`, `/coder/<id>`.
//
// Dos direcciones y no una (`07-12`): «Atrás» salía de Blazer porque toda la app
// vivía en `/`. Estas pruebas fijan la tabla en los dos sentidos —de la ruta a
// la vista y de la vista a la ruta— para que no se pueda mover un lado sin el
// otro: es la misma tabla, leída al revés.

import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { SETTINGS_SECTIONS, type SettingsSection } from './settingsSections';
import {
  parseRoute,
  routeFor,
  sameView,
  shouldReplace,
  viewFromState,
  type View,
} from './routes';

/** Lo que la app tiene que enseñar para cada dirección. */
const TABLE: { path: string; view: View }[] = [
  { path: '/chat', view: { view: 'chat', id: null } },
  { path: '/chat/5f0c1d2e', view: { view: 'chat', id: '5f0c1d2e' } },
  { path: '/coder', view: { view: 'coder', job: null, remote: null } },
  { path: '/coder/job-17', view: { view: 'coder', job: 'job-17', remote: null } },
  {
    path: '/coder/remote/abcd-1234',
    view: { view: 'coder', job: null, remote: 'abcd-1234' },
  },
  { path: '/ajustes', view: { view: 'settings', section: null } },
  { path: '/ajustes/capabilities', view: { view: 'settings', section: 'capabilities' } },
];

describe('de la ruta a la vista', () => {
  for (const { path, view } of TABLE) {
    test(`${path} enseña su vista`, () => {
      expect(parseRoute(path)).toEqual(view);
    });
  }

  test('la raíz es la puerta: el chat que tengas', () => {
    expect(parseRoute('/')).toEqual({ view: 'home' });
  });

  test('una barra de más no es otra vista', () => {
    expect(parseRoute('/chat/5f0c1d2e/')).toEqual({ view: 'chat', id: '5f0c1d2e' });
    expect(parseRoute('/ajustes/')).toEqual({ view: 'settings', section: null });
  });

  test('la barra de la vieja dirección de Ajustes sigue llevando a Ajustes', () => {
    // El enlace que se probó en el despliegue antes de este lote (`/settings`).
    expect(parseRoute('/settings')).toEqual({ view: 'settings', section: null });
    expect(parseRoute('/settings/capabilities')).toEqual({
      view: 'settings',
      section: 'capabilities',
    });
  });

  test('una sección que no existe abre Ajustes sin sección, y la dirección se corrige sola', () => {
    expect(parseRoute('/ajustes/inventada')).toEqual({ view: 'settings', section: null });
  });

  test('una dirección que no es de nadie lleva al chat, no a un 404', () => {
    // Un enlace viejo o escrito a mano no puede dejar a nadie fuera de la app.
    expect(parseRoute('/lo-que-sea')).toEqual({ view: 'home' });
    expect(parseRoute('/chat/uno/dos')).toEqual({ view: 'home' });
  });

  test('los identificadores se leen tal como se escribieron', () => {
    expect(parseRoute('/chat/a b')).toEqual({ view: 'chat', id: 'a b' });
    expect(parseRoute('/chat/a%20b')).toEqual({ view: 'chat', id: 'a b' });
  });
});

describe('de la vista a la ruta', () => {
  for (const { path, view } of TABLE) {
    test(`${view.view} se escribe en su dirección`, () => {
      expect(routeFor(view)).toBe(path);
    });
  }

  test('la ida y la vuelta coinciden', () => {
    for (const { path, view } of TABLE) {
      expect(parseRoute(routeFor(view))).toEqual(view);
    }
  });

  test('los identificadores se escapan en la dirección', () => {
    expect(routeFor({ view: 'chat', id: 'a b' })).toBe('/chat/a%20b');
  });

  test('la sección que no existe no se escribe', () => {
    // El id llega sin tipo desde el modal, así que la tabla no se fía.
    expect(routeFor({ view: 'settings', section: 'inventada' } as never)).toBe('/ajustes');
  });

  test('la raíz no es una vista de la app: se escribe para quien la pide', () => {
    expect(routeFor({ view: 'home' })).toBe('/');
  });
});

describe('la vista que la app tiene abierta', () => {
  test('un chat abierto', () => {
    expect(
      viewFromState({
        mode: 'chat',
        activeChatId: 'abc',
        activeJobId: null,
        activeRemoteId: null,
        settingsSection: undefined,
      }),
    ).toEqual({ view: 'chat', id: 'abc' });
  });

  test('un chat nuevo, sin id todavía', () => {
    expect(
      viewFromState({
        mode: 'chat',
        activeChatId: null,
        activeJobId: null,
        activeRemoteId: null,
        settingsSection: undefined,
      }),
    ).toEqual({ view: 'chat', id: null });
  });

  test('el coder, con su trabajo abierto', () => {
    expect(
      viewFromState({
        mode: 'coder',
        activeChatId: 'abc',
        activeJobId: 'job-3',
        activeRemoteId: null,
        settingsSection: undefined,
      }),
    ).toEqual({ view: 'coder', job: 'job-3', remote: null });
  });

  test('una sesión que corre en el ordenador de la persona', () => {
    expect(
      viewFromState({
        mode: 'coder',
        activeChatId: 'abc',
        activeJobId: 'job-3',
        activeRemoteId: 'r-9',
        settingsSection: undefined,
      }),
    ).toEqual({ view: 'coder', job: null, remote: 'r-9' });
  });

  test('Ajustes manda sobre la vista de debajo, y lleva su sección', () => {
    expect(
      viewFromState({
        mode: 'chat',
        activeChatId: 'abc',
        activeJobId: null,
        activeRemoteId: null,
        settingsSection: 'memory',
      }),
    ).toEqual({ view: 'settings', section: 'memory' });
  });

  test('Ajustes sin sección todavía', () => {
    expect(
      viewFromState({
        mode: 'chat',
        activeChatId: null,
        activeJobId: null,
        activeRemoteId: null,
        settingsSection: undefined,
      }),
    ).toEqual({ view: 'chat', id: null });
    expect(
      viewFromState({
        mode: 'chat',
        activeChatId: null,
        activeJobId: null,
        activeRemoteId: null,
        settingsSection: null,
      }),
    ).toEqual({ view: 'settings', section: null });
  });

  test('una vista desconocida cae en el chat: la app siempre está en algún sitio', () => {
    expect(
      viewFromState({
        mode: 'docs',
        activeChatId: 'abc',
        activeJobId: null,
        activeRemoteId: null,
        settingsSection: undefined,
      }),
    ).toEqual({ view: 'chat', id: 'abc' });
  });
});

describe('cuándo la dirección es un paso nuevo y cuándo la misma', () => {
  const chat = (id: string | null): View => ({ view: 'chat', id });
  const coder = (job: string | null): View => ({ view: 'coder', job, remote: null });
  const settings = (section: SettingsSection | null): View => ({ view: 'settings', section });

  test('cambiar de conversación es un paso nuevo', () => {
    expect(shouldReplace(chat('a'), chat('b'))).toBe(false);
  });

  test('un chat nuevo también es un paso nuevo', () => {
    expect(shouldReplace(chat('a'), chat(null))).toBe(false);
  });

  test('el id que nace en un chat nuevo no es un paso: la dirección se completa', () => {
    // `/chat` + primer mensaje → `/chat/<id>`: volver atrás no puede devolver a
    // una pantalla vacía que es la misma conversación.
    expect(shouldReplace(chat(null), chat('b'))).toBe(true);
  });

  test('la sección que se resuelve sola tampoco es un paso', () => {
    expect(shouldReplace(settings(null), settings('memory'))).toBe(true);
  });

  test('cambiar de sección sí lo es: «Atrás» recorre Ajustes', () => {
    expect(shouldReplace(settings('memory'), settings('skills'))).toBe(false);
  });

  test('el trabajo que el coder abre al refrescar no es un paso', () => {
    expect(shouldReplace(coder(null), coder('job-1'))).toBe(true);
  });

  test('la raíz nunca deja un paso atrás: es una puerta', () => {
    expect(shouldReplace({ view: 'home' }, chat('a'))).toBe(true);
    expect(shouldReplace({ view: 'home' }, chat(null))).toBe(true);
  });

  test('irse de Ajustes es un paso nuevo', () => {
    expect(shouldReplace(settings('memory'), chat('a'))).toBe(false);
  });
});

describe('la misma vista', () => {
  test('la misma conversación', () => {
    expect(sameView({ view: 'chat', id: 'a' }, { view: 'chat', id: 'a' })).toBe(true);
    expect(sameView({ view: 'chat', id: 'a' }, { view: 'chat', id: 'b' })).toBe(false);
  });

  test('el mismo trabajo del coder, y el mismo remoto', () => {
    expect(
      sameView(
        { view: 'coder', job: 'j', remote: null },
        { view: 'coder', job: 'j', remote: null },
      ),
    ).toBe(true);
    expect(
      sameView(
        { view: 'coder', job: null, remote: 'r' },
        { view: 'coder', job: null, remote: 'r' },
      ),
    ).toBe(true);
    expect(
      sameView(
        { view: 'coder', job: 'j', remote: null },
        { view: 'coder', job: null, remote: null },
      ),
    ).toBe(false);
  });

  test('un trabajo y una sesión del ordenador no son lo mismo aunque se llamen igual', () => {
    expect(
      sameView(
        { view: 'coder', job: 'x', remote: null },
        { view: 'coder', job: null, remote: 'x' },
      ),
    ).toBe(false);
  });

  test('cambiar de vista nunca es la misma', () => {
    expect(sameView({ view: 'home' }, { view: 'chat', id: null })).toBe(false);
  });
});

describe('las secciones de Ajustes', () => {
  test('las que la pantalla tiene son las que la dirección acepta', () => {
    // Una sección nueva sin id aquí no se puede enlazar ni recargar; una de
    // aquí que la pantalla no tenga sería una dirección que no lleva a nada.
    const source = readFileSync(
      new URL('./components/settings/SettingsView.svelte', import.meta.url),
      'utf8',
    );
    const shown = [...source.matchAll(/id: '([a-z]+)'\s+as SettingsSection/g)]
      .map((match) => match[1])
      .sort();
    expect(shown.length).toBeGreaterThan(10);
    expect(shown).toEqual([...SETTINGS_SECTIONS].sort());
  });
});
