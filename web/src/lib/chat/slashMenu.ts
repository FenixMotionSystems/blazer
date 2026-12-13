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
	/**
	 * Other spellings that reach this same order, named in the description so
	 * the row says which one it is. One row per order — never one row per
	 * spelling: two rows that read the same leave the reader guessing which to
	 * type.
	 */
	aliases?: string[];
	/** What goes after the name, per language ('' when the order takes none). */
	args: { es: string; en: string };
	description: { es: string; en: string };
}

/** One row as the menu shows it, already in the window's language. */
export interface SlashMenuItem {
	name: string;
	aliases: string[];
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
		name: '/status',
		args: { es: '', en: '' },
		description: {
			es: 'Tarjeta con proveedor, modelo, contexto usado y modo de esta sesión',
			en: "Card with this session's provider, model, context used and mode",
		},
	},
	{
		name: '/cost',
		args: { es: '', en: '' },
		description: {
			es: 'Tarjeta con el gasto de esta sesión, del libro de gastos',
			en: "Card with this session's spend, from the spending ledger",
		},
	},
	{
		name: '/compact',
		args: { es: '', en: '' },
		description: {
			es: 'Compactar la conversación con el modelo de la sesión (sigue donde estaba)',
			en: "Compact the conversation with the session's model (it carries on where it was)",
		},
	},
	{
		name: '/rename',
		args: { es: '<título>', en: '<title>' },
		description: {
			es: 'Ponerle nombre a esta conversación; igual que el lápiz de la barra',
			en: 'Name this conversation; the same as the sidebar pencil',
		},
	},
	{
		name: '/recap',
		args: { es: '', en: '' },
		description: {
			es: 'Resumen de lo hecho hasta aquí y del paso siguiente',
			en: 'What has been done so far, and the next step',
		},
	},
	{
		name: '/btw',
		args: { es: '<pregunta>', en: '<question>' },
		description: {
			es: 'Preguntar al margen: hereda esta conversación y, al volver, se descarta',
			en: 'Ask aside: it inherits this conversation and is discarded on the way back',
		},
	},
	{
		name: '/mode',
		args: { es: '<modo>', en: '<mode>' },
		description: {
			es: 'Modo de permisos del chat (chat, ask, edit, auto, plan); sin modo abre el selector',
			en: 'Permission mode of the chat (chat, ask, edit, auto, plan); with no mode it opens the picker',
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
	// /clear runs the very same startNewChat() as /new (commands.ts), and in the
	// TUI /clear only empties the screen — so the row teaches the order that
	// says what it does and keeps /clear as the alias it is here.
	{
		name: '/new',
		aliases: ['/clear'],
		args: { es: '', en: '' },
		description: {
			es: 'Empezar un chat nuevo (/clear es un alias)',
			en: 'Start a new chat (/clear is an alias)',
		},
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
 * whose alias or shortcut does (the composer accepts `/e`, `/h`, `/clear`… and
 * the menu should teach the name each one reaches).
 */
export function slashMenuItems(input: string, locale: 'es' | 'en' = 'es'): SlashMenuItem[] {
	const query = slashMenuQuery(input);
	if (query === null) return [];
	return SLASH_COMMANDS.filter((entry) => matchesQuery(entry, query)).map((entry) => ({
		name: entry.name,
		aliases: entry.aliases ?? [],
		args: entry.args[locale] ?? entry.args.es,
		description: entry.description[locale] ?? entry.description.es,
	}));
}

/** Every spelling the row answers to — its name and the aliases it declares —
 *  then the shortcuts `SLASH_ALIASES` sends to any of them. */
function matchesQuery(entry: SlashCommandEntry, query: string): boolean {
	const names = [entry.name, ...(entry.aliases ?? [])];
	if (names.some((name) => name.startsWith(query))) return true;
	return Object.entries(SLASH_ALIASES).some(
		([alias, target]) => names.includes(target) && alias.startsWith(query),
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
