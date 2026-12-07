// La sección de Ajustes que se estaba mirando.
//
// Vive fuera del componente porque `SettingsView` se desmonta cada vez que un
// diálogo le quita el sitio (un confirmar) y porque la barra lateral abre Ajustes
// sin saber en cuál estaba. Es memoria de la pestaña, no de la app: recargar en
// `/ajustes` (sin sección) empieza en Conexión, y en `/ajustes/<sección>` la
// dirección manda.

import type { SettingsSection } from './settingsSections';

let remembered: SettingsSection = 'connection';

export function lastSettingsSection(): SettingsSection {
  return remembered;
}

export function rememberSettingsSection(section: SettingsSection): void {
  remembered = section;
}
