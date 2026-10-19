import {
  DEFAULT_DESIGN,
  DESIGN_STORAGE_KEY,
  parseDesign,
  type DesignPrefs,
} from '$lib/design';

function loadDesign(): DesignPrefs {
  if (typeof localStorage === 'undefined') return { ...DEFAULT_DESIGN };
  try {
    return parseDesign(localStorage.getItem(DESIGN_STORAGE_KEY));
  } catch {
    return { ...DEFAULT_DESIGN };
  }
}

/** Preferencias de diseño reactivas. Mutar los campos y llamar a saveDesign(). */
export const design = $state<DesignPrefs>(loadDesign());

export function saveDesign(): void {
  if (typeof localStorage === 'undefined') return;
  try {
    localStorage.setItem(DESIGN_STORAGE_KEY, JSON.stringify(design));
  } catch {
    // Modo privado o almacenamiento bloqueado: se queda solo en memoria.
  }
}
