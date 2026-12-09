// Qué es cada adjunto, para pintarlo. Una imagen es una miniatura de la foto;
// todo lo demás es un icono de su familia y su nombre. La decisión vive aquí y
// no en los dos componentes porque el cuadro de chat y el mensaje ya enviado
// tienen que enseñar el mismo archivo de la misma forma.
//
// El servidor manda `kind` (image, audio, video, pdf, docx, spreadsheet,
// presentation, markdown, code, text, binary), el mime y el nombre; el `type`
// del cliente es un mapeo más pobre que ya perdió el vídeo y el texto. Así que
// se mira en ese orden: lo que dice el servidor, lo que dice el mime, lo que
// dice la extensión, y solo al final el tipo ya mapeado.

import type { IconName } from '$lib/components/ui/Icon.svelte';
import type { Attachment } from './types';

/** Las familias que la interfaz distingue. Más finas que `AttachType` (que no
 *  tiene vídeo ni texto) y más gruesas que un mime. */
export type AttachmentKind =
  | 'image'
  | 'audio'
  | 'video'
  | 'pdf'
  | 'sheet'
  | 'slides'
  | 'doc'
  | 'text'
  | 'code'
  | 'file';

/** El color del recuadro del icono. Nombres de la paleta de app.css. */
export type AttachmentTint = 'green' | 'yellow' | 'blue' | 'red' | 'accent' | 'dim';

/** Lo mínimo para clasificar: un `Attachment` entero también encaja. */
type Classifiable = Pick<Attachment, 'type'> &
  Partial<Pick<Attachment, 'name' | 'kind' | 'mimeType'>>;

const KIND_WORDS: Record<string, AttachmentKind> = {
  image: 'image',
  audio: 'audio',
  video: 'video',
  pdf: 'pdf',
  docx: 'doc',
  document: 'doc',
  spreadsheet: 'sheet',
  presentation: 'slides',
  markdown: 'text',
  code: 'code',
  text: 'text',
};

/** El tipo que ya mapeó el cliente. `code` no está: es el cajón de sastre del
 *  mapeo, y un `.bin` no es código. */
const TYPE_WORDS: Partial<Record<Attachment['type'], AttachmentKind>> = {
  img: 'image',
  aud: 'audio',
  pdf: 'pdf',
  doc: 'doc',
  xls: 'sheet',
  ppt: 'slides',
  md: 'text',
};

const EXTENSIONS: Record<string, AttachmentKind> = {
  // imágenes
  png: 'image', jpg: 'image', jpeg: 'image', gif: 'image', webp: 'image',
  avif: 'image', bmp: 'image', svg: 'image', heic: 'image', heif: 'image',
  // audio
  mp3: 'audio', wav: 'audio', ogg: 'audio', oga: 'audio', flac: 'audio',
  m4a: 'audio', aac: 'audio', opus: 'audio', wma: 'audio',
  // vídeo
  mp4: 'video', m4v: 'video', mov: 'video', webm: 'video', mkv: 'video', avi: 'video',
  // documentos
  pdf: 'pdf',
  doc: 'doc', docx: 'doc', odt: 'doc', rtf: 'doc', pages: 'doc',
  csv: 'sheet', tsv: 'sheet', xls: 'sheet', xlsx: 'sheet', ods: 'sheet',
  ppt: 'slides', pptx: 'slides', odp: 'slides', key: 'slides',
  txt: 'text', md: 'text', markdown: 'text', log: 'text', rst: 'text',
  // código
  rs: 'code', ts: 'code', tsx: 'code', js: 'code', jsx: 'code', mjs: 'code',
  py: 'code', go: 'code', java: 'code', c: 'code', h: 'code', cpp: 'code',
  hpp: 'code', cs: 'code', rb: 'code', php: 'code', sh: 'code', bash: 'code',
  json: 'code', yaml: 'code', yml: 'code', toml: 'code', xml: 'code',
  html: 'code', css: 'code', sql: 'code', lock: 'code',
};

const ICONS: Record<AttachmentKind, IconName> = {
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
};

const TINTS: Record<AttachmentKind, AttachmentTint> = {
  image: 'green',
  audio: 'blue',
  video: 'red',
  pdf: 'yellow',
  sheet: 'green',
  slides: 'red',
  doc: 'blue',
  text: 'dim',
  code: 'accent',
  file: 'dim',
};

/** La extensión en minúsculas, sin el punto, o cadena vacía. */
export function attachmentExtension(name: string | undefined): string {
  const clean = (name ?? '').trim().toLowerCase();
  const dot = clean.lastIndexOf('.');
  // `.bashrc` empieza por punto: no tiene extensión, tiene nombre.
  return dot > 0 ? clean.slice(dot + 1) : '';
}

function kindFromMime(mimeType: string | undefined): AttachmentKind | null {
  const mime = (mimeType ?? '').toLowerCase();
  if (!mime) return null;
  if (mime.startsWith('image/')) return 'image';
  if (mime.startsWith('audio/')) return 'audio';
  if (mime.startsWith('video/')) return 'video';
  if (mime === 'application/pdf') return 'pdf';
  if (mime.includes('spreadsheet') || mime.includes('excel') || mime.includes('csv')) return 'sheet';
  if (mime.includes('presentation') || mime.includes('powerpoint')) return 'slides';
  if (mime.includes('word') || mime.includes('opendocument.text') || mime === 'application/rtf') return 'doc';
  if (mime.includes('markdown')) return 'text';
  if (mime.startsWith('text/')) return 'text';
  if (mime.includes('json') || mime.includes('xml') || mime.includes('javascript')) return 'code';
  return null;
}

/** De qué familia es el archivo. `file` cuando no hay forma de saberlo. */
export function attachmentKind(att: Classifiable): AttachmentKind {
  const byKind = KIND_WORDS[(att.kind ?? '').trim().toLowerCase()];
  if (byKind) return byKind;

  const byMime = kindFromMime(att.mimeType);
  if (byMime) return byMime;

  const byExtension = EXTENSIONS[attachmentExtension(att.name)];
  if (byExtension) return byExtension;

  return TYPE_WORDS[att.type] ?? 'file';
}

/** El icono del recuadro. */
export function attachmentIcon(kind: AttachmentKind): IconName {
  return ICONS[kind];
}

/** El tinte del recuadro del icono. */
export function attachmentTint(kind: AttachmentKind): AttachmentTint {
  return TINTS[kind];
}
