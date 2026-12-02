import { describe, expect, test } from 'bun:test';
import { applySlashPick, moveSlashIndex, SLASH_COMMANDS, slashMenuItems, slashMenuQuery } from './slashMenu';
import { runSlash, type SlashDeps } from './commands';

// The menu is the composer's answer to "/": it lists the orders the web really
// runs (commands.ts) and narrows as the word is typed.
describe('slashMenuQuery', () => {
	test('opens on the bare slash and on a half-typed order', () => {
		expect(slashMenuQuery('/')).toBe('/');
		expect(slashMenuQuery('/mo')).toBe('/mo');
		expect(slashMenuQuery('  /model')).toBe('/model');
	});

	test('closes once an argument begins', () => {
		expect(slashMenuQuery('/model gpt-5')).toBeNull();
		expect(slashMenuQuery('/model ')).toBeNull();
		expect(slashMenuQuery('  /model  ')).toBeNull();
	});

	test('a path is text, not an order', () => {
		expect(slashMenuQuery('/etc/hosts')).toBeNull();
		expect(slashMenuQuery('mira /model')).toBeNull();
		expect(slashMenuQuery('hola')).toBeNull();
	});
});

describe('slashMenuItems', () => {
	test('the bare slash lists every order the web understands', () => {
		const names = slashMenuItems('/', 'es').map((entry) => entry.name);
		expect(names).toEqual(SLASH_COMMANDS.map((entry) => entry.name));
	});

	test('it narrows by prefix, and a full name still matches', () => {
		// `/mo` is the prefix of two orders now: both are offered, in the order
		// the table lists them.
		expect(slashMenuItems('/mo', 'es').map((e) => e.name)).toEqual(['/model', '/mode']);
		expect(slashMenuItems('/model', 'es').map((e) => e.name)).toEqual(['/model']);
		// /provider and /p… nothing else shares the prefix.
		expect(slashMenuItems('/p', 'es').map((e) => e.name)).toEqual(['/provider']);
	});

	test('the shortcuts the composer accepts also find their order', () => {
		expect(slashMenuItems('/e', 'es').map((e) => e.name)).toContain('/effort');
		expect(slashMenuItems('/h', 'es').map((e) => e.name)).toContain('/help');
	});

	test('nothing to offer is an empty list, never everything', () => {
		expect(slashMenuItems('/zzz', 'es')).toEqual([]);
	});

	test('descriptions follow the language of the window', () => {
		const [es] = slashMenuItems('/help', 'es');
		const [en] = slashMenuItems('/help', 'en');
		expect(es.description).not.toBe(en.description);
		expect(es.description.length).toBeGreaterThan(0);
		expect(en.description.length).toBeGreaterThan(0);
	});

	test('one row per order: /clear is an alias of /new, not a second order', () => {
		// Both spellings run startNewChat() (commands.ts), so two rows telling
		// the same story leave the reader picking by taste.
		const names = slashMenuItems('/', 'es').map((entry) => entry.name);
		expect(names).toContain('/new');
		expect(names).not.toContain('/clear');

		const [row] = slashMenuItems('/new', 'es');
		expect(row.aliases).toEqual(['/clear']);
	});

	test('no two rows of the menu say the same thing', () => {
		const descriptions = slashMenuItems('/', 'es').map((entry) => entry.description);
		expect(new Set(descriptions).size).toBe(descriptions.length);
	});

	test('every alias is named in the description, so the row says which is which', () => {
		for (const entry of SLASH_COMMANDS) {
			for (const alias of entry.aliases ?? []) {
				expect(entry.description.es).toContain(alias);
				expect(entry.description.en).toContain(alias);
			}
		}
		const [es] = slashMenuItems('/new', 'es');
		const [en] = slashMenuItems('/new', 'en');
		expect(es.description).toContain('/clear');
		expect(en.description).toContain('/clear');
		expect(es.description).not.toBe(en.description);
	});

	test('typing an alias, or its shortcut, still finds the order it reaches', () => {
		// `/c` is the shortcut of `/clear` (which is `/new` here) AND the start
		// of `/cost` and of `/compact`, so the menu offers all three, each with its own row.
		expect(slashMenuItems('/clear', 'es').map((entry) => entry.name)).toEqual(['/new']);
		expect(slashMenuItems('/c', 'es').map((entry) => entry.name)).toEqual(['/cost', '/compact', '/new']);
		expect(slashMenuItems('/n', 'es').map((entry) => entry.name)).toEqual(['/new']);
	});
});

describe('moveSlashIndex', () => {
	test('the highlight wraps at both ends', () => {
		expect(moveSlashIndex(0, 1, 3)).toBe(1);
		expect(moveSlashIndex(2, 1, 3)).toBe(0);
		expect(moveSlashIndex(0, -1, 3)).toBe(2);
	});

	test('an empty list has nothing highlighted', () => {
		expect(moveSlashIndex(0, 1, 0)).toBe(-1);
	});
});

describe('applySlashPick', () => {
	test('an order with arguments leaves the caret after a space', () => {
		const [model] = slashMenuItems('/model', 'es');
		expect(applySlashPick(model)).toBe('/model ');
	});

	test('an order that takes none is ready to send', () => {
		const [help] = slashMenuItems('/help', 'es');
		expect(applySlashPick(help)).toBe('/help');
	});

	test('every order in the list is one commands.ts runs', async () => {
		// The question is asked of the router itself: a name the menu offers but
		// `runSlash` does not answer falls to its "unknown command" branch, which
		// is exactly the row nobody wants to click. The old version compared the
		// rows with a list written here, so it agreed with itself forever.
		for (const entry of SLASH_COMMANDS) {
			for (const spelling of [entry.name, ...(entry.aliases ?? [])]) {
				const result = await runSlash(spelling, deps());
				const text = result.kind === 'answer' ? result.text : '';
				expect(`${spelling}: ${text}`.startsWith(`${spelling}: Comando desconocido`)).toBe(false);
				expect(`${spelling}: ${text}`.startsWith(`${spelling}: Unknown command`)).toBe(false);
			}
		}
	});

	/** Nothing runs for real: the answer is whether the router knows the name. */
	function deps(): SlashDeps {
		return {
			isServerMode: () => true,
			activeProviderId: () => 'primalabs',
			activeModel: () => 'mimo-v2.6-pro',
			setServerModel: async () => {},
			setServerProvider: async () => {},
			setDirectModel: () => {},
			currentEffort: () => '',
			setEffort: async () => {},
			setConnectionMode: () => {},
			sessionStatus: async () => null,
			sessionPair: () => ({ providerId: null, model: null }),
			sessionSpend: async () => null,
			compactSession: () => {},
			renameChat: async (title) => ({ ok: true, title }),
			recapChat: async () => null,
			currentChatMode: () => 'chat',
			setChatMode: () => {},
			newChat: () => {},
			isBusy: () => false,
		};
	}
});
