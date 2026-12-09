/**
 * La tarjeta de imagen de una generación (lote 165).
 *
 * Una llamada a `generate_image` o `generate_video` es una herramienta más: su
 * fila se pliega y su resultado se lee como el de cualquier otra. Lo que
 * produce no cabe ahí dentro, así que debajo va su propia tarjeta — la
 * nebulosa mientras se pinta, y el medio cuando llega.
 *
 * Para eso hacen falta dos cosas que la web hasta ahora no hacía: leer las
 * líneas `path:` del resultado (las mismas que abre la TUI) y pedir esos bytes
 * al servidor. Todo lo que decide se prueba aquí, sin navegador.
 */

/** `image`, `video` o `audio`: lo que un navegador puede pintar del tirón. */
export type MediaKind = 'image' | 'video' | 'audio';

/**
 * Los ficheros que una generación dijo haber escrito, en su orden.
 *
 * El resultado de la herramienta es texto para el modelo, y las rutas van en
 * líneas propias (`path: assets/fenix.png`) para que una superficie las
 * encuentre sin adivinar. Se aceptan las dos formas del prefijo y se descartan
 * las repetidas: una llamada con `count` mayor que uno devuelve varias.
 */
export function generatedPaths(output: string | null | undefined): string[] {
  if (!output) return [];
  const paths: string[] = [];
  for (const raw of output.split('\n')) {
    const line = raw.trim();
    if (!line.toLowerCase().startsWith('path:')) continue;
    const path = line.slice('path:'.length).trim();
    if (path && !paths.includes(path)) paths.push(path);
  }
  return paths;
}

/** La extensión con la que se decidió el tipo, por familia. */
const MEDIA_EXTENSIONS: Record<MediaKind, readonly string[]> = {
  image: ['png', 'jpg', 'jpeg', 'webp', 'gif', 'avif'],
  video: ['mp4', 'webm', 'mov', 'm4v'],
  audio: ['mp3', 'wav', 'm4a', 'ogg', 'flac'],
};

/** Qué es un fichero por su nombre; lo que no sea medio, `null`. */
export function mediaKindFor(path: string): MediaKind | null {
  const match = /\.([a-z0-9]+)$/i.exec(String(path ?? '').trim());
  if (!match) return null;
  const extension = match[1].toLowerCase();
  for (const kind of ['image', 'video', 'audio'] as const) {
    if (MEDIA_EXTENSIONS[kind].includes(extension)) return kind;
  }
  return null;
}

/** El nombre con el que se enseña un fichero: su último tramo, sin carpetas. */
export function mediaName(path: string): string {
  const clean = String(path ?? '').trim().replace(/[\\/]+$/, '');
  const cut = Math.max(clean.lastIndexOf('/'), clean.lastIndexOf('\\'));
  return cut >= 0 ? clean.slice(cut + 1) : clean;
}

/**
 * La URL de esos bytes: `/api/media/{sesión}?path=…`.
 *
 * El nombre viaja como parámetro y no como tramo de la ruta para que una
 * carpeta con espacios o con acentos no tenga que ser un path segment válido;
 * lo que el servidor hace con él (y con quién puede pedirlo) está en
 * `resolve_session_media`.
 */
export function mediaUrl(baseUrl: string, sessionId: string, path: string): string {
  const base = String(baseUrl ?? '').trim().replace(/\/+$/, '');
  const id = String(sessionId ?? '').trim();
  if (!base || !id || !String(path ?? '').trim()) return '';
  return `${base}/api/media/${encodeURIComponent(id)}?path=${encodeURIComponent(path.trim())}`;
}

/** Qué genera una herramienta de generación. */
export function generationMediaKind(toolName: string): MediaKind {
  return toolName === 'generate_video' ? 'video' : 'image';
}
