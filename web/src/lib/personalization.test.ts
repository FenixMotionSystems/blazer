import { describe, expect, test } from 'bun:test';
import {
  emptyPersonalization,
  parsePersonalization,
  personalizationBody,
  personalizationIsEmpty,
  TONE_AXES,
} from './personalization';

describe('parsePersonalization', () => {
  test('reads the block the server sends, field by field', () => {
    const parsed = parsePersonalization({
      personalization: {
        instructions: 'Always answer in Spanish.',
        nickname: 'Javi',
        occupation: 'builds pedals',
        about: 'short answers please',
        tone: { warmth: 'more', emoji: 'less', enthusiasm: 'default' },
      },
      file: '/home/x/.blazer/personalization.json',
    });
    expect(parsed.personalization.instructions).toBe('Always answer in Spanish.');
    expect(parsed.personalization.nickname).toBe('Javi');
    expect(parsed.personalization.tone.warmth).toBe('more');
    expect(parsed.personalization.tone.emoji).toBe('less');
    expect(parsed.personalization.tone.enthusiasm).toBe('default');
    expect(parsed.file).toBe('/home/x/.blazer/personalization.json');
    expect(parsed.error).toBeNull();
  });

  test('a response with nothing in it is the empty block, not an error', () => {
    // The prompt every installation had before lote 156 is what a missing or
    // half-written store means, so the page shows empty boxes.
    for (const body of [null, undefined, {}, { personalization: null }]) {
      const parsed = parsePersonalization(body);
      expect(parsed.personalization).toEqual(emptyPersonalization());
      expect(parsed.file).toBeNull();
      expect(parsed.error).toBeNull();
    }
  });

  test('a field of the wrong type does not break the page', () => {
    const parsed = parsePersonalization({
      personalization: { instructions: 42, nickname: null, tone: { warmth: 'warmer', emoji: 5 } },
      file: '   ',
    });
    expect(parsed.personalization.instructions).toBe('');
    expect(parsed.personalization.nickname).toBe('');
    // An unknown direction is no opinion, not the nearest guess.
    expect(parsed.personalization.tone.warmth).toBe('default');
    expect(parsed.personalization.tone.emoji).toBe('default');
    expect(parsed.file).toBeNull();
  });

  test('a server-side write failure comes back with the value it holds', () => {
    const parsed = parsePersonalization({
      personalization: { instructions: 'hola' },
      error: 'permission denied',
    });
    expect(parsed.error).toBe('permission denied');
    expect(parsed.personalization.instructions).toBe('hola');
  });
});

describe('personalizationBody', () => {
  test('sends the whole block, trimmed', () => {
    const body = personalizationBody({
      instructions: '  Always answer in Spanish. ',
      nickname: 'Javi ',
      occupation: '',
      about: '',
      tone: { warmth: 'more', enthusiasm: 'default', emoji: 'less', structure: 'default' },
    });
    expect(body).toEqual({
      personalization: {
        instructions: 'Always answer in Spanish.',
        nickname: 'Javi',
        tone: { warmth: 'more', emoji: 'less' },
      },
    });
  });

  test('an axis nobody touched is not written, and neither is a blank field', () => {
    // `default` is the absence of an opinion, and the server's store says so by
    // not writing the key. A cleared box is «cleared», which is the same thing.
    const body = personalizationBody(emptyPersonalization()) as {
      personalization: Record<string, unknown>;
    };
    expect(body.personalization).toEqual({});
    expect('tone' in body.personalization).toBe(false);
  });

  test('a tone with no opinion at all leaves the tone out of the file', () => {
    const body = personalizationBody({
      ...emptyPersonalization(),
      instructions: 'Be brief.',
    }) as { personalization: Record<string, unknown> };
    expect('tone' in body.personalization).toBe(false);
  });
});

describe('personalizationIsEmpty', () => {
  test('nothing written and no axis touched is empty', () => {
    expect(personalizationIsEmpty(emptyPersonalization())).toBe(true);
    expect(
      personalizationIsEmpty({ ...emptyPersonalization(), instructions: '   ' }),
    ).toBe(true);
  });

  test('any word or any axis is something to carry', () => {
    expect(personalizationIsEmpty({ ...emptyPersonalization(), about: 'hola' })).toBe(false);
    for (const axis of TONE_AXES) {
      const person = emptyPersonalization();
      person.tone[axis] = 'more';
      expect(personalizationIsEmpty(person)).toBe(false);
    }
  });
});
