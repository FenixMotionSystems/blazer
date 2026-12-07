//
// Los ids son de la app, no del idioma: la dirección `/ajustes/<id>` y la orden
// `/mode` nombran la misma sección, y la etiqueta que se lee en pantalla sale de
// `SettingsView` (que sigue el idioma). Un id no se traduce nunca: es un enlace.

export const SETTINGS_SECTIONS = [
  'general',
  'signature',
  'notifications',
  'personalization',
  'design',
  'memory',
  'skills',
  'assets',
  'connectors',
  'permissions',
  'mcp',
  'providers',
  'routing',
  'research',
  'capabilities',
  'generation',
  'connection',
  'costs',
  'account',
] as const;

export type SettingsSection = (typeof SETTINGS_SECTIONS)[number];

export function isSettingsSection(value: string): value is SettingsSection {
  return (SETTINGS_SECTIONS as readonly string[]).includes(value);
}
