// La tarjeta de imagen de una generación (lote 165), sin navegador: leer las
// rutas que la herramienta escribió, saber qué es cada una y armar la URL con
// la que el servidor las sirve.

import { describe, expect, test } from 'bun:test';
import {
  generatedPaths,
  generationMediaKind,
  mediaKindFor,
  mediaName,
  mediaUrl,
} from './generatedMedia';

const RECEIPT = [
  'Generated with muse (fal, text_to_image): 1 file.',
  'Cost: about $0.030 (estimate: fal did not report what it billed)',
  'path: assets/fenix.png',
  'Saved: assets/fenix.png (1842 KB)',
  'Model: fal-ai/flux/dev',
].join('\n');

describe('las rutas que deja una generación', () => {
  test('se leen las líneas `path:` del resultado', () => {
    expect(generatedPaths(RECEIPT)).toEqual(['assets/fenix.png']);
  });

  test('una llamada con varias piezas las devuelve todas, en su orden', () => {
    const output = 'path: assets/uno.png\npath: assets/dos.png\npath: assets/tres.png';
    expect(generatedPaths(output)).toEqual(['assets/uno.png', 'assets/dos.png', 'assets/tres.png']);
  });

  test('una ruta repetida no se convierte en dos tarjetas', () => {
    expect(generatedPaths('path: a/x.png\npath: a/x.png')).toEqual(['a/x.png']);
  });

  test('sin resultado, o con un resultado que no las lleva, no hay nada', () => {
    expect(generatedPaths('')).toEqual([]);
    expect(generatedPaths(null)).toEqual([]);
    expect(generatedPaths(undefined)).toEqual([]);
    expect(generatedPaths('Saved: assets/fenix.png (1842 KB)')).toEqual([]);
    // La palabra suelta no es una ruta.
    expect(generatedPaths('path:')).toEqual([]);
  });

  test('los espacios de alrededor no cuentan', () => {
    expect(generatedPaths('   path:   assets/fenix.png   ')).toEqual(['assets/fenix.png']);
  });
});

describe('qué es cada fichero', () => {
  test('imagen, vídeo o sonido por la extensión, sin importar mayúsculas', () => {
    expect(mediaKindFor('assets/fenix.png')).toBe('image');
    expect(mediaKindFor('assets/foto.JPG')).toBe('image');
    expect(mediaKindFor('assets/muelle.webp')).toBe('image');
    expect(mediaKindFor('assets/muelle.mp4')).toBe('video');
    expect(mediaKindFor('assets/muelle.MOV')).toBe('video');
    expect(mediaKindFor('assets/voz.mp3')).toBe('audio');
    expect(mediaKindFor('assets/notas.txt')).toBeNull();
    expect(mediaKindFor('assets/fenix')).toBeNull();
    expect(mediaKindFor('')).toBeNull();
  });

  test('una generación de vídeo no enseña un audio', () => {
    expect(generationMediaKind('generate_image')).toBe('image');
    expect(generationMediaKind('generate_video')).toBe('video');
  });

  test('el nombre es el último tramo, sin carpetas', () => {
    expect(mediaName('assets/fenix.png')).toBe('fenix.png');
    expect(mediaName('a/b/c/foto.jpg')).toBe('foto.jpg');
    expect(mediaName('fenix.png')).toBe('fenix.png');
    expect(mediaName('a\\b\\foto.jpg')).toBe('foto.jpg');
    expect(mediaName('')).toBe('');
  });
});

describe('la URL de los bytes', () => {
  test('lleva la sesión y el nombre, codificado', () => {
    expect(mediaUrl('http://localhost:8090', 's1', 'assets/fenix.png')).toBe(
      'http://localhost:8090/api/media/s1?path=assets%2Ffenix.png',
    );
  });

  test('una carpeta con espacios o acentos no rompe la ruta', () => {
    expect(mediaUrl('http://x:1/', 'abc', 'mis fotos/el niño.png')).toBe(
      'http://x:1/api/media/abc?path=mis%20fotos%2Fel%20ni%C3%B1o.png',
    );
    // Una sesión con caracteres raros tampoco.
    expect(mediaUrl('http://x', 'a b', 'x.png')).toBe(
      'http://x/api/media/a%20b?path=x.png',
    );
  });

  test('sin servidor, sin sesión o sin fichero, no hay URL que pedir', () => {
    expect(mediaUrl('', 's1', 'a.png')).toBe('');
    expect(mediaUrl('http://x', '', 'a.png')).toBe('');
    expect(mediaUrl('http://x', 's1', '   ')).toBe('');
  });
});
