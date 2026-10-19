import type { Locale } from '$lib/stores/app.svelte';

export interface Greeting {
  key: string;
  text: string;
}

interface Template {
  key: string;
  text: string;
  /** true when the text uses {name} and must not be offered without a name */
  needsName: boolean;
}

const NAME_TOKEN = '{name}';

// Franjas horarias: mañana 6-13, tarde 14-20, noche 21-5.
const TIME_BASE: Record<Locale, { morning: string; afternoon: string; night: string }> = {
  es: { morning: 'Buenos días', afternoon: 'Buenas tardes', night: 'Buenas noches' },
  en: { morning: 'Good morning', afternoon: 'Good afternoon', night: 'Good night' },
};

const TEMPLATES: Record<Locale, Template[]> = {
  es: [
    { key: 'today', text: '¿En qué andamos hoy?', needsName: false },
    { key: 'build', text: '¿Qué construimos, {name}?', needsName: true },
    { key: 'mind', text: 'Cuéntame qué tienes en mente', needsName: false },
    { key: 'again', text: 'Hola de nuevo, {name}', needsName: true },
    { key: 'start', text: '¿Por dónde empezamos?', needsName: false },
    { key: 'agenda', text: '¿Qué toca hoy, {name}?', needsName: true },
    { key: 'ready', text: 'Listo cuando quieras', needsName: false },
    { key: 'need', text: 'Dime qué necesitas', needsName: false },
    { key: 'work', text: '¿Sobre qué trabajamos, {name}?', needsName: true },
    { key: 'free', text: 'Empecemos por donde quieras', needsName: false },
    { key: 'solve', text: '¿Qué resolvemos hoy, {name}?', needsName: true },
  ],
  en: [
    { key: 'today', text: 'What are we working on today?', needsName: false },
    { key: 'build', text: 'What shall we build, {name}?', needsName: true },
    { key: 'mind', text: "Tell me what's on your mind", needsName: false },
    { key: 'again', text: 'Good to see you again, {name}', needsName: true },
    { key: 'start', text: 'Where should we start?', needsName: false },
    { key: 'agenda', text: "What's on the agenda, {name}?", needsName: true },
    { key: 'ready', text: 'Ready when you are', needsName: false },
    { key: 'need', text: 'Tell me what you need', needsName: false },
    { key: 'work', text: 'Where do we pick up, {name}?', needsName: true },
    { key: 'free', text: "Let's start wherever you like", needsName: false },
    { key: 'solve', text: 'What are we solving today?', needsName: true },
  ],
};

function cleanName(name: string | null): string | null {
  const trimmed = name?.trim() ?? '';
  return trimmed.length > 0 ? trimmed : null;
}

function timeSlot(hour: number): 'morning' | 'afternoon' | 'night' {
  if (hour >= 6 && hour <= 13) return 'morning';
  if (hour >= 14 && hour <= 20) return 'afternoon';
  return 'night';
}

/** Todos los saludos disponibles para ese idioma, nombre y hora. */
export function greetingsFor(locale: Locale, name: string | null, hour: number): Greeting[] {
  const who = cleanName(name);
  const base = TIME_BASE[locale][timeSlot(hour)];
  const out: Greeting[] = [
    { key: 'time', text: who ? `${base}, ${who}` : base },
  ];
  for (const t of TEMPLATES[locale]) {
    if (t.needsName) {
      if (!who) continue;
      out.push({ key: t.key, text: t.text.split(NAME_TOKEN).join(who) });
    } else {
      out.push({ key: t.key, text: t.text });
    }
  }
  return out;
}

/** Elige un saludo al azar sin repetir previousKey (si hay alternativas). */
export function pickGreeting(
  locale: Locale,
  name: string | null,
  hour: number,
  previousKey: string | null,
  random: () => number = Math.random,
): Greeting {
  const all = greetingsFor(locale, name, hour);
  const candidates = all.length > 1 && previousKey !== null
    ? all.filter((g) => g.key !== previousKey)
    : all;
  const r = random();
  const index = Math.min(candidates.length - 1, Math.max(0, Math.floor(r * candidates.length)));
  return candidates[index];
}
