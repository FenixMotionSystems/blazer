import { describe, expect, test } from 'bun:test';
import { applySlashPick, moveSlashIndex, SLASH_COMMANDS, slashMenuItems, slashMenuQuery } from './slashMenu';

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
		expect(slashMenuItems('/mo', 'es').map((e) => e.name)).toEqual(['/model']);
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

	test('every order in the list is one commands.ts runs', () => {
		const known = new Set([
			'/help', '/model', '/effort', '/provider', '/server', '/direct', '/clear', '/new',
		]);
		for (const entry of SLASH_COMMANDS) expect(known.has(entry.name)).toBe(true);
	});
});
