import { describe, test, expect } from 'bun:test';
import {
  MAX_LIBRARY_ATTACHMENTS,
  applyMentionPick,
  attachmentFromItem,
  canAddMore,
  mentionQuery,
} from './mentionMenu';
import type { LibraryItem } from '../artifactLibrary';

describe('when the @ menu opens', () => {
  test('an @ at the start of the line, empty', () => {
    expect(mentionQuery('@', 1)).toEqual({ start: 0, end: 1, query: '' });
  });

  test('an @ after a space, with what has been typed after it', () => {
    expect(mentionQuery('revisa @inf', 11)).toEqual({ start: 7, end: 11, query: 'inf' });
  });

  test('an @ after a newline counts as the start of a word', () => {
    expect(mentionQuery('uno\ndos @pre', 12)).toEqual({ start: 8, end: 12, query: 'pre' });
  });

  test('an email address or a path does not open it', () => {
    expect(mentionQuery('escribe a user@example.com', 26)).toBeNull();
    expect(mentionQuery('/home/javi@host', 15)).toBeNull();
  });

  test('a space after the @ closes it: the person moved on', () => {
    expect(mentionQuery('@informe y', 11)).toBeNull();
  });

  test('the one under the cursor wins, not the last one in the message', () => {
    const input = 'mira @informe y @foto';
    const inFirst = input.indexOf('informe') + 'informe'.length;
    expect(mentionQuery(input, inFirst)).toEqual({
      start: input.indexOf('@'),
      end: inFirst,
      query: 'informe',
    });
    expect(mentionQuery(input, input.length)).toEqual({
      start: input.lastIndexOf('@'),
      end: input.length,
      query: 'foto',
    });
  });

  test('no @ is no mention, and a cursor past the end is clamped', () => {
    expect(mentionQuery('hola', 4)).toBeNull();
    expect(mentionQuery('@ab', 99)).toEqual({ start: 0, end: 3, query: 'ab' });
  });
});

describe('picking one', () => {
  test('the @text goes and the sentence keeps its words', () => {
    const mention = mentionQuery('revisa @inf y dime', 11)!;
    expect(applyMentionPick('revisa @inf y dime', mention)).toBe('revisa y dime');
  });

  test('the space before the mention is not doubled', () => {
    const input = 'revisa esto @inf';
    const mention = mentionQuery(input, input.length)!;
    expect(applyMentionPick(input, mention)).toBe('revisa esto');
  });

  test('a mention at the end leaves the text before it untouched', () => {
    const input = 'solo esto @fac';
    const mention = mentionQuery(input, input.length)!;
    expect(applyMentionPick(input, mention)).toBe('solo esto');
  });
});

describe('the cap', () => {
  test('ten things per message, the eleventh refused', () => {
    expect(MAX_LIBRARY_ATTACHMENTS).toBe(10);
    expect(canAddMore(9)).toBe(true);
    expect(canAddMore(10)).toBe(false);
  });
});

describe('what the composer shows', () => {
  const item = (over: Partial<LibraryItem> = {}): LibraryItem => ({
    id: 'a',
    sessionId: 's',
    name: 'informe.md',
    mimeType: 'text/markdown',
    kind: 'markdown',
    sizeBytes: 2048,
    createdAt: '2026-12-01T10:00:00Z',
    origin: 'model',
    ...over,
  });

  test('a chip keeps the name, the type and the size the row showed', () => {
    expect(attachmentFromItem(item())).toMatchObject({
      type: 'md',
      name: 'informe.md',
      size: '2048 B',
      mimeType: 'text/markdown',
    });
    expect(attachmentFromItem(item({ kind: 'image', name: 'foto.png' })).type).toBe('img');
    expect(attachmentFromItem(item({ kind: 'pdf', name: 'a.pdf' })).type).toBe('pdf');
    expect(attachmentFromItem(item({ kind: 'spreadsheet', name: 'a.xlsx' })).type).toBe('xls');
  });
});
