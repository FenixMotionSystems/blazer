import { describe, expect, test } from 'bun:test';
import type { Attachment } from './types';
import { attachmentIcon, attachmentKind, attachmentTint } from './attachments';

/** Lo que el servidor manda de un archivo, con lo que la web ya tenía. */
function att(over: Partial<Attachment> & { name: string }): Attachment {
  return { type: 'code', ...over };
}

describe('attachmentKind', () => {
  test('el kind del servidor manda sobre el tipo ya mapeado', () => {
    // Un vídeo llega como `code` cuando el tipo no lo conoce; su kind sí lo dice.
    expect(attachmentKind(att({ name: 'demo.mp4', type: 'code', kind: 'video' }))).toBe('video');
    expect(attachmentKind(att({ name: 'notas.txt', type: 'code', kind: 'text' }))).toBe('text');
  });

  test('reconoce cada familia del servidor', () => {
    const cases: Array<[string, string, string]> = [
      ['image', 'foto.png', 'image'],
      ['audio', 'voz.mp3', 'audio'],
      ['video', 'demo.mp4', 'video'],
      ['pdf', 'datasheet.pdf', 'pdf'],
      ['spreadsheet', 'cuentas.xlsx', 'sheet'],
      ['presentation', 'charla.pptx', 'slides'],
      ['docx', 'informe.docx', 'doc'],
      ['markdown', 'notas.md', 'text'],
      ['code', 'main.rs', 'code'],
      ['text', 'leeme.txt', 'text'],
    ];
    for (const [kind, name, expected] of cases) {
      expect(attachmentKind(att({ name, kind }))).toBe(expected as ReturnType<typeof attachmentKind>);
    }
  });

  test('sin kind, el mime dice lo que es', () => {
    expect(attachmentKind(att({ name: 'x', type: 'code', mimeType: 'image/png' }))).toBe('image');
    expect(attachmentKind(att({ name: 'x', type: 'code', mimeType: 'audio/ogg' }))).toBe('audio');
    expect(attachmentKind(att({ name: 'x', type: 'code', mimeType: 'video/webm' }))).toBe('video');
    expect(attachmentKind(att({ name: 'x', type: 'code', mimeType: 'application/pdf' }))).toBe('pdf');
    expect(attachmentKind(att({ name: 'x', type: 'code', mimeType: 'text/csv' }))).toBe('sheet');
  });

  test('sin kind ni mime, la extensión del nombre', () => {
    expect(attachmentKind(att({ name: 'foto.JPG', type: 'code' }))).toBe('image');
    expect(attachmentKind(att({ name: 'podcast.m4a', type: 'code' }))).toBe('audio');
    expect(attachmentKind(att({ name: 'corte.mov', type: 'code' }))).toBe('video');
    expect(attachmentKind(att({ name: 'hoja.ods', type: 'code' }))).toBe('sheet');
    expect(attachmentKind(att({ name: 'charla.key', type: 'code' }))).toBe('slides');
    expect(attachmentKind(att({ name: 'libro.odt', type: 'code' }))).toBe('doc');
    expect(attachmentKind(att({ name: 'leeme.txt', type: 'code' }))).toBe('text');
    expect(attachmentKind(att({ name: 'main.rs', type: 'code' }))).toBe('code');
  });

  test('el tipo ya mapeado vale cuando no hay nada mejor', () => {
    expect(attachmentKind(att({ name: 'sin-extension', type: 'aud' }))).toBe('audio');
    expect(attachmentKind(att({ name: 'sin-extension', type: 'xls' }))).toBe('sheet');
    expect(attachmentKind(att({ name: 'sin-extension', type: 'ppt' }))).toBe('slides');
    expect(attachmentKind(att({ name: 'sin-extension', type: 'doc' }))).toBe('doc');
    expect(attachmentKind(att({ name: 'sin-extension', type: 'md' }))).toBe('text');
    expect(attachmentKind(att({ name: 'sin-extension', type: 'pdf' }))).toBe('pdf');
    expect(attachmentKind(att({ name: 'sin-extension', type: 'img' }))).toBe('image');
  });

  test('lo que no se reconoce es un archivo, no un código', () => {
    expect(attachmentKind(att({ name: 'cosa.bin', type: 'code' }))).toBe('file');
    expect(attachmentKind(att({ name: 'cosa', type: 'code', kind: 'binary' }))).toBe('file');
  });
});

describe('attachmentIcon', () => {
  test('cada familia tiene su icono, y ninguna se queda sin él', () => {
    const icons = {
      image: 'image',
      audio: 'mic',
      video: 'play',
      pdf: 'file',
      sheet: 'chart',
      slides: 'slides',
      doc: 'note',
      text: 'file',
      code: 'code',
      file: 'paperclip',
    } as const;
    for (const [kind, icon] of Object.entries(icons)) {
      expect(attachmentIcon(kind as keyof typeof icons)).toBe(icon);
    }
  });
});

describe('attachmentTint', () => {
  test('el color del recuadro separa las familias sin salirse de la paleta', () => {
    expect(attachmentTint('image')).toBe('green');
    expect(attachmentTint('audio')).toBe('blue');
    expect(attachmentTint('video')).toBe('red');
    expect(attachmentTint('pdf')).toBe('yellow');
    expect(attachmentTint('sheet')).toBe('green');
    expect(attachmentTint('slides')).toBe('red');
    expect(attachmentTint('doc')).toBe('blue');
    expect(attachmentTint('code')).toBe('accent');
    expect(attachmentTint('file')).toBe('dim');
  });
});
