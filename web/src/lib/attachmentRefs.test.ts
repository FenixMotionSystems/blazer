import { describe, expect, it } from 'bun:test';
import type { Attachment } from './types';
import {
  ATTACHMENT_HREF_PREFIX,
  attachmentFromHref,
  turnAttachments,
  withAttachmentLinks,
} from './attachmentRefs';

function att(id: string, name: string, type: Attachment['type'] = 'img'): Attachment {
  return { id, name, type };
}

describe('withAttachmentLinks', () => {
  /* 06-12: the model wrote «[Image 1] → captura de Colab…» as plain
     text and the reader had no way to open the file from the sentence. */
  it('turns a marker into a link to the file it numbers', () => {
    const attachments = [att('a1', 'captura.png'), att('a2', 'notas.md', 'doc')];
    expect(withAttachmentLinks('Mira [Image 1] y también [File 2].', attachments)).toBe(
      'Mira [[Image 1]](#att:a1) y también [[File 2]](#att:a2).',
    );
  });

  it('links a file named in the sentence', () => {
    expect(withAttachmentLinks('El esquema está en captura.png, arriba.', [att('a1', 'captura.png')])).toBe(
      'El esquema está en [captura.png](#att:a1), arriba.',
    );
  });

  it('leaves code, existing links and bare URLs alone', () => {
    const attachments = [att('a1', 'captura.png'), att('a2', 'notas.md', 'doc')];
    const markdown = [
      '`[Image 1]` es un marcador.',
      '```',
      'captura.png',
      '```',
      'Ya enlazado: [Image 1](http://ejemplo/x) y [notas.md](http://ejemplo/y).',
      'Y una URL: http://ejemplo/captura.png',
    ].join('\n');
    expect(withAttachmentLinks(markdown, attachments)).toBe(markdown);
  });

  it('a name that is part of another does not nest a link inside a label', () => {
    const attachments = [att('a1', 'informe.md', 'doc'), att('a2', 'informe.md.pdf', 'doc')];
    expect(withAttachmentLinks('Adjunto informe.md.pdf y también informe.md.', attachments)).toBe(
      'Adjunto [informe.md.pdf](#att:a2) y también [informe.md](#att:a1).',
    );
  });

  it('says nothing when there is nothing to point at', () => {
    expect(withAttachmentLinks('Mira [Image 1].', [])).toBe('Mira [Image 1].');
    // A marker past the end of the turn, and one with no id to reach.
    expect(withAttachmentLinks('Mira [Image 3].', [att('a1', 'captura.png')])).toBe('Mira [Image 3].');
    expect(withAttachmentLinks('Mira [Image 1].', [{ name: 'captura.png', type: 'img' }])).toBe(
      'Mira [Image 1].',
    );
  });

  it('a name markdown would choke on is left to the marker', () => {
    const odd = att('a1', 'notas (v2).md', 'doc');
    expect(withAttachmentLinks('Mira notas (v2).md y [File 1].', [odd])).toBe(
      'Mira notas (v2).md y [[File 1]](#att:a1).',
    );
  });

  it('accepts the word a model writes when it is not sure of the kind', () => {
    expect(withAttachmentLinks('Está en [Document 1].', [att('a1', 'tesis.pdf', 'pdf')])).toBe(
      'Está en [[Document 1]](#att:a1).',
    );
  });
});

describe('attachmentFromHref', () => {
  it('finds the file a link points at', () => {
    const attachments = [att('a1', 'captura.png'), att('a2', 'notas.md', 'doc')];
    expect(attachmentFromHref(`${ATTACHMENT_HREF_PREFIX}a2`, attachments)?.name).toBe('notas.md');
  });

  it('ignores every other link', () => {
    const attachments = [att('a1', 'captura.png')];
    expect(attachmentFromHref('http://ejemplo/x', attachments)).toBeNull();
    expect(attachmentFromHref(`${ATTACHMENT_HREF_PREFIX}zz`, attachments)).toBeNull();
    expect(attachmentFromHref(null, attachments)).toBeNull();
    expect(attachmentFromHref(`${ATTACHMENT_HREF_PREFIX}a1`, undefined)).toBeNull();
  });
});

describe('turnAttachments', () => {
  it('is the numbering of the user message the answer belongs to', () => {
    const first = [att('a1', 'uno.png')];
    const second = [att('a2', 'dos.png'), att('a3', 'tres.png')];
    const messages = [
      { role: 'user', attachments: first },
      { role: 'assistant' },
      { role: 'user', attachments: second },
      { role: 'assistant' },
      { role: 'assistant' },
    ];
    expect(turnAttachments(messages, 3)).toEqual(second);
    expect(turnAttachments(messages, 4)).toEqual(second);
    expect(turnAttachments(messages, 1)).toEqual(first);
  });

  it('a turn with no attachments has none', () => {
    expect(turnAttachments([{ role: 'user' }, { role: 'assistant' }], 1)).toEqual([]);
    expect(turnAttachments([], 0)).toEqual([]);
  });
});
