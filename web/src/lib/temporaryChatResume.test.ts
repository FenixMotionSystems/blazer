// Una conversación temporal (incógnito) vive lo que vive la pestaña: puedes
// tener varias, salen en «Recientes» y te mueves entre ellas y las normales,
// pero recargar las olvida — pantalla, barra de direcciones y memoria (diseño
// 09-12). El servidor sigue guardando el archivo un día, así que es la PÁGINA
// la que tiene que asegurarse de que no queda nada de una.
//
// La compilación anterior recordaba en `localStorage` la temporal abierta y la
// reabría tras recargar. De ahí salió el empalme del 09-12: el id que quedaba
// en `blazer_active_chat_id_v1` sobrevivía a la conversación, la temporal nueva
// escribía en él, y el servidor ponía las palabras de hoy debajo del transcript
// de ayer.

import { describe, test, expect } from 'bun:test';
import {
  chatIdForTurn,
  chatIdOutsideTheTab,
  forgetTemporaryChatSlot,
  isLeftoverTemporaryChat,
} from './temporaryChatResume';

const TEMPORARY_KEY = 'blazer_active_temporary_chat_v1';

function memoryStorage(): Pick<Storage, 'getItem' | 'setItem' | 'removeItem'> {
  const data = new Map<string, string>();
  return {
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => void data.set(key, value),
    removeItem: (key) => void data.delete(key),
  };
}

describe('temporaryChatResume', () => {
  test('lo que una compilación anterior dejó apuntado se barre al cargar', () => {
    const storage = memoryStorage();
    storage.setItem(TEMPORARY_KEY, 'temp-1');
    forgetTemporaryChatSlot(storage);
    expect(storage.getItem(TEMPORARY_KEY)).toBeNull();
  });

  test('una temporal no se nombra fuera de la pestaña: ni ranura activa ni barra', () => {
    // Las dos señales dicen lo mismo: el flag del compositor y la marca de la
    // sesión. Cualquiera de las dos basta para que no se escriba.
    const temporaryRow = [{ id: 'temp-1', ephemeral: true }];
    for (const input of [
      { activeChatId: 'temp-1', incognito: true, sessions: temporaryRow },
      { activeChatId: 'temp-1', incognito: false, sessions: temporaryRow },
      { activeChatId: 'temp-1', incognito: true, sessions: [] },
    ]) {
      expect(chatIdOutsideTheTab(input)).toBeNull();
    }
    // Una conversación guardada se recuerda y tiene dirección.
    expect(
      chatIdOutsideTheTab({ activeChatId: 'saved-1', incognito: false, sessions: temporaryRow }),
    ).toBe('saved-1');
    expect(chatIdOutsideTheTab({ activeChatId: null, incognito: false, sessions: [] })).toBeNull();
    // Y un chat que aún no tiene id no inventa uno.
    expect(chatIdOutsideTheTab({ activeChatId: '  ', incognito: true, sessions: [] })).toBeNull();
  });

  test('un turno temporal no se escribe en un id que esta pestaña no tiene', () => {
    // El id que dejó una recarga: ni fila ni transcript aquí. La temporal nueva
    // tiene que acuñar el suyo.
    expect(chatIdForTurn({ activeChatId: 'temp-de-antes', incognito: true, knownIds: [] })).toBeNull();
    // La que sí es de esta pestaña se sigue escribiendo donde está.
    expect(chatIdForTurn({ activeChatId: 'temp-1', incognito: true, knownIds: ['temp-1'] })).toBe('temp-1');
    // Una guardada se nombra aunque su fila aún no haya llegado (enlace
    // compartido): el servidor es quien dice qué es.
    expect(chatIdForTurn({ activeChatId: 'saved-1', incognito: false, knownIds: [] })).toBe('saved-1');
    expect(chatIdForTurn({ activeChatId: null, incognito: true, knownIds: [] })).toBeNull();
  });

  test('un transcript temporal que la pestaña nunca tuvo no se carga', () => {
    // La dirección que dejó la recarga, o un enlace pegado: el servidor
    // responde con la temporal de antes y la pestaña no la adopta.
    expect(isLeftoverTemporaryChat({ ephemeral: true, id: 'temp-de-antes', knownIds: [] })).toBe(true);
    // La que la pestaña tiene se navega como cualquier otra.
    expect(isLeftoverTemporaryChat({ ephemeral: true, id: 'temp-1', knownIds: ['temp-1'] })).toBe(false);
    // Una guardada no es asunto de esta regla.
    expect(isLeftoverTemporaryChat({ ephemeral: false, id: 'saved-1', knownIds: [] })).toBe(false);
  });
});
