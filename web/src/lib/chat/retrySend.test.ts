import { describe, expect, test } from 'bun:test';
import type { Attachment } from '$lib/types';
import {
  carriedAttachments,
  retryPlan,
  withoutAttachment,
} from './retrySend';

// 09-12, desde el móvil: un audio (m4a, ogg/opus de WhatsApp) que el proveedor
// rechaza deja la tarjeta «No se ha podido enviar» con «Reintentar», y ese
// reintento lleva el mismo adjunto, así que falla igual una y otra vez. La
// salida es mandar las mismas palabras SIN los adjuntos; estas son las reglas
// que deciden qué sale y cuándo no hay nada que mandar.

const audio = (name: string): Attachment => ({ id: `id-${name}`, type: 'aud', name });
const image = (name: string): Attachment => ({ id: `id-${name}`, type: 'img', name });

describe('retryPlan', () => {
  test('the same message goes out again with its attachments', () => {
    const plan = retryPlan({ content: 'resume esto', attachments: [audio('voz.m4a')] }, 'same');
    expect(plan?.content).toBe('resume esto');
    expect(plan?.attachments.map((a) => a.name)).toEqual(['voz.m4a']);
  });

  test('without the attachments the words go alone', () => {
    const plan = retryPlan(
      { content: 'resume esto', attachments: [audio('voz.m4a'), image('foto.png')] },
      'without-attachments',
    );
    expect(plan?.content).toBe('resume esto');
    expect(plan?.attachments).toEqual([]);
  });

  // The person has to keep something to send: dropping the only attachment of a
  // message with no words would send an empty turn, which the composer refuses
  // and the server ignores. The card says so instead (see MessageList).
  test('a message that was only an attachment has nothing left without it', () => {
    expect(retryPlan({ content: '', attachments: [audio('voz.m4a')] }, 'without-attachments'))
      .toBeNull();
    expect(retryPlan({ content: '   ', attachments: [audio('voz.m4a')] }, 'without-attachments'))
      .toBeNull();
  });

  test('an attachment alone is a message: retried as-is it goes', () => {
    const plan = retryPlan({ content: '', attachments: [audio('voz.m4a')] }, 'same');
    expect(plan?.attachments.map((a) => a.name)).toEqual(['voz.m4a']);
  });

  test('an empty message is not sent again in either mode', () => {
    expect(retryPlan({ content: '  ' }, 'same')).toBeNull();
    expect(retryPlan({ content: '  ' }, 'without-attachments')).toBeNull();
  });

  // Dropping attachments from a message that never had any is the same retry as
  // the plain one: the card draws one button in that case, but the rule holds.
  test('without attachments on a message that had none is the plain retry', () => {
    const plan = retryPlan({ content: 'hola' }, 'without-attachments');
    expect(plan).toEqual({ content: 'hola', attachments: [] });
  });
});

describe('carriedAttachments', () => {
  test('a message with a chip says so, one without does not', () => {
    expect(carriedAttachments({ attachments: [audio('voz.m4a')] })).toBe(true);
    expect(carriedAttachments({ attachments: [] })).toBe(false);
    expect(carriedAttachments({})).toBe(false);
  });
});

describe('withoutAttachment', () => {
  test('takes one out and leaves the rest in order', () => {
    const left = withoutAttachment([audio('uno.m4a'), image('foto.png'), audio('dos.ogg')], 0);
    expect(left.map((a) => a.name)).toEqual(['foto.png', 'dos.ogg']);
  });

  test('an index that is not there changes nothing', () => {
    const attachments = [audio('uno.m4a')];
    expect(withoutAttachment(attachments, 7).map((a) => a.name)).toEqual(['uno.m4a']);
    expect(withoutAttachment(attachments, -1).map((a) => a.name)).toEqual(['uno.m4a']);
  });
});
