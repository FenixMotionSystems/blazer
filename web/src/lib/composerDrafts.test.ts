import { describe, test, expect } from 'bun:test';
import type { Attachment } from '$lib/types';
import {
  MAX_COMPOSER_DRAFTS,
  NEW_CHAT_DRAFT_KEY,
  draftKeyFor,
  storeDraft,
  takeDraft,
  type ComposerDraft,
} from './composerDrafts';

const file = (id: string): Attachment => ({ id, type: 'pdf', name: `${id}.pdf`, size: '1 KB' });
const uploading = (tempId: string): Attachment => ({ tempId, type: 'doc', name: 'x.docx', size: '1 KB', uploading: true });

describe('draftKeyFor', () => {
  test('a session keys by its id, and a chat without one keys by the new-chat key', () => {
    expect(draftKeyFor('abc')).toBe('abc');
    expect(draftKeyFor(null)).toBe(NEW_CHAT_DRAFT_KEY);
    expect(draftKeyFor(undefined)).toBe(NEW_CHAT_DRAFT_KEY);
    expect(draftKeyFor('   ')).toBe(NEW_CHAT_DRAFT_KEY);
  });
});

describe('storeDraft and takeDraft', () => {
  test('text saved under one session is not visible under another', () => {
    const drafts = new Map<string, ComposerDraft>();
    storeDraft(drafts, 'A', { text: 'hola', pending: [], quotes: [] });
    expect(takeDraft(drafts, 'B')).toEqual({ text: '', pending: [], quotes: [] });
    expect(takeDraft(drafts, 'A')).toEqual({ text: 'hola', pending: [], quotes: [] });
  });

  test('taking a draft removes it, so the live composer is the only copy', () => {
    const drafts = new Map<string, ComposerDraft>();
    storeDraft(drafts, 'A', { text: 'hola', pending: [], quotes: [] });
    takeDraft(drafts, 'A');
    expect(drafts.has('A')).toBe(false);
  });

  test('an empty or whitespace-only draft clears the entry (a sent message)', () => {
    const drafts = new Map<string, ComposerDraft>();
    storeDraft(drafts, 'A', { text: 'hola', pending: [], quotes: [] });
    storeDraft(drafts, 'A', { text: '   ', pending: [], quotes: [] });
    expect(drafts.has('A')).toBe(false);
  });

  test('attachments survive a switch, but uploads still in flight do not', () => {
    const drafts = new Map<string, ComposerDraft>();
    storeDraft(drafts, 'A', { text: '', pending: [file('f1'), uploading('up-1')], quotes: [] });
    expect(takeDraft(drafts, 'A').pending).toEqual([file('f1')]);
  });

  test('a draft with only attachments is kept', () => {
    const drafts = new Map<string, ComposerDraft>();
    storeDraft(drafts, 'A', { text: '', pending: [file('f1')], quotes: [] });
    expect(takeDraft(drafts, 'A').pending).toHaveLength(1);
  });

  test('the map is capped and drops the least recently saved draft first', () => {
    const drafts = new Map<string, ComposerDraft>();
    for (let i = 0; i < MAX_COMPOSER_DRAFTS; i++) {
      storeDraft(drafts, `s${i}`, { text: `t${i}`, pending: [], quotes: [] });
    }
    // Re-saving s0 makes it the most recent, so s1 is the one that goes.
    storeDraft(drafts, 's0', { text: 'nuevo', pending: [], quotes: [] });
    storeDraft(drafts, 'extra', { text: 'x', pending: [], quotes: [] });
    expect(drafts.size).toBe(MAX_COMPOSER_DRAFTS);
    expect(drafts.has('s0')).toBe(true);
    expect(drafts.has('s1')).toBe(false);
    expect(drafts.has('extra')).toBe(true);
  });
});

describe('quotes in a draft (encargo 268)', () => {
  const quote = (text: string) => ({ id: `q-${text}`, text });

  test('a draft with only quotes is kept, like one with only text', () => {
    const drafts = new Map<string, ComposerDraft>();
    storeDraft(drafts, 'A', { text: '', pending: [], quotes: [quote('cita')] });
    expect(takeDraft(drafts, 'A').quotes).toEqual([quote('cita')]);
  });

  test('quotes survive the round trip with the text and the attachments', () => {
    const drafts = new Map<string, ComposerDraft>();
    storeDraft(drafts, 'A', { text: 'hola', pending: [file('f1')], quotes: [quote('cita')] });
    expect(takeDraft(drafts, 'A')).toEqual({
      text: 'hola',
      pending: [file('f1')],
      quotes: [quote('cita')],
    });
  });

  test('a draft with nothing at all — no text, no files, no quotes — is dropped', () => {
    const drafts = new Map<string, ComposerDraft>();
    storeDraft(drafts, 'A', { text: '   ', pending: [], quotes: [] });
    expect(drafts.has('A')).toBe(false);
  });

  test('the empty draft a fresh composer takes has no quotes', () => {
    const drafts = new Map<string, ComposerDraft>();
    expect(takeDraft(drafts, 'B').quotes).toEqual([]);
  });
});
