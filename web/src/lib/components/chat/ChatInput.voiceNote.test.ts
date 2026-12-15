// El botón de micro del compositor (lote 233, punto 2): graba una nota de voz
// y la manda como adjunto de audio, sin dictado. El navegador no da micro en
// las pruebas, así que se instala un MediaRecorder falso que entrega un WAV
// listo y cuentas las veces que se suelta la pista: soltar el micro es la
// mitad de la prueba.
//
// Happy-dom no trae MediaRecorder ni AudioContext: se sustituyen con dobles
// mínimos. Lo que se afirma es lo del componente (visibilidad, envío, cancelación,
// suelto del micro), no la acústica — eso vive en `voiceNote.test.ts`.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target, unmount } from '$lib/testing/svelte-client';
import ChatInput from './ChatInput.svelte';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { composerDrafts } from '$lib/composerDrafts';
import type { Attachment, BackendState } from '$lib/types';

let mounted: unknown = null;
let sent: { text: string; attachments: Attachment[] }[] = [];
let tracksStopped = 0;

/** Un WAV corto y real: cabecera + un segundo de tono a 16 kHz. */
function fakeWavBlob(): Blob {
  const rate = 16000;
  const samples = new Float32Array(rate);
  for (let i = 0; i < samples.length; i++) samples[i] = Math.sin((2 * Math.PI * 220 * i) / rate) * 0.4;
  const buffer = new ArrayBuffer(44 + samples.length * 2);
  const view = new DataView(buffer);
  const tag = (off: number, text: string) => text.split('').forEach((c, i) => view.setUint8(off + i, c.charCodeAt(0)));
  tag(0, 'RIFF'); view.setUint32(4, 36 + samples.length * 2, true);
  tag(8, 'WAVE'); tag(12, 'fmt ');
  view.setUint32(16, 16, true); view.setUint16(20, 1, true); view.setUint16(22, 1, true);
  view.setUint32(24, rate, true); view.setUint32(28, rate * 2, true);
  view.setUint16(32, 2, true); view.setUint16(34, 16, true);
  tag(36, 'data'); view.setUint32(40, samples.length * 2, true);
  samples.forEach((s, i) => view.setInt16(44 + i * 2, Math.round(s * 32767), true));
  return new Blob([buffer], { type: 'audio/wav' });
}

/** Un `AudioBuffer` con la misma señal que `fakeWavBlob`. */
function fakeAudioBuffer(): any {
  const samples = new Float32Array(16000);
  for (let i = 0; i < samples.length; i++) samples[i] = Math.sin((2 * Math.PI * 220 * i) / 16000) * 0.4;
  return {
    sampleRate: 16000,
    length: samples.length,
    numberOfChannels: 1,
    getChannelData: () => samples,
  };
}

/** Instala los dobles de micro: los contadores viven fuera para afirmar después. */
function installFakeMicro(denied = false): void {
  tracksStopped = 0;
  const g = globalThis as any;
  g.navigator.mediaDevices = {
    getUserMedia: async () => {
      if (denied) {
        const err = new Error('denied');
        err.name = 'NotAllowedError';
        throw err;
      }
      return {
        getTracks: () => [
          {
            stop: () => {
              tracksStopped += 1;
            },
          },
        ],
      };
    },
  };
  g.MediaRecorder = class {
    static isTypeSupported(type: string) {
      return type === 'audio/webm' || type === '';
    }
    mimeType = 'audio/webm';
    ondataavailable: ((e: any) => void) | null = null;
    onstop: (() => void) | null = null;
    start() {}
    stop() {
      // Entrega un blob WAV: el componente lo decodifica con su AudioContext
      // falso y lo vuelve a codificar con `voiceNote`.
      this.ondataavailable?.({ data: fakeWavBlob() });
      this.onstop?.();
    }
  };
  g.AudioContext = class {
    sampleRate = 16000;
    async decodeAudioData(_data: ArrayBuffer) {
      return fakeAudioBuffer();
    }
    async close() {}
  };
}

/** La respuesta de subida que el servidor daría para un WAV: id, kind audio. */
function okUploadFetch(): void {
  globalThis.fetch = (async (input: any, init?: any) => {
    const url = String(input?.url ?? input ?? '');
    if (url.includes('/api/files/upload/')) {
      return new Response(
        JSON.stringify({
          files: [
            {
              id: 'voice-1',
              kind: 'audio',
              mimeType: 'audio/wav',
              originalName: 'nota-voz.wav',
              sizeBytes: 32044,
            },
          ],
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      );
    }
    return new Response('{}', { status: 503 });
  }) as unknown as typeof fetch;
}

function backendWith(modelCaps: Record<string, string[]>, model: string): BackendState {
  return {
    activeProviderId: 'local',
    activeProviderLabel: 'Local',
    activeModel: model,
    allowOutboundApi: false,
    providers: [
      {
        id: 'local',
        label: 'Local',
        provider: 'llamacpp',
        source: 'local',
        baseUrl: 'http://localhost:8081',
        activeModel: model,
        models: [model, 'plain-model'],
        visionSupported: false,
        apiKeyConfigured: false,
        modelCapabilities: modelCaps,
      },
    ],
  } as BackendState;
}

function render(): void {
  mounted = mount(ChatInput, {
    target: target(),
    props: {
      showAttachments: true,
      onsend: (text: string, attachments: Attachment[]) => {
        sent.push({ text, attachments });
      },
    },
  });
  flushSync();
}

function micButton(): HTMLButtonElement | null {
  return document.querySelector<HTMLButtonElement>('[data-testid="voice-note"], .voice-btn');
}

function chipNames(): string {
  return [...document.querySelectorAll<HTMLElement>('.pending-atts .att-name')]
    .map((el) => el.textContent ?? '')
    .join(' ');
}

async function tick(ms = 30): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, ms));
  flushSync();
}

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  composerDrafts.clear();
  sent = [];
  app.locale = 'es';
  app.activeChatId = 'chat-1';
  app.activeRemoteId = null;
  app.isGenerating = false;
  conn.backend = null;
  conn.config.mode = 'server';
  conn.config.model = undefined;
});

afterEach(() => {
  if (mounted) unmount(mounted as never);
  mounted = null;
  const g = globalThis as any;
  delete g.navigator.mediaDevices;
  delete g.MediaRecorder;
  delete g.AudioContext;
});

describe('el botón de micro', () => {
  test('sale cuando el modelo elegido admite audio y los adjuntos están permitidos', () => {
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['text', 'audio'] }, model);
    render();
    expect(micButton()).not.toBeNull();
  });

  test('no sale con un modelo que no admite audio', () => {
    const model = 'plain-model';
    conn.backend = backendWith({ [model]: ['text'] }, model);
    render();
    expect(micButton()).toBeNull();
  });

  test('no sale si los adjuntos están cerrados', () => {
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    mounted = mount(ChatInput, {
      target: target(),
      props: { showAttachments: false, onsend: () => {} },
    });
    flushSync();
    expect(micButton()).toBeNull();
  });

  test('sin API de micro sale desactivado y lo explica', () => {
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    const g = globalThis as any;
    delete g.navigator.mediaDevices;
    render();
    const btn = micButton();
    expect(btn).not.toBeNull();
    expect(btn!.disabled).toBe(true);
    expect(btn!.title).toContain('micrófono');
  });
});

describe('grabar una nota', () => {
  test('terminar sube el audio y envía el mensaje con lo escrito en la caja', async () => {
    installFakeMicro();
    okUploadFetch();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    const box = document.querySelector<HTMLTextAreaElement>('textarea')!;
    box.value = 'escucha esto';
    box.dispatchEvent(new Event('input', { bubbles: true }));
    flushSync();

    micButton()!.click();
    await tick();
    expect(document.querySelector('.voice-bar')).not.toBeNull();

    // Terminar: dos salidas, terminar (envía) y cancelar (no deja nada).
    const finish = document.querySelector<HTMLButtonElement>('[data-testid="voice-finish"]');
    expect(finish).not.toBeNull();
    finish!.click();
    await tick(120);

    // La subida fue por el camino de siempre y el mensaje salió con el texto
    // de la caja y el audio adjunto.
    expect(sent.length).toBeGreaterThan(0);
    expect(sent[0].text).toBe('escucha esto');
    expect(sent[0].attachments.some((a) => a.kind === 'audio' || a.mimeType === 'audio/wav')).toBe(true);
    // El micro se soltó.
    expect(tracksStopped).toBeGreaterThan(0);
  });

  test('cancelar no deja nada y suelta el micro', async () => {
    installFakeMicro();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick();
    document.querySelector<HTMLButtonElement>('[data-testid="voice-cancel"]')!.click();
    await tick();

    expect(sent).toEqual([]);
    expect(chipNames()).toBe('');
    expect(tracksStopped).toBeGreaterThan(0);
    expect(micButton()).not.toBeNull();
  });

  test('Escape mientras graba cancela', async () => {
    installFakeMicro();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick();
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    await tick();

    expect(sent).toEqual([]);
    expect(document.querySelector('.voice-bar')).toBeNull();
    expect(tracksStopped).toBeGreaterThan(0);
  });

  test('cambiar de chat mientras graba cancela y suelta el micro', async () => {
    installFakeMicro();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick();
    expect(document.querySelector('.voice-bar')).not.toBeNull();

    app.activeChatId = 'chat-2';
    await tick();

    expect(sent).toEqual([]);
    expect(tracksStopped).toBeGreaterThan(0);
  });

  test('un permiso negado se dice y no se envía nada', async () => {
    installFakeMicro(true);
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    micButton()!.click();
    await tick();

    expect(sent).toEqual([]);
    expect(document.body.textContent).toContain('permiso');
  });

  test('con un audio ya adjunto el botón queda desactivado y dice por qué', async () => {
    installFakeMicro();
    okUploadFetch();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    // Un audio ya está en la caja (lo que deja una subida previa).
    const card = document.querySelector<HTMLElement>('.input-card')!;
    const event = new Event('drop', { bubbles: true, cancelable: true });
    const file = new File([fakeWavBlob()], 'nota.wav', { type: 'audio/wav' });
    Object.defineProperty(event, 'dataTransfer', { value: { files: [file] } });
    card.dispatchEvent(event);
    await tick(120);

    const btn = micButton();
    expect(btn?.disabled).toBe(true);
    expect(btn?.title).toContain('audio');
  });

  test('si la subida falla no se envía y lo escrito no se pierde', async () => {
    installFakeMicro();
    const model = 'hearing-model+ear';
    conn.backend = backendWith({ [model]: ['audio'] }, model);
    render();

    const box = document.querySelector<HTMLTextAreaElement>('textarea')!;
    box.value = 'no lo pierdas';
    box.dispatchEvent(new Event('input', { bubbles: true }));
    flushSync();

    // La subida responde error: stubFetch ya da 503 para todo.
    micButton()!.click();
    await tick();
    document.querySelector<HTMLButtonElement>('[data-testid="voice-finish"]')!.click();
    await tick(200);

    expect(sent).toEqual([]);
    const after = document.querySelector<HTMLTextAreaElement>('textarea')!;
    expect(after.value).toBe('no lo pierdas');
  });
});
