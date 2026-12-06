import { describe, test, expect } from 'bun:test';
import { composerSend, hasSomethingToSend, type ComposerState } from './composerSend';

// Lote 138: pasting an image and pressing Enter right away. The paste starts
// work that finishes later — the chip waits for the server, or the file is
// still being read on its way to a remote session — and the message went out
// without it, the paste landing in the next one. That is the bug Claude Code
// has; the composer's answer is to refuse the send while anything is being
// prepared, never to send half a message.

function state(over: Partial<ComposerState> = {}): ComposerState {
  return { text: '', attachments: 0, chipsWaitingForServer: false, preparing: 0, ...over };
}

describe('composerSend', () => {
  test('an empty box with nothing attached has nothing to send', () => {
    expect(composerSend(state())).toBe('empty');
  });

  test('text with nothing in flight goes', () => {
    expect(composerSend(state({ text: 'mira esto' }))).toBe('send');
  });

  test('an image alone is a message: it goes once its chip is registered', () => {
    expect(composerSend(state({ attachments: 1 }))).toBe('send');
  });

  test('a chip the server has not registered yet holds the message back', () => {
    expect(composerSend(state({ text: 'mira', attachments: 1, chipsWaitingForServer: true })))
      .toBe('preparing');
  });

  // The bug this lot is about: the file was still being read, nothing was
  // waiting in `pending` yet, so the gate said "send" and the image arrived
  // after the message.
  test('a paste that is still being read holds the message back', () => {
    expect(composerSend(state({ text: 'mira esto', preparing: 1 }))).toBe('preparing');
  });

  test('the image being read is a message too, so it is held back as well', () => {
    expect(composerSend(state({ preparing: 1 }))).toBe('preparing');
  });

  test('the moment the read ends the same message goes, with the image in it', () => {
    const reading = state({ text: 'mira esto', attachments: 1, preparing: 1 });
    expect(composerSend(reading)).toBe('preparing');
    expect(composerSend({ ...reading, preparing: 0 })).toBe('send');
  });

  test('two files being read need both of them to end', () => {
    expect(composerSend(state({ text: 'a', preparing: 2 }))).toBe('preparing');
    expect(composerSend(state({ text: 'a', preparing: 1 }))).toBe('preparing');
    expect(composerSend(state({ text: 'a', preparing: 0 }))).toBe('send');
  });
});

// Lote 147: the chat accepted a turn with no words and no attachment and spent
// five minutes of the model's time on it (web conversation, 18:59:59). The
// composer already refused it; the store is the second door, and the rule it
// has to share is this one.
describe('hasSomethingToSend', () => {
  test('nothing typed and nothing attached is nothing', () => {
    expect(hasSomethingToSend('', 0)).toBe(false);
    expect(hasSomethingToSend('   \n\t ', 0)).toBe(false);
  });

  test('an attachment alone is a message', () => {
    expect(hasSomethingToSend('', 1)).toBe(true);
  });

  test('words are a message', () => {
    expect(hasSomethingToSend('hola', 0)).toBe(true);
  });
});
