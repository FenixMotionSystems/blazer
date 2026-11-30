import { SLASH_ALIASES } from './commands';

/**
 * The composer's slash menu: the orders this chat really runs, listed as the
 * word is typed.
 *
 * The list is the table `runSlash` switches on (`commands.ts`), not a copy of
 * the TUI's catalogue: an order offered here that the web answers with
 * "Unknown command" is worse than no menu at all.
 */

export interface SlashCommandEntry {
	name: string;
	/** What goes after the name, per language ('' when the order takes none). */
	args: { es: string; en: string };
	description: { es: string; en: string };
}

/** One row as the menu shows it, already in the window's language. */
export interface SlashMenuItem {
	name: string;
	args: string;
	description: string;
}

export const SLASH_COMMANDS: SlashCommandEntry[] = [
	{
		name: '/model',
		args: { es: '<modelo>', en: '<model>' },
		description: {
			es: 'Cambiar de modelo (siguiente turno); sin nombre abre el selector',
			en: 'Switch model (next turn); with no name it opens the picker',
		},
	},
	{
		name: '/effort',
		args: { es: '<nivel>', en: '<level>' },
		description: {
			es: 'Esfuerzo de razonamiento del modelo activo',
			en: 'Reasoning effort of the active model',
		},
	},
	{
		name: '/provider',
		args: { es: '<id>', en: '<id>' },
		description: {
			es: 'Cambiar de proveedor (modo server); sin id abre el selector',
			en: 'Switch provider (server mode); with no id it opens the picker',
		},
	},
	{
		name: '/server',
		args: { es: '', en: '' },
		description: {
			es: 'Hablar con el servidor (modo server)',
			en: 'Talk to the server (server mode)',
		},
	},
	{
		name: '/direct',
		args: { es: '', en: '' },
		description: {
			es: 'Hablar directo con el proveedor (modo directo)',
			en: 'Talk to the provider directly (direct mode)',
		},
	},
	{
		name: '/clear',
		args: { es: '', en: '' },
		description: { es: 'Empezar un chat nuevo', en: 'Start a new chat' },
	},
	{
		name: '/new',
		args: { es: '', en: '' },
		description: { es: 'Empezar un chat nuevo', en: 'Start a new chat' },
	},
	{
		name: '/help',
		args: { es: '', en: '' },
		description: {
			es: 'Lista las órdenes que entiende el chat',
			en: 'Lists the orders this chat understands',
		},
	},
];

/**
 * The word being typed, while it can still be an order: the bare slash, or a
 * slash plus the letters of the first word. `null` closes the menu — an
 * argument has begun (`/model gpt`), or the text is a path (`/etc/hosts`) or
 * prose, and those belong to the model.
 */
export function slashMenuQuery(input: string): string | null {
	// Only the left side is trimmed: a space after the word is the argument
	// starting, and the menu closes there (that is also what picking an order
	// with arguments leaves behind).
	const match = /^\s*\/([a-z?-]*)$/i.exec(input);
	return match ? `/${match[1].toLowerCase()}` : null;
}

/**
 * The rows to offer for what is typed: an order whose name starts with it, or
 * whose shortcut does (the composer accepts `/e`, `/h`… and the menu should
 * teach the name each one reaches).
 */
export function slashMenuItems(input: string, locale: 'es' | 'en' = 'es'): SlashMenuItem[] {
	const query = slashMenuQuery(input);
	if (query === null) return [];
	return SLASH_COMMANDS.filter((entry) => matchesQuery(entry.name, query)).map((entry) => ({
		name: entry.name,
		args: entry.args[locale] ?? entry.args.es,
		description: entry.description[locale] ?? entry.description.es,
	}));
}

function matchesQuery(name: string, query: string): boolean {
	if (name.startsWith(query)) return true;
	return Object.entries(SLASH_ALIASES).some(
		([alias, target]) => target === name && alias.startsWith(query),
	);
}

/** The highlight after an arrow key, wrapping at both ends. */
export function moveSlashIndex(current: number, delta: number, length: number): number {
	if (length <= 0) return -1;
	return (((current + delta) % length) + length) % length;
}

/** What the composer holds after picking a row: an order with arguments gets a
 *  space so the typed word starts the argument, one without is ready to send. */
export function applySlashPick(entry: SlashMenuItem): string {
	return entry.args ? `${entry.name} ` : entry.name;
}
